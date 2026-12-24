use crate::anim::*;
use crate::controls::ControlsState;
use crate::gfx::{CoverData, GlassParams, ImageInstance, Scene, ShapeInstance, TextSpec};
use crate::lyrics::Lyrics;
use crate::media::MediaSnapshot;
use crate::model::{
    format_bytes, truncate_chars, CaptureConfig, CaptureFilter, CaptureMode, DownloadItem, Edge,
    ImageFormat,
};
use crate::wechat::WeChatMessage;
use std::time::{Duration, Instant};

pub const WIN_W: f32 = 900.0;
pub const WIN_H: f32 = 680.0;
pub const COMPACT_W: f32 = 190.0;
/// Create 主题收起空闲态右侧主岛宽度（不含天气特效让位）：比通用胶囊更紧凑。
const COMPACT_W_CREATE: f32 = 180.0;
pub const COMPACT_H: f32 = 50.0;
const MSG_COMPACT_W: f32 = 348.0;
const MSG_DETAIL_H: f32 = 112.0;
/// 多微信号时叠在消息上方的一行账号名（与消息预览行同高）
const ACCOUNT_ROW_H: f32 = 36.0;
/// 收起态车票存根式时间块：与灵动岛同厚，左侧为像素圆角紫铜存根联。
/// 紧凑态 56 宽 × 50 高（扁方存根联），Create 空闲主票 180 宽，整票约 236×50 的扁横车票比例。
const STUB_W: f32 = 56.0;
const STUB_H_SIDE: f32 = 46.0;
/// 车票存根与窗口边缘保留的安全边距（与 split_clock_rect 的 3px 判定一致）
const STUB_MARGIN: f32 = 3.0;
const STUB_NOTCH: f32 = 3.2;
const STUB_NOTCH_SIDE: f32 = 3.0;
/// 左右侧边吸附时的纵向排版尺寸（参考旧版 Python compact.py 的 W_SIDE_*/H_SIDE_*）
const SIDE_W_CLOCK: f32 = 76.0;
const SIDE_H_CLOCK: f32 = 112.0;
const SIDE_W_MUSIC: f32 = 86.0;
const SIDE_H_MUSIC: f32 = 176.0;
const SIDE_W_DOWNLOAD: f32 = 164.0;
const SIDE_H_DOWNLOAD: f32 = 158.0;
const SIDE_W_MSG: f32 = 178.0;
const SIDE_H_MSG: f32 = 238.0;
const SIDE_MSG_DETAIL_H: f32 = 98.0;
const SIDE_STACK_MSG_H: f32 = 112.0;
const SIDE_STACK_DETAIL_H: f32 = 96.0;
const SIDE_ACCOUNT_H: f32 = 34.0;
const SIDE_STASH_W: f32 = 204.0;
const SIDE_STASH_H: f32 = 132.0;
const SIDE_DRAG_W: f32 = 204.0;
const SIDE_DRAG_H: f32 = 144.0;
const WECHAT: [u8; 4] = [7, 193, 96, 255];
pub const PANEL_W: f32 = 640.0;
/// 旧版布局常量：左右/上 12、底部 10、内容与导航间距 8、导航高 36。
const PAD: f32 = 12.0;
const CONTENT_GAP: f32 = 8.0;
const NAV_H: f32 = 36.0;
const PANEL_X: f32 = (WIN_W - PANEL_W) * 0.5;
/// 所有 Tab 页统一内容高度 252：展开总高 = 12 + 252 + 8 + 36 + 10 = 318。
/// 顶边吸附时面板顶固定，高度一致才能保证切换 Tab 时底部 Tab 栏不上下跳动。
const PANEL_PREF_H: f32 = 252.0;
pub const HOME_PANEL_H: f32 = PAD + PANEL_PREF_H + CONTENT_GAP + NAV_H + (PAD - 2.0);
/// 主页原内容按 196 内容高排版；统一到 252 后整体上移 28px，在内容区垂直居中。

/// 把灵动岛视觉中点夹紧在窗口内，保证主岛 + 存根整体完整可见。
fn clamp_island_mid(along: f32, total: f32, win: f32) -> f32 {
    let half = total * 0.5;
    if win > total + STUB_MARGIN * 2.0 {
        along.clamp(half + STUB_MARGIN, win - half - STUB_MARGIN)
    } else {
        win * 0.5
    }
}

/// 各页展开总高统一，切换 Tab 时面板高度不变，顶边吸附下 Tab 栏保持固定。
fn panel_h_for(_page: Page, _stash_has_items: bool) -> f32 {
    PAD + PANEL_PREF_H + CONTENT_GAP + NAV_H + (PAD - 2.0)
}

fn content_rect(panel: Rect) -> Rect {
    Rect::new(
        panel.x + PAD,
        panel.y + PAD,
        panel.w - 2.0 * PAD,
        panel.h - (PAD + CONTENT_GAP + NAV_H + PAD - 2.0),
    )
}

// 液态玻璃主题色（与旧版 theme.py liquid 色板一致，sRGB 0..255）
const TEXT: [u8; 4] = [246, 250, 255, 255];
const TEXT2: [u8; 4] = [246, 250, 255, 189];
const TEXT3: [u8; 4] = [246, 250, 255, 143];
const DARK: [u8; 4] = [10, 22, 38, 255];
const CARD: [u8; 4] = [255, 255, 255, 42];
const CARD_HOVER: [u8; 4] = [255, 255, 255, 62];
const TRACK: [u8; 4] = [255, 255, 255, 40];
const ACCENT: [u8; 4] = [121, 216, 255, 255];
const ACCENT_SOFT: [u8; 4] = [121, 216, 255, 58];
const GREEN: [u8; 4] = [79, 224, 176, 255];

// Create 主题色板（取自 post-impressionist-create-style：黄铜工坊 / 羊皮纸大底 + 紫铜 + 黄铜）
#[allow(dead_code)]
const CR_PAPER: [u8; 4] = [228, 204, 169, 255]; // #e4cca9 羊皮纸大底
const CR_PAPER_LIGHT: [u8; 4] = [246, 234, 212, 255]; // #f6ead4 卡片 / 列表行
const CR_CREAM: [u8; 4] = [251, 243, 223, 255]; // #fbf3df 高亮 / 内细线
const CR_INK: [u8; 4] = [47, 43, 37, 255]; // #2f2b25 炭墨正文
const CR_INK2: [u8; 4] = [83, 67, 49, 255]; // 次级墨色
#[allow(dead_code)]
const CR_INK3: [u8; 4] = [104, 84, 62, 255]; // 弱化墨色
const CR_COPPER: [u8; 4] = [113, 74, 64, 255]; // #714a40 紫铜暗
const CR_COPPER_LIGHT: [u8; 4] = [135, 90, 77, 255]; // #875a4d 紫铜主色
const CR_COPPER_DARK: [u8; 4] = [74, 45, 49, 255]; // #4a2d31 暗红棕
const CR_BRASS: [u8; 4] = [191, 154, 68, 255]; // #bf9a44 黄铜
const CR_BRASS_DARK: [u8; 4] = [170, 132, 54, 255]; // 黄铜暗一档（排线）
const CR_SLATE: [u8; 4] = [48, 48, 48, 255]; // #303030 深板岩
const CR_SLATE_LIGHT: [u8; 4] = [64, 64, 64, 255]; // #404040
const CR_STEEL: [u8; 4] = [141, 143, 141, 255]; // #8d8f8d 冷钢
const CR_TEAL: [u8; 4] = [47, 93, 98, 255]; // #2f5d62 深青点缀
const CR_OUTLINE: [u8; 4] = [16, 12, 10, 255]; // #100c0a 1px 深色描边
// 像素游戏风斜棱 / 凹槽平涂补充色（全不透明硬边，纳入色板防 create_map 二次映射）
const CR_PARCH_SH: [u8; 4] = [206, 178, 136, 255]; // #ceb288 羊皮纸暗面 / 凹槽底
const CR_PARCH_DK: [u8; 4] = [176, 146, 104, 255]; // #b09268 深羊皮纸阴影
const CR_BRASS_HI: [u8; 4] = [228, 198, 112, 255]; // #e4c670 黄铜亮棱
const CR_BRASS_DEEP: [u8; 4] = [138, 102, 36, 255]; // #8a6624 深黄铜暗棱
const CR_BRASS_PALE: [u8; 4] = [236, 210, 146, 255]; // #ecd292 浅黄铜悬停面
const CR_SLATE_HI: [u8; 4] = [88, 86, 84, 255]; // #585654 深板岩亮棱
const CR_SLATE_DK: [u8; 4] = [28, 28, 28, 255]; // #1c1c1c 深板岩暗棱
const CR_REC_RED: [u8; 4] = [196, 74, 54, 255]; // #c44a36 像素录制方块芯

fn with_a(c: [u8; 4], a: u8) -> [u8; 4] {
    [c[0], c[1], c[2], a]
}

/// 识别显式 Create 色板颜色（含 alpha 变体），避免在 rgba 映射时被二次转换。
fn is_create_palette(c: [u8; 4]) -> bool {
    matches!(
        (c[0], c[1], c[2]),
        (228, 204, 169)
            | (246, 234, 212)
            | (251, 243, 223)
            | (47, 43, 37)
            | (83, 67, 49)
            | (104, 84, 62)
            | (113, 74, 64)
            | (135, 90, 77)
            | (74, 45, 49)
            | (191, 154, 68)
            | (170, 132, 54)
            | (48, 48, 48)
            | (64, 64, 64)
            | (141, 143, 141)
            | (47, 93, 98)
            | (16, 12, 10)
            | (104, 132, 159)
            | (206, 178, 136)
            | (176, 146, 104)
            | (228, 198, 112)
            | (138, 102, 36)
            | (236, 210, 146)
            | (88, 86, 84)
            | (28, 28, 28)
            | (196, 74, 54)
    )
}

/// 把旧液态玻璃主题的语义色映射到 Create 色板（白/蓝白 → 墨色，青蓝强调 → 紫铜，绿 → 深青）。
fn create_map(c: [u8; 4]) -> [u8; 4] {
    if is_create_palette(c) {
        return c;
    }
    let [r, g, b, a] = c;
    let (ri, gi, bi) = (r as i16, g as i16, b as i16);
    // 微信绿保持品牌识别色
    if (r, g, b) == (7, 193, 96) {
        return c;
    }
    // 青绿/紫色小面积点缀 → 深青
    if gi > ri + 40 && gi > bi + 10 {
        return with_a(CR_TEAL, a);
    }
    if bi > ri + 20 && ri > 150 && gi < 195 {
        return with_a(CR_TEAL, a);
    }
    // 青蓝强调 → 紫铜
    if bi > ri + 20 && ri > 100 && bi > 190 {
        if r >= 180 {
            return with_a(CR_COPPER_LIGHT, a);
        }
        return with_a(CR_COPPER, a);
    }
    // 深色（原液态主题的深墨/白字反色）→ 炭墨
    if ri < 90 && gi < 90 && bi < 90 {
        return with_a(CR_INK, a);
    }
    // 白 / 蓝白中性色：按透明度语义分档
    if r >= 200 && g >= 200 && b >= 185 {
        if a >= 200 {
            return with_a(CR_INK, a);
        }
        if a >= 80 {
            return with_a(CR_INK2, ((a as f32) * 1.45).min(255.0) as u8);
        }
        if a >= 20 {
            return with_a(CR_COPPER_LIGHT, a);
        }
        return with_a(CR_BRASS, a);
    }
    c
}

/// 天气形状分类（图标字模已移除，仅用于挑选车票上的像素天气特效）
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum WeatherIconKind {
    Clear,
    Partly,
    Cloudy,
    Fog,
    Haze,
    Rain,
    Sleet,
    Snow,
    Hail,
    Thunder,
}

/// 车票天气特效（同一时间只启用一种，优先级：雪/雨雪/冰雹/雷暴/雨 > 炎热 > 雾/霾 > 阴天）
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum WeatherFxKind {
    None,
    Rain,
    Snow,
    Heat,
    Cloudy,
    Fog,
    Thunder,
    Hail,
    Sleet,
    Haze,
}

impl WeatherFxKind {
    fn shader_id(self) -> f32 {
        match self {
            WeatherFxKind::None => 0.0,
            WeatherFxKind::Rain => 1.0,
            WeatherFxKind::Snow => 2.0,
            WeatherFxKind::Heat => 3.0,
            WeatherFxKind::Cloudy => 4.0,
            WeatherFxKind::Fog => 5.0,
            WeatherFxKind::Thunder => 6.0,
            WeatherFxKind::Hail => 7.0,
            WeatherFxKind::Sleet => 8.0,
            WeatherFxKind::Haze => 9.0,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Page {
    Home,
    Downloads,
    Stash,
    Controls,
    Settings,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Action {
    Nav(Page),
    Screenshot,
    ScreenRecord,
    TogglePin,
    GoHome,
    SnapEdgeCenter,
    CheckUpdate,
    ToggleWeatherFx,
    OpenDataDir,
    RemoveStash(u64),
    ActivateStash(u64),
    MediaPrev,
    MediaPlayPause,
    MediaNext,
    SeekZone,
    VolumeSlider,
    BrightnessSlider,
    ToggleWifi,
    ToggleBt,
    ToggleSysProxy,
    ToggleAutostart,
    CaptureSettings,
    CaptureSettingsClose,
    CaptureTab(u8),
    CaptureScrollPage(usize),
    CaptureShotMode(CaptureMode),
    CaptureShotDelay(u8),
    CaptureShotFormat(ImageFormat),
    CaptureFilter(CaptureFilter),
    CaptureFilterStrength(u8),
    CaptureVignette(u8),
    CaptureGrain(u8),
    CaptureToggleCopy,
    CaptureToggleSave,
    CaptureToggleAnnotate,
    StitchImages,
    CaptureToggleRecSys,
    CaptureToggleRecMic,
    CaptureRecDelay(u8),
    CaptureToggleRecCollect,
    CapturePickShotDir,
    CapturePickRecDir,
    CaptureOpenShotDir,
    CaptureOpenRecDir,
    CaptureResetDefaults,
    ClashMode(u8),
    ClashOpenApp,
    ClashNodeMenu,
    ClashMenuClose,
    ClashPickNode(usize),
    ClashTestDelay,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CompactView {
    Clock,
    Music,
}

// ── 主页三栏统一网格：媒体卡 200 + 间距 12 + 歌词卡 256 + 间距 12 + 快捷列 136 = 616（内容区全宽），三栏同顶同底 ──
const HOME_COL_GAP: f32 = 12.0;
const HOME_MEDIA_W: f32 = 200.0;

#[derive(Clone, Copy)]
struct HomeGrid {
    media_card: Rect,
    lyric_card: Rect,
    quick: [Rect; 3],
    cover_box: Rect,
    seek_bar: Rect,
    seek_hit: Rect,
    btn_prev: Rect,
    btn_play: Rect,
    btn_next: Rect,
    lyric_view: Rect,
}

fn home_base_panel() -> Rect {
    Rect::new(PANEL_X, WIN_H - HOME_PANEL_H, PANEL_W, HOME_PANEL_H)
}

fn home_grid(panel: Rect) -> HomeGrid {
    let c = content_rect(panel);
    let media_card = Rect::new(c.x, c.y, HOME_MEDIA_W, c.h);
    let lyric_x = (media_card.x + media_card.w) + HOME_COL_GAP;
    let lyric_card = Rect::new(lyric_x, c.y, HOME_LYRIC_W, c.h);
    let quick_x = (lyric_card.x + lyric_card.w) + HOME_COL_GAP;
    let quick_w = ((c.x + c.w) - quick_x).max(96.0);
    let qh = ((c.h - 2.0 * HOME_COL_GAP) / 3.0).floor(); // (252 - 24)/3 = 76
    let quick_h_total = qh * 3.0 + HOME_COL_GAP * 2.0;
    let quick_y0 = c.y + ((c.h - quick_h_total) * 0.5).floor();
    let quick = std::array::from_fn(|i| {
        Rect::new(quick_x, quick_y0 + i as f32 * (qh + HOME_COL_GAP), quick_w, qh)
    });
    let cover_box = Rect::new((media_card.cx() - 36.0).round(), media_card.y + 16.0, 72.0, 72.0);
    let seek_bar = Rect::new(
        media_card.x + 16.0,
        media_card.y + 140.0,
        HOME_MEDIA_W - 32.0,
        12.0,
    );
    let seek_hit = Rect::new(seek_bar.x - 4.0, seek_bar.y - 8.0, seek_bar.w + 8.0, seek_bar.h + 16.0);
    let btn_cy = media_card.y + 218.0;
    let btn_prev = Rect::new(media_card.cx() - 68.0, btn_cy - 18.0, 36.0, 36.0);
    let btn_play = Rect::new(media_card.cx() - 22.0, btn_cy - 22.0, 44.0, 44.0);
    let btn_next = Rect::new(media_card.cx() + 32.0, btn_cy - 18.0, 36.0, 36.0);
    let lyric_view = Rect::new(
        lyric_card.x + 8.0,
        lyric_card.y + 12.0,
        lyric_card.w - 16.0,
        lyric_card.h - 24.0,
    );
    HomeGrid {
        media_card,
        lyric_card,
        quick,
        cover_box,
        seek_bar,
        seek_hit,
        btn_prev,
        btn_play,
        btn_next,
        lyric_view,
    }
}

fn home_media_rect() -> Rect {
    home_grid(home_base_panel()).media_card
}

/// 主页进度条点击换算（x 为窗口本地逻辑坐标，已扣除 content_offset().0）
pub fn seek_fraction(lx: f32) -> f64 {
    let s = home_grid(home_base_panel()).seek_bar;
    ((lx - s.x) / s.w).clamp(0.0, 1.0) as f64
}

// ─────────────── 底部导航栏：旧版 NavBar 同款图标 + 展开文字 ───────────────
const NAV_TABS: [(Page, &str, &str); 5] = [
    (Page::Home, "\u{E80F}", "主页"),
    (Page::Downloads, "\u{E896}", "下载"),
    (Page::Stash, "\u{E74E}", "暂存"),
    (Page::Controls, "\u{E9E9}", "控制"),
    (Page::Settings, "\u{E713}", "设置"),
];
const NAV_Y: f32 = WIN_H - 10.0 - NAV_H; // 634：贴面板底部，与页面高度无关
/// 5 个 Tab 固定等宽槽：槽位不随选中项横向跑动，全部显示图标+文字，统一内高 32。
const NAV_SLOT_W: f32 = 86.0;
const NAV_SLOT_GAP: f32 = 8.0;
const NAV_INNER_H: f32 = NAV_H - 4.0; // 32：槽盒与快捷键盒同一内高，居中于 36 热区
/// 底部导航栏左侧的截图 / 录制快捷按钮（锚定在深色底栏左内缘，与右侧槽盒同高）。
const NAV_SHORTCUT_W: f32 = 64.0;
const NAV_SHORTCUT_H: f32 = NAV_INNER_H;
const NAV_SHORTCUT_GAP: f32 = 6.0;
const NAV_SHORTCUT_INSET: f32 = 8.0;
/// 悬停切页使用 0ms 定时器：进入导航图标的当帧排入，到期即执行。
const NAV_ZERO_DELAY_MS: u64 = 0;

fn page_index(page: Page) -> usize {
    match page {
        Page::Home => 0,
        Page::Downloads => 1,
        Page::Stash => 2,
        Page::Controls => 3,
        Page::Settings => 4,
    }
}

/// 固定等宽 5 槽：紧贴底栏右内缘（右内边距 8 与左侧快捷键左内边距 8 对称），消除右侧大片空白与切页位移。
fn nav_slot_rects() -> [Rect; 5] {
    let right_inner = PANEL_X + PAD - 4.0 + (PANEL_W - 2.0 * (PAD - 4.0)) - NAV_SHORTCUT_INSET;
    let total_w = NAV_TABS.len() as f32 * NAV_SLOT_W + (NAV_TABS.len() as f32 - 1.0) * NAV_SLOT_GAP;
    let x0 = (right_inner - total_w).round();
    std::array::from_fn(|i| {
        Rect::new(
            x0 + i as f32 * (NAV_SLOT_W + NAV_SLOT_GAP),
            NAV_Y,
            NAV_SLOT_W,
            NAV_H,
        )
    })
}

/// 左快捷按钮 [截图, 录制]：锚定在深色导航条左内缘，位于居中的导航项左侧。
fn nav_shortcut_rects() -> [Rect; 2] {
    let x0 = PANEL_X + PAD - 4.0 + NAV_SHORTCUT_INSET;
    let y = NAV_Y + (NAV_H - NAV_SHORTCUT_H) * 0.5;
    [
        Rect::new(x0, y, NAV_SHORTCUT_W, NAV_SHORTCUT_H),
        Rect::new(
            x0 + NAV_SHORTCUT_W + NAV_SHORTCUT_GAP,
            y,
            NAV_SHORTCUT_W,
            NAV_SHORTCUT_H,
        ),
    ]
}

#[derive(Clone, Copy)]
enum NavShortcutIcon {
    Snip,
    Record,
}

/// 像素游戏风抽帧步长：20fps（每 50ms 切换一个手绘关键帧，定格保持，不插值不羽化）
const NAV_PX_STEP_SECS: f32 = 0.05;
/// 单个按钮关键帧数：0=隐藏，1=中线种子像素块，2=拔高弹出，3=外冲挤压过冲，4=回弹拉伸，5=1px微跳，6=落位
const NAV_PX_MAX: u8 = 6;
/// 底栏背景砖块对数：8 对 × 39px = 312px 半宽（8 对正好铺满 624px 全宽）
const NAV_PX_BG_PAIRS: u8 = 8;
const NAV_PX_ITEMS: usize = 7;

/// 像素风离散关键帧姿态：所有位移与尺寸都映射到整数像素，方块成型阶段保持硬边、不透明
#[derive(Clone, Copy)]
struct PxPose {
    pos_frac: f32,
    w_scale: f32,
    w_min: f32,
    h_delta: f32,
    y_off: f32,
    icon_hop: f32,
    text_lvl: u8,
    block: bool,
}

fn nav_px_pose(p: u8) -> PxPose {
    match p {
        1 => PxPose { pos_frac: 0.0, w_scale: 0.0, w_min: 12.0, h_delta: 0.0, y_off: 6.0, icon_hop: 0.0, text_lvl: 0, block: true },
        2 => PxPose { pos_frac: 0.32, w_scale: 0.50, w_min: 26.0, h_delta: 4.0, y_off: -2.0, icon_hop: -2.0, text_lvl: 0, block: true },
        3 => PxPose { pos_frac: 1.16, w_scale: 1.06, w_min: 36.0, h_delta: -6.0, y_off: 2.0, icon_hop: 2.0, text_lvl: 1, block: true },
        4 => PxPose { pos_frac: 0.93, w_scale: 1.0, w_min: 0.0, h_delta: 2.0, y_off: -2.0, icon_hop: -3.0, text_lvl: 3, block: true },
        5 => PxPose { pos_frac: 1.0, w_scale: 1.0, w_min: 0.0, h_delta: 0.0, y_off: -1.0, icon_hop: -1.0, text_lvl: 4, block: false },
        _ => PxPose { pos_frac: 1.0, w_scale: 1.0, w_min: 0.0, h_delta: 0.0, y_off: 0.0, icon_hop: 0.0, text_lvl: 4, block: false },
    }
}

/// 计算关键帧矩形：全部对齐整数像素网格
fn px_pose_rect(r0: Rect, base_bar_cx: f32, pose: PxPose) -> Rect {
    if pose.w_scale == 0.0 {
        let s = pose.w_min.round();
        let x = (base_bar_cx - s * 0.5).round();
        let y = (r0.cy() + pose.y_off - s * 0.5).round();
        return Rect::new(x, y, s, s);
    }
    let cx = (base_bar_cx + (r0.cx() - base_bar_cx) * pose.pos_frac).round();
    let w = (r0.w * pose.w_scale).max(pose.w_min).round();
    let h = (r0.h + pose.h_delta).round().max(10.0);
    let x = (cx - w * 0.5).round();
    let y = (r0.cy() + pose.y_off - h * 0.5).round();
    Rect::new(x, y, w, h)
}

/// 收起专用关键帧姿态：留在各自槽位车道内逐级缩成方块，绝不跨槽飞行导致相互叠压。
/// 6→4：30×30 图标方砖（只画居中图标不画字）；4→2：12×12 像素晶石；2→0：原地熄灭。
fn px_close_rect(r0: Rect, p: u8) -> Rect {
    if p >= 5 {
        return r0;
    }
    let (w, h) = if p == 4 {
        (r0.w.min(30.0).round(), r0.h.min(30.0).round())
    } else { if p == 3 {
        (r0.w.min(24.0).round(), r0.h.min(24.0).round())
    } else { if p == 2 {
        (12.0, 12.0)
    } else {
        (8.0, 8.0)
    } } };
    let w = w.max(8.0);
    let h = h.max(8.0);
    let x = (r0.cx() - w * 0.5).round();
    let y = (r0.cy() - h * 0.5).round();
    Rect::new(x, y, w, h)
}

fn nav_px_nav_bg(bg_pairs: u8, max_bar_w: f32, base_bar_cx: f32) -> Rect {
    let tile_w = (PANEL_W - 2.0 * (PAD - 4.0)) * 0.5 / NAV_PX_BG_PAIRS as f32;
    let bar_half = (bg_pairs.min(NAV_PX_BG_PAIRS) as f32 * tile_w).min(max_bar_w.max(2.0) * 0.5);
    let cur_bar_w = (bar_half * 2.0).round();
    let cur_bar_x = (base_bar_cx - cur_bar_w * 0.5).round();
    Rect::new(cur_bar_x, (NAV_Y - 4.0).round(), cur_bar_w, (NAV_H + 8.0).round())
}

fn nav_px_contain(r: Rect, nav_bg: Rect, bg_pairs: u8) -> Rect {
    if bg_pairs == 0 || nav_bg.w < 16.0 {
        return r;
    }
    let w = r.w.min((nav_bg.w - 8.0).max(8.0)).round();
    let h = r.h.min((nav_bg.h - 2.0).max(8.0)).round();
    let min_x = (nav_bg.x + 4.0).ceil();
    let max_x = (nav_bg.x + nav_bg.w - 4.0 - w).floor();
    let min_y = (nav_bg.y + 1.0).ceil();
    let max_y = (nav_bg.y + nav_bg.h - 1.0 - h).floor();
    let x = r.x.round().max(min_x).min(max_x.max(min_x));
    let y = r.y.round().max(min_y).min(max_y.max(min_y));
    Rect::new(x, y, w, h)
}

fn paint_px_gem(p: &mut Painter, r: Rect, p_step: u8, create: bool) {
    let outer = {
        if p_step >= 2 { CR_BRASS } else { CR_COPPER_LIGHT }
    };
    let bd = { CR_OUTLINE };
    if p_step >= 2 {
        p.rect_border(r, outer, 0.0, bd, 2.0);
        p.rect(
            Rect::new((r.cx() - 2.0).round(), (r.cy() - 2.0).round(), 4.0, 4.0),
            { CR_CREAM },
            0.0,
        );
    } else {
        p.rect(r, outer, 0.0);
    }
}

fn nav_px_item_rects(
    pos: &[u8; 7],
    closing: bool,
    base_bar_cx: f32,
    rects: &[Rect; 5],
    shortcuts: &[Rect; 2],
    contain: &dyn Fn(Rect) -> Rect,
) -> [Option<Rect>; 7] {
    std::array::from_fn(|i| {
        let p = pos[i];
        if p == 0 {
            return None;
        }
        let r0 = if i < NAV_TABS.len() { rects[i] } else { shortcuts[i - NAV_TABS.len()] };
        let raw = if closing {
            px_close_rect(r0, p)
        } else {
            px_pose_rect(r0, base_bar_cx, nav_px_pose(p))
        };
        Some(contain(raw))
    })
}

/// 文字按 8px 像素块为单位分段揭开（不打字模糊、不产生省略号）
fn px_text_clip_w(lvl: u8, full_w: f32) -> f32 {
    let full_q = (full_w.max(8.0) / 8.0).ceil() * 8.0;
    match lvl {
        0 => 0.0,
        1 => 8.0f32.min(full_q),
        2 => 16.0f32.min(full_q),
        3 => 32.0f32.min(full_q),
        _ => full_q,
    }
}

/// 像素尘埃粒子：2~4 个 2~4px 硬边小方块分 3 帧向外弹开（纯整数坐标，无透明度羽化）
fn paint_px_particles(np: &mut Painter, pop: u8, icx: f32, icy: f32, create: bool) {
    let c1 = { CR_CREAM };
    let c2 = { CR_BRASS };
    let c3 = { CR_COPPER };
    let icx = icx.round();
    let icy = icy.round();
    let items: &[(f32, f32, f32, [u8; 4])] = match pop {
        3 => &[(-12.0, -6.0, 4.0, c1), (10.0, -8.0, 4.0, c1), (14.0, 3.0, 3.0, c3), (-15.0, 4.0, 3.0, c2)],
        2 => &[(-17.0, -11.0, 3.0, c1), (15.0, -13.0, 3.0, c1), (20.0, 4.0, 2.0, c3), (-21.0, 5.0, 2.0, c2)],
        1 => &[(-22.0, -15.0, 2.0, c2), (20.0, -17.0, 2.0, c2)],
        _ => &[],
    };
    for (dx, dy, s, col) in items {
        np.rect(Rect::new(icx + dx, icy + dy, *s, *s), *col, 0.0);
    }
}

/// 四角取景框：不依赖图标字体，Create 主题下用平涂细线保持硬边。
fn paint_snip_icon(p: &mut Painter, cx: f32, cy: f32, k: f32, color: [u8; 4]) {
    let half = 4.4 * k;
    let arm = 3.2 * k;
    let thick = (1.35 * k).max(0.9);
    for (sx, sy) in [(-1.0f32, -1.0f32), (1.0, -1.0), (-1.0, 1.0), (1.0, 1.0)] {
        p.line(
            cx + sx * (half - arm * 0.5),
            cy + sy * half,
            arm,
            thick,
            0.0,
            color,
        );
        p.line(
            cx + sx * half,
            cy + sy * (half - arm * 0.5),
            arm,
            thick,
            std::f32::consts::FRAC_PI_2,
            color,
        );
    }
}

/// 录制圆点：细圆环 + 实心内点。
fn paint_record_icon(p: &mut Painter, cx: f32, cy: f32, k: f32, ring: [u8; 4], dot: [u8; 4]) {
    let rr = 5.4 * k;
    let dr = 2.35 * k;
    let r = Rect::new(cx - rr, cy - rr, rr * 2.0, rr * 2.0);
    p.rect_border(r, with_a(ring, 0), rr, ring, (1.35 * k).max(0.9));
    p.rect(Rect::new(cx - dr, cy - dr, dr * 2.0, dr * 2.0), dot, dr);
}

fn paint_nav_shortcut(
    p: &mut Painter,
    r: Rect,
    icon_k: f32,
    text_lvl: u8,
    block: bool,
    action: Action,
    label: &str,
    icon: NavShortcutIcon,
    hovered: bool,
    create: bool,
) {
    let hovered = hovered && !block && text_lvl >= 4;
    let (mut fill, mut border, mut fg, mut dot, radius) = {
        if hovered {
            (
                CR_CREAM,
                CR_BRASS,
                CR_INK,
                CR_COPPER_LIGHT,
                5.0,
            )
        } else {
            (
                CR_SLATE_LIGHT,
                with_a(CR_COPPER_LIGHT, 220),
                CR_CREAM,
                CR_COPPER_LIGHT,
                5.0,
            )
        }
    };
    {
        dot = if matches!(icon, NavShortcutIcon::Record) {
            CR_REC_RED
        } else {
            CR_BRASS
        };
        fg = CR_CREAM;
        if block {
            fill = CR_SLATE_LIGHT;
            border = CR_BRASS;
            p.rect_border(r, fill, 0.0, border, 2.0);
        } else {
            let face = if hovered { CR_SLATE_HI } else { CR_SLATE_LIGHT };
            p.px_box(r, face, CR_SLATE_HI, CR_SLATE_DK, CR_OUTLINE);
        }
    }

    let icx = if block {
        (if r.w >= 52.0 { r.x + 18.0 } else { r.cx() }).round()
    } else {
        lerp(r.cx(), r.x + 18.0, smoothstep(34.0, 52.0, r.w)).round()
    };
    let icy = r.cy().round();
    {
        // 全阶段纯像素图标：取景框 2px 方括号 / 录制 2px 方环 + 6×6 红方块芯
        match icon {
            NavShortcutIcon::Snip => {
                let h = 6.0f32;
                let arm = 5.0f32;
                let t = 2.0f32;
                for (sx, sy) in [(-1.0f32, -1.0f32), (1.0, -1.0), (-1.0, 1.0), (1.0, 1.0)] {
                    let hx = if sx < 0.0 { icx - h } else { icx + h - arm };
                    let hy = if sy < 0.0 { icy - h } else { icy + h - t };
                    let vx = if sx < 0.0 { icx - h } else { icx + h - t };
                    let vy = if sy < 0.0 { icy - h } else { icy + h - arm };
                    p.px_raw(Rect::new(hx, hy, arm, t), fg);
                    p.px_raw(Rect::new(vx, vy, t, arm), fg);
                }
            }
            NavShortcutIcon::Record => {
                p.rect_border(
                    Rect::new(icx - 6.0, icy - 6.0, 12.0, 12.0),
                    with_a(fg, 0),
                    0.0,
                    fg,
                    2.0,
                );
                p.px_raw(Rect::new(icx - 3.0, icy - 3.0, 6.0, 6.0), dot);
            }
        }
    }

    // 文字固定字号与排版宽度（不触发省略号重排），按 8px 像素块分段揭开
    let full_w = estimate_text_width(label, 11.5) + 6.0;
    let clip_w = px_text_clip_w(text_lvl, full_w);
    if clip_w > 1.0 {
        let tx = (icx + 10.0).round();
        let ty = (r.cy() - 8.0).round();
        let clip_l = (tx - 1.0).round();
        let col = if block { [fg[0], fg[1], fg[2], 255] } else { fg };
        p.text_clipped(
            label,
            tx,
            ty,
            11.5,
            16.0,
            false,
            col,
            full_w,
            0,
            [clip_l, (r.y + 1.0).round(), clip_w, (r.h - 2.0).round()],
        );
    }
    p.hit(r, action);
}

// ─────────────── 控制页几何（点击 / 拖动滑块与绘制共用；对齐旧版 ControlsPage） ───────────────
const CTRL_COL_GAP: f32 = 10.0;
/// 右侧 2×2 磁贴网格总宽（旧版 gw.setFixedWidth(270)）
const CTRL_TILE_W: f32 = 270.0;
const CTRL_TILE_H: f32 = 52.0;
const CTRL_TILE_GAP: f32 = 8.0;
const CTRL_SLIDER_H: f32 = 34.0;
const CTRL_SLIDER_GAP: f32 = 8.0;
const CTRL_CARD_H: f32 = 82.0;
/// Create 主题控制页紧凑排布：左右两栏块高均为 186，在 252 内容区内上下各留 33。
/// 左栏 42+8+42+10+84，右栏 56+9+56+9+56。
const CTRL_CREATE_SLIDER_H: f32 = 42.0;
const CTRL_CREATE_SLIDER_GAP: f32 = 8.0;
const CTRL_CREATE_CARD_GAP: f32 = 10.0;
const CTRL_CREATE_CARD_H: f32 = 84.0;
const CTRL_CREATE_TILE_H: f32 = 56.0;
const CTRL_CREATE_TILE_GAP: f32 = 9.0;
const CTRL_CREATE_PAD_Y: f32 = 33.0;
/// 液态主题下左栏与右侧磁贴网格统一从页标题下方 40px 处开始，避免页标题压住音量滑条。
const CTRL_LIQUID_PAD_Y: f32 = 40.0;
const CTRL_SEG_W: f32 = 156.0;
const CTRL_CARD_PAD_L: f32 = 14.0;
const CTRL_CARD_PAD_R: f32 = 10.0;
const CTRL_CARD_PAD_Y: f32 = 10.0;
const CTRL_ROW1_H: f32 = 28.0;
const CTRL_ROW2_H: f32 = 28.0;
const CTRL_ROW_GAP: f32 = 6.0;

fn controls_content_rect() -> Rect {
    let h = panel_h_for(Page::Controls, false);
    content_rect(Rect::new(PANEL_X, WIN_H - h, PANEL_W, h))
}

fn controls_left_w(c: &Rect) -> f32 {
    c.w - CTRL_TILE_W - CTRL_COL_GAP
}

/// 返回控制页两个滑块（音量、亮度）的静止矩形；Create 用更高更饱满的滑条铺满左栏。
pub fn controls_slider_rects_for(create: bool) -> (Rect, Rect) {
    let c = controls_content_rect();
    let w = controls_left_w(&c);
    let (h, gap) = {
        (CTRL_CREATE_SLIDER_H, CTRL_CREATE_SLIDER_GAP)
    };
    let pad_y = { CTRL_CREATE_PAD_Y };
    (
        Rect::new(c.x, c.y + pad_y, w, h),
        Rect::new(c.x, c.y + pad_y + h + gap, w, h),
    )
}

/// 代理卡片（左侧滑块下方）：客户端名 + 速率 + 打开按钮 / 模式分段 + 节点胶囊。
fn controls_card_rect_for(create: bool) -> Rect {
    let c = controls_content_rect();
    let w = controls_left_w(&c);
    {
        let y = c.y
            + CTRL_CREATE_PAD_Y
            + CTRL_CREATE_SLIDER_H * 2.0
            + CTRL_CREATE_SLIDER_GAP
            + CTRL_CREATE_CARD_GAP;
        Rect::new(c.x, y, w, CTRL_CREATE_CARD_H)
    }
}

/// 卡片第二行的分段控件（规则 / 全局 / 直连）。
fn controls_seg_rect_for(create: bool) -> Rect {
    let card = controls_card_rect_for(create);
    Rect::new(
        card.x + CTRL_CARD_PAD_L,
        card.y + CTRL_CARD_PAD_Y + CTRL_ROW1_H + CTRL_ROW_GAP,
        CTRL_SEG_W,
        CTRL_ROW2_H,
    )
}

fn controls_open_rect_for(create: bool) -> Rect {
    let card = controls_card_rect_for(create);
    Rect::new(
        card.x + card.w - CTRL_CARD_PAD_R - CTRL_ROW1_H,
        card.y + CTRL_CARD_PAD_Y,
        CTRL_ROW1_H,
        CTRL_ROW1_H,
    )
}

/// 代理客户端名称缩写（旧版 short_node：含 @ 取 @ 后 5 个字符）。
fn short_node(name: &str) -> String {
    if let Some((_, rest)) = name.split_once('@') {
        rest.chars().take(5).collect()
    } else {
        name.to_string()
    }
}

fn clash_node_label(controls: &ControlsState) -> String {
    if !controls.clash_api {
        return "—".to_string();
    }
    let short = short_node(&controls.clash_node);
    if let Some(ms) = controls.clash_delay {
        format!("{short}  {ms}ms")
    } else {
        short
    }
}

/// 节点胶囊（对齐旧版 PillButton：图标 + 文字，最大宽 190，右对齐卡片内边缘）。
fn controls_node_rect_for(create: bool, controls: &ControlsState) -> Rect {
    let card = controls_card_rect_for(create);
    let seg = controls_seg_rect_for(create);
    let right = card.x + card.w - CTRL_CARD_PAD_R;
    let max_w = (right - (seg.x + seg.w + 8.0)).max(60.0);
    let label = clash_node_label(controls);
    let want = (estimate_text_width(&label, 12.5) + 46.0).clamp(64.0, 190.0);
    let w = want.min(max_w);
    Rect::new(
        right - w,
        seg.y,
        w,
        CTRL_ROW2_H,
    )
}

/// 右侧磁贴网格：WLAN / 蓝牙 / 系统代理 / 捕获设置 + 整行「开机自启动」。
fn controls_tile_rects_for(create: bool) -> (Rect, Rect, Rect, Rect, Rect) {
    let c = controls_content_rect();
    let grid_x = c.x + c.w - CTRL_TILE_W;
    let (th, gap) = {
        (CTRL_CREATE_TILE_H, CTRL_CREATE_TILE_GAP)
    };
    let tw = (CTRL_TILE_W - gap) * 0.5;
    let y0 = {
        c.y + CTRL_CREATE_PAD_Y
    };
    let x1 = grid_x + tw + gap;
    let y1 = y0 + th + gap;
    let y2 = y1 + th + gap;
    (
        Rect::new(grid_x, y0, tw, th),
        Rect::new(x1, y0, tw, th),
        Rect::new(grid_x, y1, tw, th),
        Rect::new(x1, y1, tw, th),
        Rect::new(grid_x, y2, CTRL_TILE_W, th),
    )
}

/// 节点选择浮层：像旧版 QMenu 一样弹在灵动岛上方，最多显示 5 行、滚轮滚动。
/// 节点选择面板内嵌在控制页内容区（与「捕获设置」同一网格与高度），每页 5 行。
const CLASH_MENU_ROWS: usize = 5;
const CLASH_MENU_ROW_STEP: f32 = 34.0;

/// 旧版 fmt_bytes(n, True) 同款速率格式：0B/s、12.3K/s、1.5M/s。
fn fmt_rate(v: f64) -> String {
    let units = ["B", "K", "M", "G", "T"];
    let mut n = v.max(0.0);
    let mut i = 0usize;
    while n >= 1024.0 && i < units.len() - 1 {
        n /= 1024.0;
        i += 1;
    }
    if n >= 100.0 || i == 0 {
        format!("{n:.0}{}/s", units[i])
    } else {
        format!("{n:.1}{}/s", units[i])
    }
}

fn ease_out_cubic(t: f32) -> f32 {
    let t = t.clamp(0.0, 1.0);
    1.0 - (1.0 - t).powi(3)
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

fn char_estimate_width(c: char, size: f32) -> f32 {
    let f = if c.is_ascii() {
        if c == ' ' {
            0.32
        } else { if c.is_ascii_uppercase() {
            0.66
        } else {
            0.56
        } }
    } else {
        1.0
    };
    f * size
}

fn truncate_to_width(text: &str, size: f32, max_w: f32) -> String {
    if estimate_text_width(text, size) <= max_w {
        return text.to_string();
    }
    let ell_w = char_estimate_width('…', size);
    let mut out = String::new();
    let mut w = 0.0f32;
    for c in text.chars() {
        let cw = char_estimate_width(c, size);
        if w + cw + ell_w > max_w {
            break;
        }
        out.push(c);
        w += cw;
    }
    out.push('…');
    out
}

fn append_ellipsis_to_fit(text: &str, size: f32, max_w: f32) -> String {
    let ell_w = char_estimate_width('…', size);
    let mut out = String::new();
    let mut w = 0.0f32;
    for c in text.chars() {
        let cw = char_estimate_width(c, size);
        if w + cw + ell_w > max_w {
            break;
        }
        out.push(c);
        w += cw;
    }
    out.push('…');
    out
}

/// 按估算宽度把正文折成最多 max_lines 行；放不下时末行补省略号。
fn wrap_text_lines(text: &str, size: f32, max_w: f32, max_lines: usize) -> Vec<String> {
    let mut lines: Vec<String> = Vec::new();
    let max_w = max_w.max(20.0);
    let mut cur = String::new();
    let mut cur_w = 0.0f32;
    let mut truncated = false;
    for c in text.chars() {
        if c == '\n' {
            lines.push(std::mem::take(&mut cur));
            cur_w = 0.0;
            if lines.len() >= max_lines {
                truncated = true;
                break;
            }
            continue;
        }
        let cw = char_estimate_width(c, size);
        if cur_w + cw > max_w && !cur.is_empty() {
            lines.push(std::mem::take(&mut cur));
            cur_w = 0.0;
            if lines.len() >= max_lines {
                truncated = true;
                break;
            }
        }
        cur.push(c);
        cur_w += cw;
    }
    if lines.len() < max_lines {
        if !cur.is_empty() {
            lines.push(cur);
        }
    } else { if truncated || !cur.is_empty() {
        if let Some(last) = lines.last_mut() {
            *last = append_ellipsis_to_fit(last, size, max_w);
        }
    } }
    lines
}

/// 把 Unix 时间戳转成本地 HH:MM（用当前系统时区偏移换算，足够用于卡片显示）。
fn hm_of_unix(ts: f64) -> (u16, u16) {
    use windows::Win32::System::SystemInformation::GetLocalTime;
    let st = unsafe { GetLocalTime() };
    let now_local = st.wHour as f64 * 3600.0
        + st.wMinute as f64 * 60.0
        + st.wSecond as f64
        + st.wMilliseconds as f64 / 1000.0;
    let now_utc = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs_f64())
        .unwrap_or(0.0);
    let utc_day = now_utc.rem_euclid(86400.0);
    let mut offset = now_local - utc_day;
    while offset > 43200.0 {
        offset -= 86400.0;
    }
    while offset < -43200.0 {
        offset += 86400.0;
    }
    let local = (ts + offset).rem_euclid(86400.0);
    let h = (local / 3600.0).floor() as u16;
    let m = ((local % 3600.0) / 60.0).floor() as u16;
    (h.min(23), m.min(59))
}

/// 估算文本宽度（用于歌词最长句宽度与跑马灯判断，无需测量字体）
fn estimate_text_width(s: &str, size: f32) -> f32 {
    let mut w = 0.0f32;
    for c in s.chars() {
        w += char_estimate_width(c, size);
    }
    w
}

// ─────────────── 收起态音乐胶囊：按当前歌词完整显示的尺寸 ───────────────
/// 左右固定元素（封面、间距、律动条、播放键）占用的宽度：文本可用宽 = 胶囊宽 - 122
const MUSIC_TEXT_CHROME: f32 = 126.0;
const MUSIC_MIN_W: f32 = 334.0;
/// 窗口逻辑宽 900，胶囊最宽 880，左右各留 10px 安全边
const MUSIC_MAX_W: f32 = 880.0;
/// Create 收起态音乐胶囊更紧凑的宽度区间（不含右侧天气栏），歌词过长时缩小字号完整显示。
const MUSIC_MIN_W_CREATE: f32 = 250.0;
const MUSIC_MAX_W_CREATE: f32 = 340.0;
/// 收起态音乐/下载/消息右侧沿用与空闲车票一致的天气+日期两行文案（不放天气图标）。
const WEATHER_INFO_W: f32 = 76.0;
const WEATHER_INFO_PAD: f32 = 16.0;
const MUSIC_FONT: f32 = 13.0;
const MUSIC_TEXT_PAD: f32 = 24.0;

// 主页展开态中部歌词卡：位于三栏中段（与左右各留 12 间距），卡内再留 8px 边框与 6px 文字边距
const HOME_LYRIC_W: f32 = 256.0;
const HOME_LYRIC_TEXT_W: f32 = HOME_LYRIC_W - 28.0;
const HOME_LYRIC_ANCHOR_FRAC: f32 = 0.47;
const HOME_LYRIC_FONT: f32 = 14.5;
const HOME_LYRIC_LINE_H: f32 = 20.5;
const HOME_LYRIC_TRANS_FONT: f32 = 11.5;
const HOME_LYRIC_TRANS_LINE_H: f32 = 16.0;
const HOME_LYRIC_TRANS_GAP: f32 = 2.0;
const HOME_LYRIC_ROW_GAP: f32 = 12.0;

#[derive(Clone, Debug)]
struct HomeLyricRow {
    top: f32,
    height: f32,
    center: f32,
    orig: Vec<String>,
    trans: Vec<String>,
}

/// 歌词折行：中文按字断行，英文按单词断行，避免把 tonight 拆成 tonig / ht。
fn wrap_lyric_display(text: &str, size: f32, max_w: f32, max_lines: usize) -> Vec<String> {
    if max_lines == 0 {
        return Vec::new();
    }
    let mut out: Vec<String> = Vec::new();
    let max_w = max_w.max(20.0);
    let mut cur = String::new();
    let mut cur_w = 0.0f32;
    let mut truncated = false;

    'paragraphs: for para in text.split('\n') {
        if para.trim().is_empty() {
            continue;
        }
        if out.len() >= max_lines {
            truncated = true;
            break;
        }
        let mut tokens: Vec<String> = Vec::new();
        let mut ascii = String::new();
        for ch in para.chars() {
            if ch.is_ascii() && !ch.is_whitespace() {
                ascii.push(ch);
            } else {
                if !ascii.is_empty() {
                    tokens.push(std::mem::take(&mut ascii));
                }
                if ch.is_whitespace() {
                    if !tokens.last().map(|s| s == " ").unwrap_or(false) {
                        tokens.push(" ".to_string());
                    }
                } else {
                    tokens.push(ch.to_string());
                }
            }
        }
        if !ascii.is_empty() {
            tokens.push(ascii);
        }

        for token in tokens {
            if token == " " {
                if !cur.is_empty() {
                    let sw = char_estimate_width(' ', size);
                    if cur_w + sw <= max_w {
                        cur.push(' ');
                        cur_w += sw;
                    }
                }
                continue;
            }
            let tw = estimate_text_width(&token, size);
            if tw <= max_w {
                if cur_w + tw > max_w && !cur.trim().is_empty() {
                    out.push(cur.trim_end().to_string());
                    cur.clear();
                    cur_w = 0.0;
                    if out.len() >= max_lines {
                        truncated = true;
                        break 'paragraphs;
                    }
                }
                cur.push_str(&token);
                cur_w += tw;
            } else {
                // 超长英文单词 / 连续无空格串：退化为按字符断行
                for c in token.chars() {
                    let cw = char_estimate_width(c, size);
                    if cur_w + cw > max_w && !cur.is_empty() {
                        out.push(cur.trim_end().to_string());
                        cur.clear();
                        cur_w = 0.0;
                        if out.len() >= max_lines {
                            truncated = true;
                            break 'paragraphs;
                        }
                    }
                    cur.push(c);
                    cur_w += cw;
                }
            }
        }
        if !cur.trim().is_empty() {
            out.push(cur.trim_end().to_string());
            cur.clear();
            cur_w = 0.0;
        }
    }

    if truncated {
        if let Some(last) = out.last_mut() {
            let with_ell = format!("{last}…");
            if estimate_text_width(&with_ell, size) <= max_w {
                *last = with_ell;
            } else {
                *last = append_ellipsis_to_fit(last, size, max_w);
            }
        }
    }
    out
}

fn home_lyric_rows(lyrics: &Lyrics) -> Vec<HomeLyricRow> {
    let mut rows = Vec::with_capacity(lyrics.lines.len());
    let mut y = 0.0f32;
    for (i, raw) in lyrics.lines.iter().enumerate() {
        let text = raw.trim();
        let orig = if text.is_empty() {
            vec!["♪".to_string()]
        } else {
            wrap_lyric_display(text, HOME_LYRIC_FONT, HOME_LYRIC_TEXT_W, 3)
        };
        let tr = lyrics.trans.get(i).map(|s| s.trim()).unwrap_or("");
        let trans = if tr.is_empty() {
            Vec::new()
        } else {
            wrap_lyric_display(tr, HOME_LYRIC_TRANS_FONT, HOME_LYRIC_TEXT_W, 2)
        };
        let trans_h = if trans.is_empty() {
            0.0
        } else {
            HOME_LYRIC_TRANS_GAP + trans.len() as f32 * HOME_LYRIC_TRANS_LINE_H
        };
        let h = orig.len() as f32 * HOME_LYRIC_LINE_H + trans_h;
        rows.push(HomeLyricRow {
            top: y,
            height: h,
            center: y + h * 0.5,
            orig,
            trans,
        });
        y += h + HOME_LYRIC_ROW_GAP;
    }
    rows
}

fn home_lyric_scroll_target(rows: &[HomeLyricRow], idx: i32) -> f32 {
    if rows.is_empty() {
        return 0.0;
    }
    let i = if idx < 0 { 0 } else { idx as usize };
    rows[i.min(rows.len() - 1)].center
}

/// 给定歌词文本，返回 (胶囊目标宽度, 字号)。
/// 常见句保持 13px 并让胶囊随句子长度伸缩；超过胶囊上限的长句整体缩小字号，保证整句完整显示不省略。
/// extra_chrome 为右侧追加内容（Create 收起态右侧天气文字栏）预留的宽度，总宽仍不超过 MUSIC_MAX_W。
fn music_lyric_layout_bounds(
    text: &str,
    extra_chrome: f32,
    min_total_w: f32,
    max_total_w: f32,
) -> (f32, f32) {
    let est = estimate_text_width(text, MUSIC_FONT);
    // estimate 是近似字宽，留 8% + 12px 余量，避免真实字形略宽时被省略号截断
    let est_safe = est * 1.08;
    let want_text = est_safe + 12.0;
    let extra = extra_chrome.max(0.0);
    let chrome = MUSIC_TEXT_CHROME + extra;
    let want_w = (want_text + chrome + MUSIC_TEXT_PAD).clamp(min_total_w, max_total_w);
    let tw = (want_w - chrome).max(20.0);
    let usable = (tw - MUSIC_TEXT_PAD).max(10.0);
    let font = if want_text > usable {
        // 固定 12px 余量后按比例缩小字形，使 est*1.08*scale + 12 恰好落进可用宽度
        let scaled = MUSIC_FONT * ((usable - 12.0).max(4.0) / est_safe.max(1.0));
        scaled.clamp(7.0, MUSIC_FONT)
    } else {
        MUSIC_FONT
    };
    (want_w, font)
}

fn music_lyric_layout_with_extra(text: &str, extra_chrome: f32) -> (f32, f32) {
    let extra = extra_chrome.max(0.0);
    music_lyric_layout_bounds(text, extra, MUSIC_MIN_W + extra, MUSIC_MAX_W)
}

#[cfg(test)]
fn music_lyric_layout(text: &str) -> (f32, f32) {
    music_lyric_layout_with_extra(text, 0.0)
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
    pub fn shift(&self, dx: f32, dy: f32) -> Self {
        Self::new(self.x + dx, self.y + dy, self.w, self.h)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CompactMode {
    Clock,
    Download,
    DragOpen,
    StashTease,
    Music,
    Message,
}

pub struct Ui {
    // 几何弹簧（逻辑像素）
    pub sw: Spring,
    pub sh: Spring,
    pub glass_k: Spring,
    pub compact_a: Spring,
    pub content_a: Spring,
    /// Tab 栏像素游戏风状态机：7 个按钮（5 个导航项 + 截图/录制）各自的离散关键帧序号
    nav_px_pos: [u8; NAV_PX_ITEMS],
    nav_px_delay: [u8; NAV_PX_ITEMS],
    nav_px_pop: [u8; NAV_PX_ITEMS],
    /// 底栏背景铺砖对数（0..=NAV_PX_BG_PAIRS）
    nav_px_bg: u8,
    nav_px_bg_delay: u8,
    nav_px_acc: f32,
    nav_px_last_dir: bool,
    pub poke: Spring,
    pub box_open: Spring,
    pub page_t: Spring,
    /// 每个导航项的当前宽度（弹簧驱动：选中项展开文字，其余收成图标）
    nav_w: [Spring; 5],
    /// 选中底块：跟随当前项位置/宽度带一点过冲滑动
    nav_pill_x: Spring,
    nav_pill_w: Spring,
    nav_bounce: [Spring; 5],
    nav_hover_amt: [Spring; 5],
    nav_hover_idx: Option<usize>,
    /// 展开后必须等鼠标真正滑动过才启用悬停切页，避免刚悬停展开时停留在底部导航上误切页
    nav_armed: bool,
    nav_last_cursor: Option<(f32, f32)>,
    /// 0ms 定时切页队列：记录页面与到期时间（now + 0ms），下一次调度立即执行
    pending_nav: Option<(Page, Instant)>,
    pub view_t: Spring,
    pub media_hover: Spring,

    // 控制页弹簧：滑块填充值 / 磁贴开关状态
    ctrl_vol: Spring,
    ctrl_bri: Spring,
    ctrl_wifi: Spring,
    ctrl_bt: Spring,
    ctrl_proxy: Spring,
    ctrl_startup: Spring,
    ctrl_mode: Spring,
    /// 捕获设置浮层：是否打开、当前标签（0 截图 / 1 录制 / 2 滤镜 / 3 输出）与当前页
    pub capture_settings_open: bool,
    pub capture_tab: u8,
    pub capture_scroll: usize,
    pub capture_cfg: CaptureConfig,
    pub capture_status: String,
    /// 节点选择浮层开关与滚动位置
    pub node_menu_open: bool,
    pub node_menu_scroll: usize,
    /// 浮层关闭后的驻留宽限：光标还停在面板上方菜单原位置时，给时间移回面板再判定收起
    menu_grace_until: Option<Instant>,

    // 收起态视图（滚轮切换 clock / music）与音乐歌词状态
    pub compact_view: CompactView,
    pub compact_w: f32,
    /// 收起态目标高度（横向 36 起，侧边纵向按内容变化）
    pub compact_h: f32,
    /// 左侧分裂时间小胶囊的弹出弹簧
    split_clock: Spring,
    pub show_split_clock: bool,
    // 微信新消息预览（收起态）
    pub unread_wechat: u32,
    pub msg: Option<WeChatMessage>,
    pub msg_hover: bool,
    /// 当前电脑是否同时开着多个微信实例（多账号时消息上方显示账号名）
    pub multi_wechat: bool,
    /// 消息预览是否叠在放歌/下载等内容上方（灵动岛纵向延长一倍）
    pub msg_stacked: bool,
    /// 下载任务是否有进行中的条目（用于判断收起态底部基础内容是否被占用）
    pub downloads_active: bool,
    msg_until: Option<Instant>,
    msg_queued: Option<(WeChatMessage, Instant)>,
    lyr_song_key: String,
    lyr_idx: i32,
    lyr_prev: String,
    lyr_t: f64,
    lyr_cur: String,
    lyr_is_lyric: bool,
    lyr_prev_center: bool,
    /// 收起态音乐歌词当前字号（长句会自动缩小以完整显示）
    lyr_font: f32,
    /// 主页中部滚动歌词：当前曲目 key、是否已对齐到当前行、平滑滚动位移（像素）
    home_lyr_song_key: String,
    home_lyr_ready: bool,
    home_lyr_scroll: Spring,
    home_lyr_rows: Vec<HomeLyricRow>,

    // 展开状态机
    pub pinned: bool,
    /// 当前用户是否已开启开机自启动（由 main 从注册表 Run 键读取）
    pub autostart: bool,
    /// 液态玻璃折射固定开启（设置页不再提供开关）
    /// 设置页「检查更新并获取」的状态文案与忙碌标记（由 main 的更新线程写入）
    pub update_status: String,
    pub update_busy: bool,
    /// 收起态时钟右侧的天气文案（区县名 / 天气状态，由后台天气线程写入）
    pub weather_place: String,
    pub weather_desc: String,
    pub weather_code: Option<i64>,
    pub weather_temp: Option<f32>,
    /// 主页“天气动效”开关：关闭后不显示车票天气特效（天气文案保留），默认开启
    pub weather_fx_enabled: bool,
    /// 上一帧是否启用了需要持续重绘的天气特效动画（由 build_scene 写入）
    weather_fx_anim: bool,
    /// 收起态待机“呼吸”包络弹簧（Create 主题：稳定停靠时趋 1，展开/拖拽/箱子介入时回 0）
    breath_env: Spring,
    /// 当前是否处于平静收起待机（可呼吸）状态
    breath_calm: bool,
    /// 当前吸附的屏幕边缘；决定展开面板与收起胶囊相对窗口的位置
    pub edge: Edge,
    /// 灵动岛视觉整体（主岛 + 车票存根）的沿边中点（窗口逻辑坐标）；主线程按屏幕比例换算后写入
    pub body_along: f32,
    /// 相对吸附边的法向间隙（逻辑像素）：0 贴边，>0 离开边缘，<0 冲过边缘（挤压回弹）
    pub body_gap: f32,
    /// 正在拖动：本体悬浮跟随光标，不再贴边
    pub body_free: bool,
    /// 拖动时灵动岛视觉整体（含车票存根）中点在本窗口内的逻辑坐标
    pub body_free_center: (f32, f32),
    pub expanded_target: bool,
    pub perp_started: bool,
    pub expand_started: Option<Instant>,
    hover_since: Option<Instant>,
    leave_since: Option<Instant>,

    // 拖拽/暂存提示
    pub drag_hover: bool,
    pub drag_count: usize,
    /// 主按键按住胶囊准备拖动 / 正在移动窗口：暂停悬停展开
    pub drag_hold: bool,
    /// 拖动窗口松手后，光标离开胶囊范围前不再自动悬停展开
    hover_lock: bool,
    pub stash_tease_until: Option<Instant>,
    pub stash_box_show: bool,
    pub stash_box_active: bool,
    pub stash_count: usize,
    stash_has_items: bool,

    // 页面
    pub page: Page,
    pub hover_action: Option<Action>,
    hits: Vec<(Rect, Action)>,

    pub cursor: Option<(f32, f32)>,
}

impl Ui {
    pub fn new(pinned: bool) -> Self {
        // 常驻展开模式直接从展开尺寸起步，避免卡在“目标已展开但弹簧仍为胶囊尺寸”
        let (sw, sh) = if pinned {
            (PANEL_W, HOME_PANEL_H)
        } else {
            (COMPACT_W, COMPACT_H)
        };
        let (glass_k, compact_a, content_a) = if pinned { (1.0, 0.0, 1.0) } else { (0.0, 1.0, 0.0) };
        // 实机验收用初始页开关（仅显式设置 WISLAND_QA_PAGE=0..4 时生效，正常启动恒为主页）
        let init_page = std::env::var("WISLAND_QA_PAGE")
            .ok()
            .and_then(|v| v.trim().parse::<usize>().ok())
            .and_then(|i| NAV_TABS.get(i).map(|t| t.0))
            .unwrap_or(Page::Home);
        let init_idx = page_index(init_page);
        let nav_w: [Spring; 5] = std::array::from_fn(|_| Spring::new(NAV_SLOT_W, 700.0, 0.62));
        let init_rects = nav_slot_rects();
        Self {
            sw: Spring::new(sw, 950.0, 0.80),
            sh: Spring::new(sh, 760.0, 0.82),
            glass_k: Spring::new(glass_k, 700.0, 0.85),
            compact_a: Spring::new(compact_a, 850.0, 1.0),
            content_a: Spring::new(content_a, 700.0, 0.95),
            nav_px_pos: if pinned { [NAV_PX_MAX; NAV_PX_ITEMS] } else { [0; NAV_PX_ITEMS] },
            nav_px_delay: [0; NAV_PX_ITEMS],
            nav_px_pop: [0; NAV_PX_ITEMS],
            nav_px_bg: if pinned { NAV_PX_BG_PAIRS } else { 0 },
            nav_px_bg_delay: 0,
            nav_px_acc: 0.0,
            nav_px_last_dir: pinned,
            poke: Spring::new(0.0, 420.0, 0.77),
            box_open: Spring::new(0.0, 520.0, 0.72),
            page_t: Spring::new(1.0, 520.0, 0.95),
            nav_w,
            nav_pill_x: Spring::new(init_rects[init_idx].x, 1000.0, 0.70),
            nav_pill_w: Spring::new(init_rects[init_idx].w, 1000.0, 0.70),
            nav_bounce: std::array::from_fn(|_| Spring::new(0.0, 340.0, 0.34)),
            nav_hover_amt: std::array::from_fn(|_| Spring::new(0.0, 400.0, 1.0)),
            nav_hover_idx: None,
            pending_nav: None,
            nav_armed: pinned,
            nav_last_cursor: None,
            view_t: Spring::new(1.0, 680.0, 0.95),
            media_hover: Spring::new(0.0, 260.0, 0.6),
            ctrl_vol: Spring::new(0.0, 520.0, 1.0),
            ctrl_bri: Spring::new(0.0, 520.0, 1.0),
            ctrl_wifi: Spring::new(0.0, 380.0, 0.85),
            ctrl_bt: Spring::new(0.0, 380.0, 0.85),
            ctrl_proxy: Spring::new(0.0, 380.0, 0.85),
            ctrl_startup: Spring::new(0.0, 380.0, 0.85),
            ctrl_mode: Spring::new(0.0, 520.0, 0.72),
            capture_settings_open: false,
            capture_tab: 0,
            capture_scroll: 0,
            capture_cfg: CaptureConfig::default(),
            capture_status: "尚未执行捕获".into(),
            node_menu_open: false,
            node_menu_scroll: 0,
            menu_grace_until: None,
            compact_view: CompactView::Clock,
            compact_w: COMPACT_W,
            compact_h: COMPACT_H,
            split_clock: Spring::new(0.0, 520.0, 0.72),
            show_split_clock: false,
            unread_wechat: 0,
            msg: None,
            msg_hover: false,
            multi_wechat: false,
            msg_stacked: false,
            downloads_active: false,
            msg_until: None,
            msg_queued: None,
            lyr_song_key: String::new(),
            lyr_idx: -2,
            lyr_prev: String::new(),
            lyr_t: 0.0,
            lyr_cur: String::new(),
            lyr_is_lyric: false,
            lyr_prev_center: false,
            lyr_font: 13.0,
            home_lyr_song_key: String::new(),
            home_lyr_ready: false,
            home_lyr_scroll: Spring::new(0.0, 230.0, 0.86),
            home_lyr_rows: Vec::new(),
            pinned,
            autostart: false,
            update_status: String::new(),
            update_busy: false,
            weather_place: String::new(),
            weather_desc: String::new(),
            weather_code: None,
            weather_temp: None,
            weather_fx_enabled: true,
            weather_fx_anim: false,
            breath_env: Spring::new(0.0, 36.0, 1.0),
            breath_calm: false,
            edge: Edge::Bottom,
            body_along: WIN_W * 0.5,
            body_gap: 0.0,
            body_free: false,
            body_free_center: (WIN_W * 0.5, WIN_H * 0.5),
            expanded_target: pinned,
            perp_started: pinned,
            expand_started: None,
            hover_since: None,
            leave_since: None,
            drag_hover: false,
            drag_count: 0,
            drag_hold: false,
            hover_lock: false,
            stash_tease_until: None,
            stash_box_show: false,
            stash_box_active: false,
            stash_count: 0,
            stash_has_items: false,
            page: init_page,
            hover_action: None,
            hits: Vec::new(),
            cursor: None,
        }
    }

    /// 沿吸附边放置展开面板时的实际左上角（窗口逻辑坐标）。
    /// 面板宽 640、高 h；沿边方向按面板尺寸夹紧在窗口内。
    fn panel_origin_for_h(&self, h: f32) -> (f32, f32) {
        match self.edge {
            Edge::Bottom | Edge::Top => {
                // 展开态沿用「左侧时间存根 + 右侧主岛」的邮票布局：整体宽 = 存根 + 主面板，
                // body_along 是整枚邮票的中点；返回的始终是右侧主面板（640 宽）的原点。
                let total_w = PANEL_W + STUB_W;
                let half_total = total_w * 0.5;
                let cx_total = clamp_island_mid(self.body_along, total_w, WIN_W);
                let main_x = cx_total - half_total + STUB_W;
                let y = if self.edge == Edge::Bottom {
                    WIN_H - h
                } else {
                    0.0
                };
                (main_x, y)
            }
            Edge::Left | Edge::Right => {
                // 侧边纵向：存根接在主面板上方，body_along 是整枚邮票的中点。
                let total_h = h + STUB_H_SIDE;
                let half_total = total_h * 0.5;
                let cy_total = clamp_island_mid(self.body_along, total_h, WIN_H);
                let y = cy_total - half_total + STUB_H_SIDE;
                let x = if self.edge == Edge::Left {
                    0.0
                } else {
                    WIN_W - PANEL_W
                };
                (x, y)
            }
        }
    }

    /// 展开页内容（按旧版底边基准绘制，再整体平移到当前吸附边）的位移量。
    pub fn content_offset(&self) -> (f32, f32) {
        let h = self.panel_h_target();
        let (x, y) = self.panel_origin_for_h(h);
        (x - PANEL_X, y - (WIN_H - h))
    }

    /// 控制页音量 / 亮度滑块在当前窗口中的实际矩形。
    pub fn control_slider_rects(&self) -> (Rect, Rect) {
        let (dx, dy) = self.content_offset();
        let (v, b) = controls_slider_rects_for(true);
        (v.shift(dx, dy), b.shift(dx, dy))
    }

    /// 主页媒体区在当前窗口中的实际矩形（用于封面悬停弹簧）。
    pub fn home_media_rect_actual(&self) -> Rect {
        let (dx, dy) = self.content_offset();
        home_media_rect().shift(dx, dy)
    }

    /// 本体几何：综合边吸附、回弹挤压、展开时的沿边夹紧与自由拖动。
    fn body_geom(&self, target_h: f32) -> Rect {
        let base_w = self.sw.x.max(1.0);
        let base_h = self.sh.x.max(1.0);
        let poke = if !self.body_free && self.body_gap.abs() < 0.05 && base_w < 280.0 {
            self.poke.x
        } else {
            0.0
        };
        let mut ew = base_w * (1.0 + 0.05 * poke);
        let mut eh = base_h * (1.0 - 0.14 * poke);

        let stub_along = self.stub_extent_for_edge(self.edge);
        if self.body_free {
            let (mut cx, mut cy) = self.body_free_center;
            // body_free_center 存的是整座灵动岛（含存根）的视觉中点，主岛本体需要反向让出存根
            if self.edge.horizontal() {
                cx += stub_along * 0.5;
            } else {
                cy += stub_along * 0.5;
            }
            return Rect::new(cx - ew * 0.5, cy - eh * 0.5, ew, eh);
        }

        let gap = self.body_gap;
        let over = (-gap).max(0.0);
        let eff_gap = gap.max(0.0);
        if over > 0.0 {
            // 冲过屏幕边缘：沿边方向拉宽、法向压扁，形成 Q 弹触底挤压
            if self.edge.horizontal() {
                ew += over * 1.1;
                eh = (eh - over).max(base_h * 0.62);
            } else {
                eh += over * 1.1;
                ew = (ew - over).max(base_w * 0.62);
            }
        }

        match self.edge {
            Edge::Top | Edge::Bottom => {
                // 中点 = 主岛 + 车票存根视觉整体的中点；主岛本体始终让出左侧存根后围绕它居中，
                // 这样收起、展开、贴边与吸附居中都以同一条视觉中线对齐。
                let denom = (PANEL_W - COMPACT_W).max(1.0);
                let e = ((base_w - COMPACT_W) / denom).clamp(0.0, 1.0);
                let env_mid = clamp_island_mid(self.body_along, ew + stub_along, WIN_W);
                // 收起态宽歌词胶囊可能比普通胶囊宽很多：始终整颗留在窗口画布内（左右留 2px）
                let pad = 2.0 * (1.0 - e);
                let lo = ew * 0.5 + pad;
                let hi = (WIN_W - ew * 0.5 - pad).max(lo);
                let cx = (env_mid + stub_along * 0.5).clamp(lo, hi);
                let cy = if self.edge == Edge::Top {
                    eff_gap + eh * 0.5
                } else {
                    (WIN_H + 1.0) - eff_gap - eh * 0.5
                };
                Rect::new(cx - ew * 0.5, cy - eh * 0.5, ew, eh)
            }
            Edge::Left | Edge::Right => {
                // 侧边纵向排版：收起态基础高度随当前内容（时钟/音乐/下载/消息）变化
                let compact_base_h = self.compact_h.max(1.0);
                let denom = (target_h - compact_base_h).max(1.0);
                let e = ((base_h - compact_base_h) / denom).clamp(0.0, 1.0);
                let env_mid = clamp_island_mid(self.body_along, eh + stub_along, WIN_H);
                let pad = 2.0 * (1.0 - e);
                let lo = eh * 0.5 + pad;
                let hi = (WIN_H - eh * 0.5 - pad).max(lo);
                let cy = (env_mid + stub_along * 0.5).clamp(lo, hi);
                let cx = if self.edge == Edge::Left {
                    eff_gap + ew * 0.5
                } else {
                    (WIN_W + 1.0) - eff_gap - ew * 0.5
                };
                Rect::new(cx - ew * 0.5, cy - eh * 0.5, ew, eh)
            }
        }
    }

    pub fn body_rect(&self) -> Rect {
        self.body_geom(self.panel_h_target())
    }

    /// 当前可见车票存根沿吸附边方向占用的长度（动画中随弹簧伸缩）。
    fn stub_extent_for_edge(&self, edge: Edge) -> f32 {
        if !self.show_split_clock {
            return 0.0;
        }
        let k_raw = self.split_clock.x;
        if k_raw <= 0.02 {
            return 0.0;
        }
        let k = k_raw.clamp(0.0, 1.06);
        if edge.horizontal() {
            STUB_W * k
        } else {
            STUB_H_SIDE * k
        }
    }

    /// 供主线程计算拖动 / 居中范围使用的当前存根伸出量。
    pub fn island_stub_extent(&self) -> f32 {
        self.stub_extent_for_edge(self.edge)
    }

    /// 灵动岛视觉整体（主岛 + 当前可见车票存根）的外框。
    pub fn island_rect(&self) -> Rect {
        let body = self.body_rect();
        let Some(sr) = self.split_clock_rect(body) else {
            return body;
        };
        let x0 = body.x.min(sr.x);
        let y0 = body.y.min(sr.y);
        let x1 = (body.x + body.w).max(sr.x + sr.w);
        let y1 = (body.y + body.h).max(sr.y + sr.h);
        Rect::new(x0, y0, x1 - x0, y1 - y0)
    }

    fn panel_h_target(&self) -> f32 {
        panel_h_for(self.page, self.stash_has_items)
    }

    /// 展开态右侧主面板（640 宽）在当前窗口中的实际矩形。
    fn panel_target_rect(&self) -> Rect {
        let h = self.panel_h_target();
        let (x, y) = self.panel_origin_for_h(h);
        Rect::new(x, y, PANEL_W, h)
    }

    /// 展开态整枚「邮票」（存根 + 主面板）的目标矩形，用于交互/保持展开判定。
    fn expanded_stamp_target_rect(&self) -> Rect {
        let main = self.panel_target_rect();
        let (x0, y0, x1, y1) = if self.is_side_edge() {
            // 侧边纵向：存根与收起态一致接在上方（上方放不下时接在下方）
            if main.y >= STUB_H_SIDE + 3.0 {
                (main.x, main.y - STUB_H_SIDE, main.x + main.w, main.y + main.h)
            } else {
                (main.x, main.y, main.x + main.w, main.y + main.h + STUB_H_SIDE)
            }
        } else {
            // 横向：存根接在左侧
            let stub_w = STUB_W;
            (main.x - stub_w, main.y, main.x + main.w, main.y + main.h)
        };
        Rect::new(x0, y0, x1 - x0, y1 - y0)
    }

    /// 静止状态的导航项矩形：5 个固定等宽槽，悬停判定与实际绘制完全一致、绝不漂移。
    fn nav_settled_rects(&self) -> [Rect; 5] {
        nav_slot_rects()
    }

    fn nav_paint_rects(&self) -> [Rect; 5] {
        nav_slot_rects()
    }

    fn snap_nav_layout(&mut self) {
        let active = page_index(self.page);
        for i in 0..NAV_TABS.len() {
            self.nav_w[i].x = NAV_SLOT_W;
            self.nav_w[i].v = 0.0;
            self.nav_w[i].target = NAV_SLOT_W;
        }
        let r = self.nav_settled_rects()[active];
        self.nav_pill_x.x = r.x;
        self.nav_pill_x.v = 0.0;
        self.nav_pill_x.target = r.x;
        self.nav_pill_w.x = r.w;
        self.nav_pill_w.v = 0.0;
        self.nav_pill_w.target = r.w;
    }

    pub fn interactive_rect(&self) -> Rect {
        if self.expanded_target {
            // 节点菜单内嵌在主面板内，不再向外扩展交互区或触发点击穿透
            self.expanded_stamp_target_rect().inflate(6.0)
        } else {
            // 收起态 / 小箱子打开 / 微信预览 / 拖动：本体矩形（含展开的箱体弹簧）外扩一点
            let base = self.body_rect();
            let mut r = base.inflate(12.0);
            if let Some(mr) = self.split_clock_rect(base) {
                let mr = mr.inflate(8.0);
                let x0 = r.x.min(mr.x);
                let y0 = r.y.min(mr.y);
                let x1 = (r.x + r.w).max(mr.x + mr.w);
                let y1 = (r.y + r.h).max(mr.y + mr.h);
                r = Rect::new(x0, y0, x1 - x0, y1 - y0);
            }
            r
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
        self.dismiss_msg_preview();
        self.expanded_target = true;
        self.stash_box_show = false;
        self.stash_box_active = false;
        self.stash_tease_until = None;
        self.box_open.to(0.0, 400.0, 0.9);
        self.perp_started = false;
        self.expand_started = Some(now);
        self.hover_since = None;
        self.leave_since = None;
        self.hover_lock = false;
        self.nav_hover_idx = None;
        self.pending_nav = None;
        self.nav_armed = false;
        self.nav_last_cursor = None;
        for i in 0..NAV_TABS.len() {
            self.nav_hover_amt[i].to(0.0, 400.0, 1.0);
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
        self.nav_armed = false;
        self.nav_last_cursor = None;
        self.node_menu_open = false;
        self.menu_grace_until = None;
        for i in 0..NAV_TABS.len() {
            self.nav_hover_amt[i].to(0.0, 400.0, 1.0);
            self.nav_bounce[i].to(0.0, 340.0, 0.34);
        }
        // 收起玻璃体压低刚度缓动闭合：先把舞台留给 Tab 栏做像素方块向中线飞回，再由玻璃合拢收尾
        self.sw.to(PANEL_W, 140.0, 1.0);
        self.sh.to(self.compact_h.max(COMPACT_H), 95.0, 1.0);
        self.compact_a.to(1.0, 240.0, 1.0);
        self.content_a.to(0.0, 1500.0, 1.0);
        self.glass_k.to(0.0, 760.0, 0.9);
        self.poke.to(0.0, 520.0, 0.95);
    }

    pub fn set_page(&mut self, page: Page) {
        if self.page != page {
            self.node_menu_open = false;
            self.page = page;
            // Q 弹切页：欠阻尼弹簧让页面淡入 + 上浮回弹一次
            self.page_t.x = 0.0;
            self.page_t.v = 0.0;
            self.page_t.to(1.0, 580.0, 0.48);
            // 固定等宽槽：切页不再改变槽宽，仅选中黄铜胶囊在槽位间滑动
            for i in 0..NAV_TABS.len() {
                self.nav_w[i].to(NAV_SLOT_W, 700.0, 0.62);
            }
            // 页面高度自适应：展开态直接平滑长高 / 收矮
            if self.expanded_target && self.perp_started {
                self.sh.to(self.panel_h_target(), 760.0, 0.82);
            }
        }
    }

    pub fn node_menu_visible(&self) -> bool {
        self.node_menu_open
    }

    pub fn close_node_menu(&mut self) {
        if self.node_menu_open {
            self.menu_grace_until = Some(Instant::now() + std::time::Duration::from_millis(900));
        }
        self.node_menu_open = false;
    }

    /// 打开/关闭节点选择浮层；打开时把当前节点滚动到可见区域。
    pub fn toggle_node_menu(&mut self, total: usize, selected: Option<usize>) {
        if total == 0 {
            return;
        }
        if self.node_menu_open {
            self.node_menu_open = false;
            return;
        }
        let max_scroll = total.saturating_sub(CLASH_MENU_ROWS);
        self.node_menu_scroll = selected.unwrap_or(0).min(max_scroll);
        self.capture_settings_open = false;
        self.leave_since = None;
        self.menu_grace_until = None;
        self.node_menu_open = true;
    }

    /// 滚轮滚动节点列表（delta > 0 向下）。
    pub fn scroll_node_menu(&mut self, delta: i32, total: usize) {
        let max_scroll = total.saturating_sub(CLASH_MENU_ROWS) as i32;
        let cur = self.node_menu_scroll as i32 + delta;
        self.node_menu_scroll = cur.clamp(0, max_scroll.max(0)) as usize;
    }

    pub fn set_capture_tab(&mut self, tab: u8) {
        self.capture_tab = tab.min(CAPTURE_TABS.len() as u8 - 1);
        self.capture_scroll = 0;
    }

    pub fn capture_settings_max_page(&self) -> usize {
        capture_max_page_for(self.capture_tab)
    }

    pub fn capture_scroll_to(&mut self, page: usize) {
        self.capture_scroll = page.min(self.capture_settings_max_page());
    }

    /// 捕获设置内容区滚轮翻页（delta > 0 向下）。
    pub fn scroll_capture_settings(&mut self, delta: i32) {
        let cur = self.capture_scroll as i32 + delta;
        self.capture_scroll = cur.clamp(0, self.capture_settings_max_page() as i32) as usize;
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
        self.dismiss_msg_preview();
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
            self.snap_nav_layout();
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
        self.dismiss_msg_preview();
        self.drag_hover = false;
        self.drag_count = 0;
        // 收起态：拖入后保持小箱子打开，展示最近暂存条目供继续拖拽
        self.stash_box_show = true;
        self.stash_box_active = true;
        self.stash_tease_until = Some(Instant::now() + std::time::Duration::from_millis(8000));
        self.tick_drag_box();
    }

    // ─────────────── 微信新消息预览 ───────────────

    pub fn msg_preview_active(&self) -> bool {
        self.msg.is_some()
    }

    pub fn begin_body_drag(&mut self) {
        self.body_free = true;
        self.body_gap = 0.0;
        self.drag_hold = true;
        self.hover_lock = false;
        self.hover_since = None;
        self.leave_since = None;
        self.msg_hover = false;
        self.poke.to(0.0, 430.0, 0.95);
    }

    pub fn lock_hover_until_leave(&mut self) {
        self.hover_lock = true;
        self.hover_since = None;
        self.poke.to(0.0, 430.0, 0.95);
    }

    /// 新微信消息到达：收起态切到消息预览；展开态先暂存，等收起后再按 8 秒规则提示。
    pub fn on_wechat_message(&mut self, msg: WeChatMessage, now: Instant) {
        if self.expanded_target || self.pinned {
            self.msg_queued = Some((msg, now));
            return;
        }
        self.start_msg_preview(msg, now);
    }

    fn start_msg_preview(&mut self, msg: WeChatMessage, now: Instant) {
        // 放歌 / 视频媒体胶囊或下载进度正占着收起态时，消息预览叠在上方，岛体向上延长一倍；
        // 只有原本是空闲时钟态时才直接替换成单行消息卡片。
        let stacked = self.msg_stacked
            || self.downloads_active
            || self.compact_view == CompactView::Music;
        self.msg = Some(msg);
        self.msg_stacked = stacked;
        self.msg_hover = false;
        self.msg_until = Some(now + Duration::from_secs(8));
        self.msg_queued = None;
        self.hover_since = None;
        self.leave_since = None;
        if !stacked {
            self.view_t.x = 0.0;
            self.view_t.v = 0.0;
            self.view_t.to(1.0, 680.0, 0.95);
        }
    }

    pub fn dismiss_msg_preview(&mut self) {
        if self.msg.take().is_some() {
            let stacked = self.msg_stacked;
            self.msg_stacked = false;
            self.msg_hover = false;
            self.msg_until = None;
            if !stacked {
                // 单行消息从空闲视图弹出时保留淡入过渡；叠层消息收起时不闪动底部内容
                self.view_t.x = 0.0;
                self.view_t.v = 0.0;
                self.view_t.to(1.0, 680.0, 0.95);
            }
        }
    }

    pub fn clear_wechat_unread(&mut self) {
        self.unread_wechat = 0;
    }

    /// 收起态底部基础行：消息堆叠或存在残余高度时保持贴边固定，不随岛体长高拉伸。
    fn compact_base_row(&self, body: &Rect, stacked: bool) -> Rect {
        if self.is_side_edge() {
            if stacked {
                let h = self.side_base_height().min(body.h.max(1.0));
                // 侧边纵向叠层：基础音乐/下载卡片贴着下方，消息预览向上叠在身体上半部
                return Rect::new(body.x, body.y + body.h - h, body.w, h);
            }
            return *body;
        }
        if !stacked && self.breath_calm && !self.expanded_target {
            return *body;
        }
        let h = COMPACT_H.min(body.h.max(1.0));
        if self.edge == Edge::Top {
            // 顶边吸附：基础行贴着屏幕上沿
            Rect::new(body.x, body.y, body.w, h)
        } else { if stacked || body.h > COMPACT_H + 0.2 {
            // 底边：基础行贴着屏幕下沿（底边吸附时岛体向上长高）
            Rect::new(body.x, body.y + body.h - h, body.w, h)
        } else {
            *body
        } }
    }

    /// 叠层模式下消息预览占用的区域（顶部预览行及其悬停展开的详情区，不含底部基础行）。
    fn stacked_msg_zone(&self, body: &Rect) -> Rect {
        if self.is_side_edge() {
            let base_h = self.side_base_height().min(body.h);
            return Rect::new(body.x, body.y, body.w, (body.h - base_h).max(0.0));
        }
        if self.edge == Edge::Top {
            Rect::new(
                body.x,
                body.y + COMPACT_H.min(body.h),
                body.w,
                (body.h - COMPACT_H).max(0.0),
            )
        } else {
            Rect::new(body.x, body.y, body.w, (body.h - COMPACT_H).max(0.0))
        }
    }

    fn msg_zone(&self) -> Rect {
        let base = self.body_rect();
        if self.msg_stacked {
            self.stacked_msg_zone(&base)
        } else {
            base
        }
        .inflate(2.0)
    }

    /// 按下收起态本体时判断这次点击是否落在消息预览上（叠层时只有上方预览区算，底部音乐/下载区仍可交互）。
    pub fn msg_clickable(&self, x: f32, y: f32, downloads: &[DownloadItem]) -> bool {
        if self.msg.is_none() || self.expanded_target {
            return false;
        }
        let base = self.body_rect();
        let has_dl = downloads.iter().any(|d| d.active);
        let stacked = self.msg_stacked || has_dl || self.compact_view == CompactView::Music;
        if stacked {
            self.stacked_msg_zone(&base).inflate(2.0).contains(x, y)
        } else {
            base.inflate(2.0).contains(x, y)
        }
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
        controls: &ControlsState,
    ) {
        let dt = dt.clamp(0.0, 0.05);
        self.cursor = cursor_local;
        self.stash_count = stash_count;
        let has_items = stash_count > 0;
        if has_items != self.stash_has_items {
            self.stash_has_items = has_items;
            // 暂存页在空/有内容之间切换高度（旧版 205 ↔ 460），展开态平滑过渡
            if self.expanded_target && self.perp_started {
                self.sh.to(self.panel_h_target(), 760.0, 0.82);
            }
        }
        let active_downloads = downloads.iter().any(|d| d.active);
        self.downloads_active = active_downloads;
        // 当前是否有内容占着收起态底部：下载进行中，或停留在音乐/视频媒体视图
        self.msg_stacked = self.msg.is_some()
            && (active_downloads || self.compact_view == CompactView::Music);

        // 收起态微信新消息预览：展开中先压入队列，收起后 30 秒内再提示
        if self.drag_hover && self.msg.is_some() {
            self.dismiss_msg_preview();
        }
        if !self.expanded_target && self.msg.is_none() && self.msg_queued.is_some() {
            let show = self
                .msg_queued
                .as_ref()
                .map(|(_, t)| now.duration_since(*t).as_secs_f32() <= 30.0)
                .unwrap_or(false);
            if !show {
                self.msg_queued = None;
            } else { if !self.drag_hover
                && !self.stash_box_show
                && !self.stash_box_active
                && self.box_open.x < 0.05 {
                if let Some((msg, _)) = self.msg_queued.take() {
                    self.start_msg_preview(msg, now);
                }
            } }
        }

        // 消息预览悬停：暂停自动收回倒计时并展开正文；移开后最多再停留 3 秒
        let msg_visible = self.msg.is_some()
            && !self.expanded_target
            && !self.drag_hover
            && !self.stash_box_show
            && !self.stash_box_active
            && self.box_open.x < 0.05
            && self.box_open.target < 0.05;
        if msg_visible {
            let hovering = cursor_local
                .map(|(x, y)| self.msg_zone().contains(x, y))
                .unwrap_or(false);
            if hovering {
                self.msg_hover = true;
                self.msg_until = None;
            } else { if self.msg_hover {
                self.msg_hover = false;
                self.msg_until = Some(now + Duration::from_millis(3000));
            } }
            if let Some(until) = self.msg_until {
                if now >= until {
                    self.dismiss_msg_preview();
                }
            }
        } else { if self.msg_hover {
            self.msg_hover = false;
        } }

        // 歌词换行动画状态 & 音乐视图宽度（宽度跟随当前歌词整句自适应）
        self.update_lyric_state(now_unix, media, lyrics);
        self.update_home_lyric_scroll(now_unix, media, lyrics);
        self.compact_w = self.compact_music_width(media, downloads);
        // 主页播放卡片悬停弹簧（封面放大上浮、进度条加粗）
        let media_zone = self.home_media_rect_actual().inflate(4.0);
        let over_media = self.expanded_target
            && self.page == Page::Home
            && cursor_local
                .map(|(x, y)| media_zone.contains(x, y))
                .unwrap_or(false);
        self.media_hover.to(if over_media { 1.0 } else { 0.0 }, 260.0, 0.6);

        // 悬停切页的「上膛」保护：面板刚展开、鼠标还没动时，即使光标恰好停在底部导航上也不切页；
        // 真正滑动（累计位移 > 2.2px）一次后才启用悬停切页。
        if !self.expanded_target {
            self.nav_armed = false;
            self.nav_last_cursor = None;
        } else { if !self.nav_armed {
            if self.content_a.x > 0.9 && !self.nav_px_animating() {
                if let (Some(c), Some(prev)) = (cursor_local, self.nav_last_cursor) {
                    if (c.0 - prev.0).abs() + (c.1 - prev.1).abs() > 2.2 {
                        self.nav_armed = true;
                    }
                }
                self.nav_last_cursor = cursor_local;
            } else {
                self.nav_last_cursor = cursor_local;
            }
        } else {
            self.nav_last_cursor = cursor_local;
        } }

        // 底部导航：鼠标滑到哪个图标上就立刻排队切页（0ms 定时器），图标本身灵动弹跳
        // 展开页内容整体按 content_offset 平移到当前吸附边，导航命中矩形同步平移
        let (nav_dx, nav_dy) = if self.expanded_target {
            self.content_offset()
        } else {
            (0.0, 0.0)
        };
        let nav_rects = self.nav_settled_rects().map(|r| r.shift(nav_dx, nav_dy));
        let hovered_tab = if self.expanded_target && self.nav_armed && !self.drag_hover {
            cursor_local.and_then(|(x, y)| {
                (0..NAV_TABS.len()).find(|&i| nav_rects[i].inflate(2.0).contains(x, y))
            })
        } else {
            None
        };
        if hovered_tab != self.nav_hover_idx {
            for i in 0..NAV_TABS.len() {
                self.nav_hover_amt[i].to(
                    if hovered_tab == Some(i) { 1.0 } else { 0.0 },
                    400.0,
                    1.0,
                );
            }
            if let Some(i) = hovered_tab {
                // 弹跳：从 1 弹回 0 的欠阻尼弹簧，先向上跳起再落地回弹（只作用在图标上）
                self.nav_bounce[i].x = 1.0;
                self.nav_bounce[i].v = 0.0;
                self.nav_bounce[i].to(0.0, 340.0, 0.34);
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
                let b = self.body_rect();
                let box_zone = Rect::new(
                    b.x - 16.0,
                    b.y.min(b.y + b.h - COMPACT_H) - 76.0,
                    b.w + 32.0,
                    COMPACT_H + 80.0 + 24.0,
                )
                .inflate(8.0);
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
        } else { if self.pinned {
            if !self.expanded_target && !self.drag_hold {
                self.begin_expand(now);
            }
            self.leave_since = None;
        } else { if self.expanded_target {
            let zone = self.expanded_stamp_target_rect().inflate(10.0);
            let grace = self
                .menu_grace_until
                .map(|t| now < t)
                .unwrap_or(false);
            let inside = cursor_local
                .map(|(x, y)| zone.contains(x, y) || grace)
                .unwrap_or(false);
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
            // 收起态音乐胶囊：悬停在播放/暂停键上时不触发展开（与旧版一致），保证能直接点按
            let box_vis = self.box_open.x > 0.04;
            let stash_box_mode = !self.drag_hover
                && (self.stash_box_show || self.stash_box_active)
                && box_vis;
            let drag_box_mode =
                self.drag_hover || (box_vis && !self.stash_box_show && !self.stash_box_active);
            let compact_music_mode = !drag_box_mode
                && !stash_box_mode
                && !active_downloads
                && self.compact_view == CompactView::Music;
            let base_row_now = self.compact_base_row(&self.body_rect(), self.msg_stacked);
            let on_play_btn = compact_music_mode
                && cursor_local
                    .map(|(x, y)| self.compact_play_zone_for(base_row_now).contains(x, y))
                    .unwrap_or(false);
            if on_play_btn {
                self.hover_since = None;
                self.leave_since = None;
                self.poke.to(0.0, 430.0, 0.95);
            } else {
                // 暂存小箱子 / 消息预览打开期间不触发悬停展开，避免打断查看与拖出操作；
                // 叠层消息只有悬停在消息预览区时才拦截，底部音乐/下载内容仍可正常展开。
                let box_blocking = self.stash_box_show
                    || self.stash_box_active
                    || self.box_open.x > 0.02
                    || (self.msg.is_some() && (!self.msg_stacked || self.msg_hover));
                let zone = if box_blocking {
                    Rect::new(-1.0e6, -1.0e6, 1.0, 1.0)
                } else {
                    self.body_rect().inflate(8.0)
                };
                let raw_inside = cursor_local.map(|(x, y)| zone.contains(x, y)).unwrap_or(false);
                if self.hover_lock && !raw_inside {
                    self.hover_lock = false;
                }
                let inside = raw_inside && !self.drag_hold && !self.hover_lock;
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
        } } }

        // 拖拽小箱子形态
        self.tick_drag_box();
        let base_mode_now = self.base_compact_mode(downloads);
        if !self.expanded_target {
            if self.box_open.x > 0.01 || self.drag_hover {
                let op = self.box_open.x.clamp(0.0, 1.0);
                let (tw, th) = if self.is_side_edge() {
                    let w = SIDE_STASH_W + (SIDE_DRAG_W - SIDE_STASH_W) * op;
                    let h = SIDE_STASH_H + (SIDE_DRAG_H - SIDE_STASH_H) * op;
                    (w, h)
                } else {
                    (
                        self.compact_w.max(COMPACT_W) + 46.0 * op,
                        COMPACT_H + 80.0 * op,
                    )
                };
                self.sw.to(tw, 760.0, 0.80);
                self.sh.to(th, 540.0, 0.72);
            } else { if !self.perp_started && self.nav_px_animating() {
                // 像素方块仍在向中线收拢途中：保持低刚度玻璃收缩节奏，不被紧凑态高刚度弹簧抢拍
                let (target_w, target_h) =
                    self.compact_target_size(base_mode_now, active_downloads, media, downloads);
                self.compact_w = target_w;
                self.compact_h = target_h;
                self.sw.to(if self.is_side_edge() { target_w } else { PANEL_W }, 140.0, 1.0);
                self.sh.to(target_h, 95.0, 1.0);
                self.compact_a.to(0.0, 240.0, 1.0);
            } else { if !self.perp_started {
                // 收起胶囊：根据吸附边方向（横向 / 侧边纵向）、内容占用、多账号行与悬停正文，
                // 统一计算目标宽高；高度增长用轻微欠阻尼 Q 弹。
                let (target_w, target_h) =
                    self.compact_target_size(base_mode_now, active_downloads, media, downloads);
                self.compact_w = target_w;
                self.compact_h = target_h;
                self.compact_a.to(1.0, 260.0, 1.0);
                if (self.sw.target - target_w).abs() > 0.1
                    || (self.sh.target - target_h).abs() > 0.1 {
                    let growing = target_h > self.sh.target + 0.1;
                    self.sw.to(target_w, 560.0, 0.90);
                    if self.msg.is_some() && self.msg_hover {
                        self.sh.to(target_h, 620.0, 0.80);
                    } else { if growing {
                        self.sh.to(target_h, 500.0, 0.76);
                    } else {
                        self.sh.to(target_h, 820.0, 0.92);
                    } }
                }
            } } }
        }

        // 收起态各内容形态都保留左侧/上方车票存根（空闲时钟、放歌、下载、新消息）。
        // 拖拽小箱子时暂时让位。展开态沿用邮票布局，始终保留存根。
        let box_visible = self.box_open.x > 0.04
            || self.box_open.target > 0.04
            || self.drag_hover
            || self.stash_box_show
            || self.stash_box_active;
        let want_stub = self.expanded_target || !box_visible;
        self.show_split_clock = want_stub;
        self.split_clock.to(if want_stub { 1.0 } else { 0.0 }, 520.0, 0.72);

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
                self.sh.to(self.panel_h_target(), 760.0, 0.82);
                self.content_a.to(1.0, 620.0, 0.95);
            }
        }
        // Tab 栏像素游戏风：20fps 抽帧关键帧状态机。方向翻转时重排波浪延迟：
        // 展开由中线向两侧依次弹出，收起由两端先撤、中心最后收拢。
        let px_dir = self.expanded_target && self.perp_started;
        if px_dir != self.nav_px_last_dir {
            self.nav_px_program_delays(px_dir);
        }

        // 选中胶囊每帧追向当前激活项的实际矩形（宽度弹簧变化时跟着走，旧版 NavBar 同款）
        let active_rect = self.nav_paint_rects()[page_index(self.page)];
        self.nav_pill_x.to(active_rect.x, 1000.0, 0.70);
        self.nav_pill_w.to(active_rect.w, 1000.0, 0.70);

        // 控制页：音量 / 亮度填充值与 WLAN / 蓝牙开关弹簧
        self.ctrl_vol.to(controls.volume.clamp(0.0, 1.0), 520.0, 1.0);
        self.ctrl_bri.to(controls.brightness.unwrap_or(0.0).clamp(0.0, 1.0), 520.0, 1.0);
        self.ctrl_wifi.to(if controls.wifi_on { 1.0 } else { 0.0 }, 380.0, 0.85);
        self.ctrl_bt.to(if controls.bt_on { 1.0 } else { 0.0 }, 380.0, 0.85);
        self.ctrl_proxy.to(if controls.sysproxy_on { 1.0 } else { 0.0 }, 380.0, 0.85);
        self.ctrl_startup.to(if self.autostart { 1.0 } else { 0.0 }, 380.0, 0.85);
        if self.capture_settings_open
            && (!self.expanded_target || self.page != Page::Controls) {
            self.capture_settings_open = false;
            self.capture_scroll = 0;
        }
        let mode_idx = match controls.clash_mode.as_str() {
            "global" => 1.0,
            "direct" => 2.0,
            _ => 0.0,
        };
        self.ctrl_mode.to(mode_idx, 520.0, 0.72);
        if self.node_menu_open
            && (!self.expanded_target || self.page != Page::Controls || !controls.clash_api) {
            self.node_menu_open = false;
        }

        // 收起态待机呼吸：只在 Create 主题稳定停靠在边上（无展开、拖拽、暂存箱、悬停按压、尺寸过渡）时上包络
        let breath_calm = true
            && !self.expanded_target
            && !self.body_free
            && !self.drag_hover
            && !self.stash_box_show
            && !self.stash_box_active
            && self.box_open.x < 0.02
            && self.box_open.target < 0.02
            && self.body_gap.abs() < 0.05
            && self.compact_a.x > 0.98
            && !self.poke.active()
            && !self.sw.active()
            && !self.sh.active();
        self.breath_calm = breath_calm;
        // 低刚度软弹簧：呼吸包络在约 0.8~1.2s 内轻柔淡入/淡出，进出平静态不突兀
        self.breath_env.to(if breath_calm { 1.0 } else { 0.0 }, 36.0, 1.0);

        // 步进所有弹簧
        self.box_open.step(dt);
        self.sw.step(dt);
        self.sh.step(dt);
        self.glass_k.step(dt);
        self.compact_a.step(dt);
        self.content_a.step(dt);
        self.step_nav_px(dt);
        self.poke.step(dt);
        self.page_t.step(dt);
        self.nav_pill_x.step(dt);
        self.nav_pill_w.step(dt);
        for i in 0..NAV_TABS.len() {
            self.nav_w[i].step(dt);
            self.nav_bounce[i].step(dt);
            self.nav_hover_amt[i].step(dt);
        }
        self.view_t.step(dt);
        self.media_hover.step(dt);
        self.ctrl_vol.step(dt);
        self.ctrl_bri.step(dt);
        self.ctrl_wifi.step(dt);
        self.ctrl_bt.step(dt);
        self.ctrl_proxy.step(dt);
        self.ctrl_startup.step(dt);
        self.ctrl_mode.step(dt);
        self.home_lyr_scroll.step(dt);
        self.split_clock.step(dt);
        self.breath_env.step(dt);

        // 0ms 定时器到期：执行悬停排入的切页（当帧生效，无需点击）
        self.flush_nav_zero_delay(now);

        // 小箱子完全收起后复位状态
        if !self.stash_box_show && self.stash_box_active && !self.drag_hover && self.box_open.x <= 0.03 {
            self.stash_box_active = false;
        }
        let _ = active_downloads;
    }

    /// 像素风目标方向：玻璃沿展开轴长开后，Tab 栏开始从中心冒像素块
    fn nav_px_open_target(&self) -> bool {
        self.expanded_target && self.perp_started
    }

    fn nav_px_item_base_cx(&self, idx: usize) -> f32 {
        if idx < NAV_TABS.len() {
            self.nav_paint_rects()[idx].cx()
        } else {
            nav_shortcut_rects()[idx - NAV_TABS.len()].cx()
        }
    }

    fn nav_px_program_delays(&mut self, opening: bool) {
        let base_cx = PANEL_X + PANEL_W * 0.5;
        let bar_half = (PANEL_W - 2.0 * (PAD - 4.0)) * 0.5;
        for i in 0..NAV_PX_ITEMS {
            let cx = self.nav_px_item_base_cx(i);
            let dist = ((cx - base_cx).abs() / bar_half).clamp(0.0, 1.0);
            let quart = (dist * 4.0).floor().clamp(0.0, 3.0) as u8;
            // 展开：中心 quart=0 立即动，越靠外延迟 1~3 步；
            // 收起：外侧 quart=3 延迟 0 步先撤，中心 quart=0 延迟 3 步最后收。
            self.nav_px_delay[i] = if opening { quart } else { 3 - quart };
        }
        // 底栏铺砖：展开立即从中心铺砖，收起等外侧按钮先收一步后再从两端抽砖
        self.nav_px_bg_delay = if opening { 0 } else { 2 };
        self.nav_px_last_dir = opening;
    }

    fn step_nav_px(&mut self, dt: f32) {
        if !self.nav_px_animating() {
            self.nav_px_acc = 0.0;
            return;
        }
        // 单帧最多累计 100ms，宁可放慢一拍也不跳过任何手绘关键帧
        self.nav_px_acc = (self.nav_px_acc + dt.min(0.05)).min(0.10);
        let target = if self.nav_px_open_target() { NAV_PX_MAX } else { 0 };
        while self.nav_px_acc >= NAV_PX_STEP_SECS - 1e-6 {
            self.nav_px_acc -= NAV_PX_STEP_SECS;
            for i in 0..NAV_PX_ITEMS {
                if self.nav_px_pop[i] > 0 {
                    self.nav_px_pop[i] -= 1;
                }
                let prev = self.nav_px_pos[i];
                if self.nav_px_delay[i] > 0 {
                    self.nav_px_delay[i] -= 1;
                } else { if self.nav_px_pos[i] < target {
                    self.nav_px_pos[i] = (self.nav_px_pos[i] + 1).min(target);
                } else { if self.nav_px_pos[i] > target {
                    // 收起按 6→4→2→0 跳跃式关键帧（按钮缩成图标方块飞回中线后消失），干脆利落
                    self.nav_px_pos[i] = self.nav_px_pos[i].saturating_sub(2).max(target);
                } } }
                let now = self.nav_px_pos[i];
                // 弹出（第 2 帧）与落位（第 6 帧）各放一小撮像素尘埃
                if now > prev && (now == 2 || now == NAV_PX_MAX) {
                    self.nav_px_pop[i] = 3;
                }
            }
            if self.nav_px_bg_delay > 0 {
                self.nav_px_bg_delay -= 1;
            } else { if target > 0 {
                // 展开：每步从中心两侧各铺 2 块砖（左右各 +78px），4 步铺满全宽
                self.nav_px_bg = (self.nav_px_bg + 2).min(NAV_PX_BG_PAIRS);
            } else { if self.nav_px_bg > 0 {
                // 收起：每步从两端各抽 2 块砖（左右各 -78px），6 步内与中心按钮同步缩成一点
                self.nav_px_bg = self.nav_px_bg.saturating_sub(2);
            } } }
        }
    }

    fn nav_px_animating(&self) -> bool {
        let target = if self.nav_px_open_target() { NAV_PX_MAX } else { 0 };
        let bg_target = if target > 0 { NAV_PX_BG_PAIRS } else { 0 };
        self.nav_px_pos.iter().any(|&p| p != target)
            || self.nav_px_delay.iter().any(|&d| d > 0)
            || self.nav_px_pop.iter().any(|&p| p > 0)
            || self.nav_px_bg != bg_target
            || self.nav_px_bg_delay > 0
    }

    fn nav_px_visible(&self) -> bool {
        self.nav_px_bg > 0
            || self.nav_px_pos.iter().any(|&p| p > 0)
            || self.nav_px_pop.iter().any(|&p| p > 0)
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
            || self.nav_pill_x.active()
            || self.nav_pill_w.active()
            || self.nav_w.iter().any(|s| s.active())
            || self.nav_bounce.iter().any(|s| s.active())
            || self.nav_hover_amt.iter().any(|s| s.active())
            || self.view_t.active()
            || self.media_hover.active()
            || self.ctrl_vol.active()
            || self.ctrl_bri.active()
            || self.ctrl_wifi.active()
            || self.ctrl_bt.active()
            || self.ctrl_proxy.active()
            || self.ctrl_startup.active()
            || self.ctrl_mode.active()
            || self.home_lyr_scroll.active()
            || self.nav_px_animating()
            || self.split_clock.active()
            || self.breath_env.active()
            || self.expanded_target && !self.perp_started
    }

    /// 滚轮切换收起态视图：clock <-> music（带淡入位移过渡）
    pub fn switch_compact_view(&mut self, forward: bool) {
        if self.expanded_target {
            return;
        }
        let next = match (self.compact_view, forward) {
            (CompactView::Clock, true) => CompactView::Music,
            (CompactView::Music, false) => CompactView::Clock,
            (CompactView::Clock, false) => CompactView::Music,
            (CompactView::Music, true) => CompactView::Clock,
        };
        self.set_compact_view(next);
    }

    /// 直接切换到指定收起态视图（媒体自动展示 / 暂停后回到原视图使用）
    pub fn set_compact_view(&mut self, view: CompactView) {
        if self.compact_view == view {
            return;
        }
        self.compact_view = view;
        self.view_t.x = 0.0;
        self.view_t.v = 0.0;
        self.view_t.to(1.0, 680.0, 0.95);
    }

    /// 是否处于需要连续刷新（封面律动条 / 歌词切换动画 / 进度条 / 封面悬停）的音乐界面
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
            return playing || transition;
        }
        if home_music {
            return playing || transition || self.media_hover.active() || self.home_lyr_scroll.active();
        }
        false
    }

    /// 忽略消息预览/拖拽箱子后，收起态底部实际显示的基础内容。
    fn base_compact_mode(&self, downloads: &[DownloadItem]) -> CompactMode {
        if downloads.iter().any(|d| d.active) {
            CompactMode::Download
        } else { if self.compact_view == CompactView::Music {
            CompactMode::Music
        } else {
            CompactMode::Clock
        } }
    }

    fn compact_music_layout(&self, text: &str) -> (f32, f32) {
        let slot = self.compact_weather_slot();
        if !self.is_side_edge() {
            music_lyric_layout_bounds(
                text,
                slot,
                MUSIC_MIN_W_CREATE + slot,
                MUSIC_MAX_W_CREATE + slot,
            )
        } else {
            music_lyric_layout_with_extra(text, slot)
        }
    }

    fn music_base_width(&self, media: &MediaSnapshot) -> f32 {
        if self.compact_view != CompactView::Music {
            return COMPACT_W;
        }
        let slot = self.compact_weather_slot();
        let has_media = media.has_session && !media.title.is_empty();
        if !has_media {
            return COMPACT_W + slot;
        }
        let text = if self.lyr_cur.is_empty() {
            "未在播放"
        } else {
            self.lyr_cur.as_str()
        };
        self.compact_music_layout(text).0
    }

    fn compact_music_width(&self, media: &MediaSnapshot, downloads: &[DownloadItem]) -> f32 {
        let base = self.base_compact_mode(downloads);
        let slot = self.compact_weather_slot();
        let base_w = if base == CompactMode::Music {
            self.music_base_width(media)
        } else { if base == CompactMode::Download && slot > 0.0 {
            // 下载胶囊右侧同样追加一个天气文字栏位
            COMPACT_W + slot
        } else { if !self.is_side_edge() {
            // 空闲车票：天气/日期所需宽度有限，主岛收短，避免整颗灵动岛被拉得过长；
            // 炎热/大雾时随特效让位距离补回，保证文字与烧角/灯笼不挤在一起。
            COMPACT_W_CREATE + self.weather_fx_avoid()
        } else {
            COMPACT_W
        } } };
        if self.msg.is_some() {
            let msg_w = MSG_COMPACT_W + slot;
            if base == CompactMode::Clock {
                // 只有时钟时空闲：消息作为单行卡片直接替换显示，右侧保留天气文字栏
                msg_w
            } else {
                // 底部已有音乐/视频胶囊或下载进度：宽度同时容纳底部内容与上方消息预览
                base_w.max(msg_w)
            }
        } else {
            base_w
        }
    }

    /// 多微信号同时在线且当前消息带有账号名时，在消息上方多显示一行账号栏。
    fn account_bar_active(&self) -> bool {
        self.multi_wechat
            && self
                .msg
                .as_ref()
                .map(|m| !m.account_name.trim().is_empty())
                .unwrap_or(false)
    }

    /// 当前消息对应的微信账号（account_id, account_name），用于点击时定向唤起主面板。
    pub fn msg_target(&self) -> Option<(String, String)> {
        self.msg
            .as_ref()
            .map(|m| (m.account_id.clone(), m.account_name.clone()))
    }

    fn is_side_edge(&self) -> bool {
        matches!(self.edge, Edge::Left | Edge::Right)
    }

    /// 侧边纵向排版时，底部基础卡片（音乐/下载）的高度。
    fn side_base_height(&self) -> f32 {
        if self.downloads_active {
            SIDE_H_DOWNLOAD
        } else { if self.compact_view == CompactView::Music {
            SIDE_H_MUSIC
        } else {
            SIDE_H_CLOCK
        } }
    }

    fn side_base_size(&self, base: CompactMode) -> (f32, f32) {
        match base {
            CompactMode::Download => (SIDE_W_DOWNLOAD, SIDE_H_DOWNLOAD),
            CompactMode::Music => (SIDE_W_MUSIC, SIDE_H_MUSIC),
            _ => (SIDE_W_CLOCK, SIDE_H_CLOCK),
        }
    }

    /// 收起态目标尺寸（横向 / 侧边纵向、消息叠层、多账号行与正文展开统一由它计算）。
    fn compact_target_size(
        &self,
        base: CompactMode,
        active_downloads: bool,
        _media: &MediaSnapshot,
        downloads: &[DownloadItem],
    ) -> (f32, f32) {
        let msg_active = self.msg.is_some();
        let account_h = if self.account_bar_active() {
            ACCOUNT_ROW_H
        } else {
            0.0
        };
        let detail_h = if msg_active && self.msg_hover {
            if self.is_side_edge() {
                SIDE_STACK_DETAIL_H
            } else {
                MSG_DETAIL_H
            }
        } else {
            0.0
        };
        if self.is_side_edge() {
            let msg_detail = if msg_active && self.msg_hover {
                SIDE_MSG_DETAIL_H
            } else {
                0.0
            };
            let acct_v = if self.account_bar_active() {
                SIDE_ACCOUNT_H
            } else {
                0.0
            };
            let stacked = msg_active && matches!(base, CompactMode::Music | CompactMode::Download);
            if stacked {
                let (bw, bh) = self.side_base_size(base);
                return (
                    bw.max(SIDE_W_MSG),
                    bh + SIDE_STACK_MSG_H + acct_v + (msg_detail.min(SIDE_STACK_DETAIL_H)),
                );
            }
            if msg_active {
                return (SIDE_W_MSG, SIDE_H_MSG + acct_v + msg_detail);
            }
            return self.side_base_size(base);
        }
        // 横向排版
        let width = self.compact_w;
        let _ = downloads;
        let height = if !msg_active {
            COMPACT_H
        } else { if base == CompactMode::Clock {
            COMPACT_H + account_h + detail_h
        } else {
            COMPACT_H * 2.0 + account_h + detail_h
        } };
        let _ = active_downloads;
        (width, height)
    }

    /// 收起态播放 / 暂停键的可点按区：横向在右侧（天气文字栏左侧），侧边纵向在封面下方居中。
    fn compact_play_zone_for(&self, base_row: Rect) -> Rect {
        if self.is_side_edge() {
            Rect::new(
                base_row.cx() - 24.0,
                base_row.y + 44.0,
                48.0,
                44.0,
            )
        } else {
            let content_w = (base_row.w - self.compact_weather_slot()).max(1.0);
            Rect::new(base_row.x + content_w - 42.0, base_row.y, 40.0, base_row.h)
        }
    }

    /// 车票存根式时间块：像存根一样直接连在收起态灵动岛左侧（侧边吸附时连在上方），
    /// 共用同一条外轮廓，拼接线上下用较小的内凹缺口分开表示是两块。
    pub fn split_clock_rect(&self, body: Rect) -> Option<Rect> {
        if !self.show_split_clock {
            return None;
        }
        let k_raw = self.split_clock.x;
        if k_raw <= 0.02 {
            return None;
        }
        let k_size = k_raw.clamp(0.0, 1.06);
        if self.is_side_edge() {
            let full_h = STUB_H_SIDE * k_size;
            let above_room = (body.y - 3.0).max(0.0);
            if above_room >= 6.0 {
                let h = full_h.min(above_room);
                if h < 3.0 {
                    return None;
                }
                Some(Rect::new(body.x, body.y - h, body.w, h))
            } else {
                let below_room = (WIN_H - 3.0 - (body.y + body.h)).max(0.0);
                let h = full_h.min(below_room);
                if h < 3.0 {
                    return None;
                }
                Some(Rect::new(body.x, body.y + body.h, body.w, h))
            }
        } else {
            let avail = (body.x - 3.0).max(0.0);
            let w = (STUB_W * k_size).min(avail);
            if w < 3.0 {
                return None;
            }
            Some(Rect::new(body.x - w, body.y, w, body.h))
        }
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
        } else { if !media.title.is_empty() {
            if media.artist.is_empty() {
                media.title.clone()
            } else {
                format!("{} · {}", media.title, media.artist)
            }
        } else {
            String::new()
        } };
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
        self.lyr_font = self.compact_music_layout(&text).1;
        self.lyr_cur = text;
    }

    /// 主页展开态滚动歌词：按播放位置求出当前行，再用弹簧平滑滚到目标行中心。
    fn update_home_lyric_scroll(&mut self, now: f64, media: &MediaSnapshot, lyrics: Option<&Lyrics>) {
        let song_key = if media.has_session && !media.title.is_empty() {
            media.track_key()
        } else {
            String::new()
        };
        if song_key != self.home_lyr_song_key {
            self.home_lyr_song_key = song_key;
            self.home_lyr_ready = false;
            self.home_lyr_scroll.x = 0.0;
            self.home_lyr_scroll.v = 0.0;
            self.home_lyr_scroll.target = 0.0;
            self.home_lyr_rows.clear();
        }
        let usable = lyrics.filter(|l| {
            media.has_session && !media.title.is_empty() && !l.lines.is_empty()
        });
        let Some(l) = usable else {
            self.home_lyr_ready = false;
            self.home_lyr_rows.clear();
            self.home_lyr_scroll.to(0.0, 230.0, 0.86);
            return;
        };
        // 歌词折行只在换歌/歌词首次到达时做一次，之后每帧只查当前行，避免 60fps 反复分配。
        if !self.home_lyr_ready || self.home_lyr_rows.is_empty() {
            self.home_lyr_rows = home_lyric_rows(l);
        }
        let (idx, _, _) = l.at(media.position_at(now));
        let target = home_lyric_scroll_target(&self.home_lyr_rows, idx);
        if !self.home_lyr_ready {
            self.home_lyr_scroll.x = target;
            self.home_lyr_scroll.v = 0.0;
            self.home_lyr_scroll.target = target;
            self.home_lyr_scroll.k = 230.0;
            self.home_lyr_scroll.zeta = 0.86;
            self.home_lyr_ready = true;
        } else { if (self.home_lyr_scroll.target - target).abs() > 0.01 {
            self.home_lyr_scroll.to(target, 230.0, 0.86);
        } }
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
        lums: &[f32; 24],
        scale: f32,
        media: &MediaSnapshot,
        lyrics: Option<&Lyrics>,
        cover: Option<&CoverData>,
        controls: &ControlsState,
    ) -> Scene {
        // 更新 hover 状态（基于上一帧命中区）
        self.hover_action = self
            .cursor
            .and_then(|(x, y)| self.hit_test(x, y));
        self.hits.clear();
        self.update_lyric_state(now, media, lyrics);
        self.update_home_lyric_scroll(now, media, lyrics);
        self.downloads_active = downloads.iter().any(|d| d.active);
        let base_mode = self.base_compact_mode(downloads);
        self.msg_stacked = self.msg.is_some() && base_mode != CompactMode::Clock;
        self.compact_w = self.compact_music_width(media, downloads);

        let mut shapes: Vec<ShapeInstance> = Vec::with_capacity(96);
        let mut images: Vec<ImageInstance> = Vec::with_capacity(8);
        let mut texts: Vec<TextSpec> = Vec::with_capacity(56);

        let compact_alpha = self.compact_a.x.clamp(0.0, 1.0);
        let compact_visible = compact_alpha > 0.01 && (!self.expanded_target || self.compact_a.x > 0.02);
        let box_vis = self.box_open.x > 0.04;
        let stash_box_mode =
            !self.drag_hover && (self.stash_box_show || self.stash_box_active) && box_vis;
        let drag_box_mode =
            self.drag_hover || (box_vis && !self.stash_box_show && !self.stash_box_active);
        let mode = if drag_box_mode {
            // 开箱动画本身用 op 做淡入，去掉 0.25 阈值避免开箱中途内容跳变
            CompactMode::DragOpen
        } else { if stash_box_mode {
            CompactMode::StashTease
        } else { if self.msg.is_some() && base_mode == CompactMode::Clock {
            // 空闲时钟态：消息作为单行预览替换显示
            CompactMode::Message
        } else {
            // 放歌/视频媒体、下载进行中：底部内容继续显示，消息预览由 paint_compact 叠到上方
            base_mode
        } } };
        if matches!(mode, CompactMode::DragOpen | CompactMode::StashTease) {
            if !self.expanded_target {
                let (tw, th) = if self.is_side_edge() {
                    (SIDE_STASH_W, SIDE_STASH_H)
                } else {
                    (self.compact_w.max(COMPACT_W), COMPACT_H)
                };
                self.compact_w = tw;
                self.compact_h = th;
            }
        } else {
            let (tw, th) =
                self.compact_target_size(base_mode, self.downloads_active, media, downloads);
            self.compact_w = tw;
            self.compact_h = th;
        }
        // 展开态始终保留邮票存根；收起态除拖拽小箱子 / 暂存箱外也都保留左侧时间存根
        self.show_split_clock = self.expanded_target
            || (compact_visible
                && !matches!(mode, CompactMode::DragOpen | CompactMode::StashTease));

        // ── 几何 ──
        let target_h = self.panel_h_target();
        let body = self.body_geom(target_h);
        let eh = body.h;
        let progress_base = self.compact_h.min(target_h - 1.0).max(1.0);
        let e = ((eh - progress_base) / (target_h - progress_base).max(1.0)).clamp(0.0, 1.0);
        // 连续曲率圆角：收起 18→22，展开 30→38；Create 主题保持更克制的平直圆角（10 / 15）。
        // 超椭圆在同样半径下比圆弧更偏方，适当放大圆角以维持熟悉的圆润度。
        let rad = {
            0.0
        };
        let solid = true;
        // 车票存根：时间块直接与灵动岛共用同一个圆角外轮廓，中间只切两个内凹缺口；
        // 收起态贴在胶囊左侧/上方，展开态贴在主面板左侧（侧边为上方）构成邮票布局。
        // 收起态呼吸时由同一布局统一推导「整票外框 union_r / 存根 split_rect / 主票 body_paint」，
        // 玻璃外框、拼接缝齿孔、存根文字、主票文字全部从这组矩形取位置，保证一起吸一起呼、严丝合缝。
        let (union_r, split_rect, body_paint) = self.compact_breath_layout(
            body,
            now,
            scale,
            solid && compact_visible && !self.expanded_target,
        );
        let gcx = union_r.cx();
        let gcy = union_r.cy();
        let ghw = union_r.w * 0.5;
        let ghh = union_r.h * 0.5;
        let mut seam_x = 0.0f32;
        let mut seam_y = 0.0f32;
        let mut notch_r = 0.0f32;
        let mut seam_axis = 0.0f32;
        if let Some(sr) = split_rect {
            let kk = self.split_clock.x.clamp(0.0, 1.0);
            if self.is_side_edge() {
                let seam_global_y = if sr.y < body_paint.y { body_paint.y } else { body_paint.y + body_paint.h };
                seam_y = seam_global_y - gcy;
                notch_r = STUB_NOTCH_SIDE * smoothstep(0.12, 0.75, kk);
                seam_axis = 1.0;
            } else {
                seam_x = body_paint.x - gcx;
                notch_r = STUB_NOTCH * smoothstep(0.12, 0.75, kk);
                seam_axis = 0.0;
            }
        }
        let weather_fx = if solid
            && compact_visible
            && !self.expanded_target
            && matches!(
                mode,
                CompactMode::Clock
                    | CompactMode::Music
                    | CompactMode::Download
                    | CompactMode::Message
            ) {
            self.weather_fx_kind()
        } else {
            WeatherFxKind::None
        };
        let fx_id = weather_fx.shader_id();
        self.weather_fx_anim = fx_id > 0.5;
        // Create 主题的存根外侧转角与主岛保持统一圆角：左侧（或侧边上方）也做成圆角，
        // 与主岛形成一张完整圆角票面；存根与主岛的区分交给拼接线齿孔和内细线。
        let radii = [rad, rad, rad, rad];
        let glass = GlassParams {
            win_w: WIN_W,
            cx: gcx,
            cy: gcy,
            half_w: ghw,
            half_h: ghh,
            radii,
            glass_k: if self.body_free { 0.0 } else { self.glass_k.x.clamp(0.0, 1.0) },
            lum,
            refraction: false,
            solid,
            seam_x,
            seam_y,
            notch_r,
            seam_axis,
            fx: fx_id,
            fx_k: if fx_id > 0.5 { 1.0 } else { 0.0 },
            time: now.rem_euclid(3600.0) as f32,
            breath: self.compact_breath(now),
            ticket_k: if solid && compact_visible && !self.expanded_target {
                1.0
            } else {
                0.0
            },
            ticket_deco: if solid
                && compact_visible
                && !self.expanded_target
                && !self.is_side_edge()
                && matches!(mode, CompactMode::Clock)
                && self.msg.is_none()
            {
                1.0
            } else {
                0.0
            },
            punch_offset: [
                body_paint.x + body_paint.w - 18.0 - union_r.x,
                body_paint.cy() - union_r.y,
            ],
            bar_offset_x: body_paint.x - union_r.x + 12.0,
        };
        let aux_glass = None;

        // ── 收起态内容 ──
        let mut compact_hits: Vec<(Rect, Action)> = Vec::new();
        if compact_visible {
            self.paint_compact(
                &mut shapes,
                &mut images,
                &mut texts,
                &mut compact_hits,
                &body_paint,
                mode,
                compact_alpha,
                now,
                downloads,
                stash,
                scale,
                media,
                lyrics,
                cover,
                lums,
                lum,
            );
        }

        // ── 展开态内容 ──
        let height_progress = ((eh - progress_base) / (target_h - progress_base).max(1.0)).clamp(0.0, 1.0);
        // 页面内容淡入沿用 content_a；Tab 栏由独立像素关键帧状态机驱动，不再被 content_a 抹掉
        let content_reveal = self.content_a.x.clamp(0.0, 1.0);
        let nav_reveal =
            smoothstep(COMPACT_H + 6.0, COMPACT_H + 28.0, eh) * content_reveal;
        let page_fit = smoothstep(0.93, 0.995, height_progress);
        if !self.expanded_target {
            self.hits = compact_hits;
        }

        if nav_reveal > 0.01 {
            let panel_h = target_h;
            let panel = Rect::new(PANEL_X, WIN_H - panel_h, PANEL_W, panel_h);
            let (ax, ay) = self.panel_origin_for_h(panel_h);
            let dx = ax - PANEL_X;
            let dy = ay - (WIN_H - panel_h);
            let mut hits = std::mem::take(&mut self.hits);
            {
                let mut p = Painter {
                    shapes: &mut shapes,
                    images: &mut images,
                    texts: &mut texts,
                    hits: &mut hits,
                    scale,
                    alpha: nav_reveal,
                    ox: dx,
                    oy: dy + (1.0 - nav_reveal) * 4.0,
                    hover: self.hover_action,
                    ink_lums: Some(lums),
                    ink_global_lum: lum,
                };
                self.paint_expanded(
                    &mut p,
                    panel,
                    page_fit,
                    now,
                    downloads,
                    stash,
                    scale,
                    media,
                    lyrics,
                    cover,
                    controls,
                );
            }
            if self.expanded_target {
                self.hits = hits;
            }
        }

        // 底部 Tab 栏：像素游戏风 20fps 抽帧展开/收起。所有元素不透明硬边、整数像素对齐，
        // 并实时夹在底栏砖块与玻璃主体之内，四边吸附均不越界。
        if self.nav_px_visible() && body.h >= 50.5 {
            let nav_top = body.y + body.h - (PAD - 2.0) - NAV_H;
            let dx = (body.cx() - (PANEL_X + PANEL_W * 0.5)).round();
            let dy = (nav_top - NAV_Y).round();
            let mut hits = std::mem::take(&mut self.hits);
            {
                let mut np = Painter {
                    shapes: &mut shapes,
                    images: &mut images,
                    texts: &mut texts,
                    hits: &mut hits,
                    scale,
                    alpha: 1.0,
                    ox: dx,
                    oy: dy,
                    hover: self.hover_action,
                    ink_lums: Some(lums),
                    ink_global_lum: lum,
                };
                self.paint_nav_bar(
                    &mut np,
                    (body.w - 12.0).max(4.0),
                    downloads,
                    stash,
                );
            }
            if self.expanded_target {
                self.hits = hits;
            }
        }

        // 邮票存根里的时间（收起态 / 展开态统一在窗口坐标绘制一次，不跟随展开页平移）
        if self.show_split_clock {
            let mut stub_hits: Vec<(Rect, Action)> = Vec::new();
            let mut p = Painter {
                shapes: &mut shapes,
                images: &mut images,
                texts: &mut texts,
                hits: &mut stub_hits,
                scale,
                alpha: 1.0,
                ox: 0.0,
                oy: 0.0,
                hover: self.hover_action,
                ink_lums: Some(lums),
                ink_global_lum: lum,
            };
            if let Some(mr) = split_rect {
                self.paint_split_clock(&mut p, &mr, 1.0);
            }
        }

        Scene {
            glass,
            aux_glass,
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
        ink_lums: &[f32; 24],
        ink_global_lum: f32,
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
            ox: 0.0,
            oy: view_dy,
            hover: self.hover_action,
            ink_lums: Some(ink_lums),
            ink_global_lum,
        };
        let cx = body.cx();
        let cy = body.cy();
        // 叠层消息：底部基础内容固定在基础行，消息预览画在上方新增的一行/详情区
        let stacked_msg =
            self.msg.is_some() && matches!(mode, CompactMode::Music | CompactMode::Download);
        let base_row = self.compact_base_row(body, stacked_msg);
        let base_cy = base_row.cy();
        let base_content_w = (base_row.w - self.compact_weather_slot()).max(1.0);
        let base_right = base_row.x + base_content_w - 17.0;

        // 侧边吸附：收起态改为纵向排版（时钟 / 音乐 / 下载 / 微信消息各自按窄高卡片绘制）
        if self.is_side_edge() {
            match mode {
                CompactMode::Clock => {
                    self.paint_compact_clock_vertical(&mut p, &base_row);
                    return;
                }
                CompactMode::Download => {
                    self.paint_compact_download_vertical(&mut p, &base_row, downloads, now);
                    if stacked_msg {
                        let region = Rect::new(
                            body.x,
                            body.y,
                            body.w,
                            (body.h - base_row.h).max(0.0),
                        );
                        self.paint_compact_message_vertical(&mut p, region, true, now);
                    }
                    return;
                }
                CompactMode::Music => {
                    self.paint_compact_music_vertical(&mut p, &base_row, now, media, cover);
                    if stacked_msg {
                        let region = Rect::new(
                            body.x,
                            body.y,
                            body.w,
                            (body.h - base_row.h).max(0.0),
                        );
                        self.paint_compact_message_vertical(&mut p, region, true, now);
                    }
                    return;
                }
                CompactMode::Message => {
                    self.paint_compact_message_vertical(&mut p, *body, false, now);
                    return;
                }
                _ => {}
            }
        }

        match mode {
            CompactMode::Clock => {
                // 时间已在左侧车票存根里绘制；车票条码/齿孔/内框/检票孔全由玻璃 shader 票面绘制（shapes 层保持为空，绝无天气图标色块）。
                let weather = self.weather_display_text();
                let (_, _, mo, day, wd) = local_time_parts();
                let yy = local_year_short();
                let date = compact_date_label(yy, mo, day, wd);
                // 文案居中于主票中心（呼吸时随主票 cy 同步微移）；安全净宽保护使其不碰左侧条码与右侧检票孔。
                let text_cx = body.cx();
                let max_w = (body.w - 20.0 - self.weather_fx_avoid()).max(24.0);
                let safe_w = (body.w - 96.0 - self.weather_fx_avoid()).max(32.0);
                let cy_text = if (body.h - base_row.h).abs() < 6.0 { body.cy() } else { base_cy };
                let mut wsize = 12.5f32;
                while wsize > 8.5 && estimate_text_width(&weather, wsize) > safe_w {
                    wsize -= 0.5;
                }
                let mut dsize = 10.5f32;
                while dsize > 8.0 && estimate_text_width(&date, dsize) > safe_w {
                    dsize -= 0.5;
                }
                p.text(weather, text_cx, (cy_text - 16.0).round(), wsize, 16.0, true, CR_INK, max_w, 1);
                p.text(date, text_cx, (cy_text + 2.0).round(), dsize, 13.0, false, CR_INK3, max_w, 1);
                if self.stash_count > 0 {
                    // 暂存架有内容：黄铜小方灯放在检票孔下方空白处（避开正文与扁票下内框）
                    p.rect(
                        Rect::new(
                            (body.x + body.w - 20.5).round(),
                            (cy_text + 10.0).round(),
                            5.0,
                            5.0,
                        ),
                        CR_BRASS,
                        0.0,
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
                    let track_x = (base_row.x + 14.0).round();
                    let track_w = (base_content_w - 28.0).max(16.0);
                    let pct_reserve = 52.0f32;
                    let name_max_w = (base_right - (track_x + 10.0) - pct_reserve).clamp(24.0, track_w.max(24.0));
                    let mut nchars = 16usize;
                    let mut name = truncate_chars(&d.name, nchars);
                    while nchars > 1 && estimate_text_width(&name, 11.5) > name_max_w {
                        nchars -= 1;
                        name = truncate_chars(&d.name, nchars);
                    }
                    let text_y = (base_cy - 14.0).round();
                    p.px_raw(Rect::new(track_x, (text_y + 5.0).round(), 4.0, 4.0), CR_COPPER_DARK);
                    p.text(name, track_x + 10.0, text_y, 11.5, 16.0, false, TEXT, name_max_w, 0);
                    let pct = if d.total > 0 {
                        format!("{:.0}%", frac * 100.0)
                    } else {
                        "下载中".to_string()
                    };
                    p.text(pct, base_right, text_y, 11.5, 16.0, true, TEXT, 48.0, 2);
                    let track_y = (base_cy + 6.0).round();
                    p.px_raw(Rect::new(track_x, track_y, track_w, 5.0), CR_PARCH_DK);
                    if d.total > 0 {
                        let fw = (track_w * frac).clamp(0.0, track_w);
                        if fw > 0.5 {
                            p.px_raw(Rect::new(track_x, track_y, fw.round(), 5.0), CR_COPPER_LIGHT);
                        }
                    } else {
                        let tt = (now * 0.55).fract() as f32;
                        let w = track_w * 0.34;
                        let x0 = track_x + (track_w - w) * (0.5 - 0.5 * (tt * std::f32::consts::TAU).cos());
                        p.px_raw(Rect::new(x0.round(), track_y, w.round(), 5.0), CR_COPPER_LIGHT);
                    }
                    let mut gx = track_x + 12.0;
                    while gx < track_x + track_w - 2.0 {
                        p.px_raw(Rect::new(gx.round(), track_y, 2.0, 5.0), CR_PARCH_DK);
                        gx += 12.0;
                    }
                }
                self.paint_compact_weather_info(&mut p, base_row);
            }
            CompactMode::Music => {
                self.paint_compact_music(&mut p, &base_row, now, media, lyrics, cover);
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
            CompactMode::Message => {
                self.paint_compact_message(&mut p, body, false, now);
            }
        }
        if stacked_msg {
            // 向上多出的预览行：微信新消息（悬停时在消息区下方展开正文，底部基础行保持不动）
            self.paint_compact_message(&mut p, body, true, now);
        }
    }

    /// 收起态车票存根里的时间文字（存根与灵动岛外轮廓在 gfx 里按同一块玻璃绘制）。
    fn paint_split_clock(&self, p: &mut Painter, mr: &Rect, alpha: f32) {
        let k = self.split_clock.x.clamp(0.0, 1.0);
        if k <= 0.12 || mr.w < 24.0 {
            return;
        }
        let (hh, mm, mo, day, _) = local_time_parts();
        let saved = p.alpha;
        p.alpha = alpha * smoothstep(0.30, 0.95, k);
        let time_str = format!("{:02}:{:02}", hh, mm);
        let serial = format!("NO. {:02}{:02}", mo, day);
        
        let col = { CR_CREAM };
        let sub_col = {
            with_a(CR_CREAM, 225)
        };
        // 车票存根排版：上方当日票号小字、下方大号时间，整块在存根内留白居中，不贴内外框线。
        let (serial_y, time_y, serial_size, time_size) = if !self.is_side_edge() {
            ((mr.cy() - 16.0).round(), (mr.cy() - 2.0).round(), 7.5, 14.0)
        } else {
            ((mr.cy() - 12.4).round(), (mr.cy() - 4.5).round(), 7.2, 14.2)
        };
        let serial_w = if !self.is_side_edge() { (mr.w - 14.0).max(16.0) } else { (mr.w - 12.0).max(16.0) };
        let time_w = if !self.is_side_edge() { (mr.w - 14.0).max(16.0) } else { (mr.w - 8.0).max(16.0) };
        {
            // 奶油字压在紫铜底上，1px 整数偏移深色投影保证小字号清晰
            p.text(
                time_str.clone(),
                mr.cx() + 1.0,
                time_y + 1.0,
                time_size,
                20.0,
                true,
                with_a(CR_OUTLINE, 130),
                time_w,
                1,
            );
        }
        p.text(
            serial,
            mr.cx(),
            serial_y,
            serial_size,
            10.0,
            true,
            sub_col,
            serial_w,
            1,
        );
        p.text(
            time_str,
            mr.cx(),
            time_y,
            time_size,
            20.0,
            true,
            col,
            time_w,
            1,
        );
        p.alpha = saved;
    }

    // ─────────────── 侧边吸附纵向收起态绘制 ───────────────

    fn weather_display_text(&self) -> String {
        let place = self.weather_place.trim();
        let desc = self.weather_desc.trim();
        match (place.is_empty(), desc.is_empty()) {
            (false, false) => format!("{place} {desc}"),
            (false, true) => place.to_string(),
            (true, false) => desc.to_string(),
            (true, true) => "天气获取中".to_string(),
        }
    }

    /// 收起态车票天气特效是否需要持续 60fps 动画重绘
    pub fn weather_fx_animating(&self) -> bool {
        self.weather_fx_anim
    }

    /// 当前呼吸包络 × 自然呼吸曲线 [0,1]（4.4s 一周期：吸气 1.6s、屏息 0.4s、呼气 1.8s、停歇 0.6s）。
    fn compact_breath(&self, now: f64) -> f32 {
        {}
        self.breath_env.x.clamp(0.0, 1.0) * breath_wave(now)
    }

    /// 收起态是否正在呼吸或正在淡入/淡出呼吸包络（供主循环决定 60fps 重绘与轮询间隔）。
    pub fn breath_active(&self) -> bool {
        true
            && (self.breath_calm || self.breath_env.x.abs() > 0.002 || self.breath_env.active())
    }

    /// 计算收起态呼吸下的「整票外框 / 存根矩形 / 主票矩形」：
    /// - 非呼吸态（allow=false 或包络≈0）严格返回原几何，保证展开过渡与液态主题零变化；
    /// - 呼吸态贴屏幕一侧锚定（顶边 y=0 不动），向画布内侧鼓起最多 4px、沿边两侧各外扩最多 2px；
    /// - 外缘坐标按 1 物理像素取整、存根宽取偶数个物理像素，配合 `glass_uniform_for` 的 1px 原点 + 整格 half
    ///   保证内部 2px 像素格精确落在物理像素边界上，文字坐标也全部整数化；
    /// - 整张票宽高一起微胀微缩，拼接缝、存根文字、主票天气/日期与天气动效都跟着同一个外框走。
    fn compact_breath_layout(
        &self,
        body: Rect,
        now: f64,
        scale: f32,
        allow: bool,
    ) -> (Rect, Option<Rect>, Rect) {
        let sr0 = self.split_clock_rect(body);
        let (u0x0, u0y0, u0x1, u0y1) = if let Some(s) = sr0 {
            if self.is_side_edge() {
                let top = s.y.min(body.y);
                let bottom = (s.y + s.h).max(body.y + body.h);
                (body.x, top, body.x + body.w, bottom)
            } else {
                let left = s.x.min(body.x);
                let right = (s.x + s.w).max(body.x + body.w);
                (left, body.y, right, body.y + body.h)
            }
        } else {
            (body.x, body.y, body.x + body.w, body.y + body.h)
        };
        let orig_union = Rect::new(u0x0, u0y0, (u0x1 - u0x0).max(1.0), (u0y1 - u0y0).max(1.0));
        let b = if allow { self.compact_breath(now) } else { 0.0 };
        if b < 0.002 {
            return (orig_union, sr0, body);
        }

        let sc = scale.max(0.25);
        let qpx = |v: f32| (v * sc).round() / sc;
        let qeven = |v: f32| ((v * sc * 0.5).round() * 2.0) / sc;
        let (x0, y0, x1, y1) = if self.is_side_edge() {
            let len_swell = 4.0 * b;
            let th_swell = 3.0 * b;
            let (x0, x1) = match self.edge {
                Edge::Left => (qpx(u0x0).max(0.0), qpx(u0x1 + th_swell)),
                Edge::Right => (qpx(u0x0 - th_swell), qpx(u0x1).min(WIN_W)),
                _ => (qpx(u0x0), qpx(u0x1)),
            };
            let y0 = qpx(u0y0 - len_swell * 0.5).max(0.0);
            let y1 = qpx(u0y1 + len_swell * 0.5).min(WIN_H).max(y0 + 8.0);
            (x0, y0, x1, y1)
        } else {
            let w_swell = 4.0 * b;
            let h_swell = 4.0 * b;
            let x0 = qpx(u0x0 - w_swell * 0.5).max(0.0);
            let x1 = qpx(u0x1 + w_swell * 0.5).min(WIN_W).max(x0 + 32.0);
            let (y0, y1) = match self.edge {
                Edge::Top => (qpx(u0y0).max(0.0), (qpx(u0y1 + h_swell)).min(WIN_H)),
                Edge::Bottom => ((qpx(u0y0 - h_swell)).max(0.0), qpx(u0y1).min(WIN_H)),
                _ => (qpx(u0y0), qpx(u0y1)),
            };
            (x0, y0, x1.max(x0 + 32.0), y1.max(y0 + 8.0))
        };
        let union_r = Rect::new(x0, y0, x1 - x0, y1 - y0);
        if let Some(s) = sr0 {
            if self.is_side_edge() {
                let sw0 = s.h / orig_union.h.max(1.0);
                let new_sw = qeven((y1 - y0) * sw0).clamp(16.0, ((y1 - y0) - 24.0).max(16.0));
                let above = s.y < body.y;
                if above {
                    let ms = Rect::new(x0, y0, x1 - x0, new_sw);
                    let mb = Rect::new(x0, y0 + new_sw, x1 - x0, (y1 - y0 - new_sw).max(8.0));
                    return (union_r, Some(ms), mb);
                } else {
                    let mb = Rect::new(x0, y0, x1 - x0, (y1 - y0 - new_sw).max(8.0));
                    let ms = Rect::new(x0, mb.y + mb.h, x1 - x0, new_sw);
                    return (union_r, Some(ms), mb);
                }
            } else {
                let sw0 = s.w / orig_union.w.max(1.0);
                let new_sw = qeven((x1 - x0) * sw0).clamp(24.0, ((x1 - x0) - 64.0).max(24.0));
                let ms = Rect::new(x0, y0, new_sw, y1 - y0);
                let mb = Rect::new(x0 + new_sw, y0, (x1 - x0 - new_sw).max(32.0), y1 - y0);
                return (union_r, Some(ms), mb);
            }
        }
        (union_r, None, union_r)
    }

    fn weather_icon_kind(&self) -> WeatherIconKind {
        let desc = self.weather_desc.trim();
        let code = self.weather_code.unwrap_or(-1);
        // 雨夹雪 / 冻雨 / 冻毛毛雨：先于「雪」「雨」判断，避免被单边吞掉
        let sleet = desc.contains("雨夹雪")
            || desc.contains("雨雪")
            || desc.contains("冻雨")
            || desc.contains("冻毛毛雨")
            || matches!(code, 56 | 57 | 66 | 67);
        if sleet {
            return WeatherIconKind::Sleet;
        }
        // 冰雹（含雷暴伴冰雹）：先于「雪」「雷」判断
        let hail = desc.contains("雹") || matches!(code, 96 | 99);
        if hail {
            return WeatherIconKind::Hail;
        }
        let snow = desc.contains("雪")
            || matches!(code, 71..=77 | 85 | 86);
        if snow {
            return WeatherIconKind::Snow;
        }
        let thunder = desc.contains("雷") || matches!(code, 95..=99);
        if thunder {
            return WeatherIconKind::Thunder;
        }
        let rain = desc.contains("雨")
            || desc.contains("阵雨")
            || matches!(code, 51..=67 | 80..=82);
        if rain {
            return WeatherIconKind::Rain;
        }
        // 霾 / 浮尘 / 扬沙 / 沙尘暴：先于「雾」判断，单独走尘雾图标与特效
        let haze = desc.contains("霾")
            || desc.contains("沙尘")
            || desc.contains("浮尘")
            || desc.contains("扬沙")
            || desc.contains("尘暴");
        if haze {
            return WeatherIconKind::Haze;
        }
        let fog = desc.contains("雾") || matches!(code, 45 | 48);
        if fog {
            return WeatherIconKind::Fog;
        }
        if desc.contains("晴间多云") || code == 1 {
            return WeatherIconKind::Partly;
        }
        if (desc.contains("晴") && !desc.contains("云")) || (code == 0 && desc.is_empty()) {
            return WeatherIconKind::Clear;
        }
        if desc.contains("多云")
            || desc.contains("阴")
            || desc.is_empty()
            || matches!(code, 2 | 3) {
            return WeatherIconKind::Cloudy;
        }
        if desc.contains("晴") {
            return WeatherIconKind::Clear;
        }
        WeatherIconKind::Cloudy
    }

    fn weather_fx_kind(&self) -> WeatherFxKind {
        if !self.weather_fx_enabled {
            return WeatherFxKind::None;
        }
        if self.weather_desc.trim().is_empty() && self.weather_code.is_none() {
            return WeatherFxKind::None;
        }
        let icon = self.weather_icon_kind();
        match icon {
            WeatherIconKind::Snow => return WeatherFxKind::Snow,
            WeatherIconKind::Sleet => return WeatherFxKind::Sleet,
            WeatherIconKind::Hail => return WeatherFxKind::Hail,
            WeatherIconKind::Thunder => return WeatherFxKind::Thunder,
            WeatherIconKind::Rain => return WeatherFxKind::Rain,
            _ => {}
        }
        if self.weather_temp.map(|t| t >= 30.0).unwrap_or(false) {
            return WeatherFxKind::Heat;
        }
        match icon {
            WeatherIconKind::Fog => WeatherFxKind::Fog,
            WeatherIconKind::Haze => WeatherFxKind::Haze,
            WeatherIconKind::Cloudy | WeatherIconKind::Partly => WeatherFxKind::Cloudy,
            _ => WeatherFxKind::None,
        }
    }

    /// 天气特效需要给右上角烧缺 / 灯笼让位时，右侧天气文字额外左让的距离。
    fn weather_fx_avoid(&self) -> f32 {
        {}
        match self.weather_fx_kind() {
            WeatherFxKind::Heat => 43.0,
            WeatherFxKind::Fog => 21.0,
            _ => 0.0,
        }
    }

    /// 收起态横向主岛右侧天气信息区的宽度：空闲车票与音乐/下载/消息共用同一块天气+日期文案区，
/// 遇到炎热/大雾时让出特效距离。消息/音乐/下载态都靠它把天气信息接在右侧。
    fn compact_weather_slot(&self) -> f32 {
        if self.is_side_edge() {
            return 0.0;
        }
        WEATHER_INFO_W + WEATHER_INFO_PAD + self.weather_fx_avoid()
    }

    /// 收起态音乐/下载/消息右侧的天气+日期两行文案（与空闲车票右侧保持同一套信息）。
    fn paint_compact_weather_info(&self, p: &mut Painter, row: Rect) {
        if self.is_side_edge() {
            return;
        }
        let weather = self.weather_display_text();
        let (_, _, mo, day, wd) = local_time_parts();
        let date = compact_date_label(local_year_short(), mo, day, wd);
        let right = row.x + row.w - 8.0 - self.weather_fx_avoid();
        let cx = (right - WEATHER_INFO_W * 0.5).round();
        let wsize = if estimate_text_width(&weather, 11.0) > WEATHER_INFO_W {
            9.2
        } else {
            11.0
        };
        p.text(
            weather,
            cx,
            (row.cy() - 16.0).round(),
            wsize,
            15.5,
            true,
            CR_INK,
            WEATHER_INFO_W,
            1,
        );
        p.text(
            date,
            cx,
            (row.cy() + 1.5).round(),
            9.0,
            13.0,
            false,
            CR_INK3,
            WEATHER_INFO_W,
            1,
        );
    }

    fn paint_compact_clock_vertical(&self, p: &mut Painter, body: &Rect) {
        let cx = body.cx();
        let (_, _, mo, day, wd) = local_time_parts();
        // 不再画天气图标：天气 / 日期 / 星期整块在主票面内垂直居中
        let weather = self.weather_display_text();
        let wsize = if estimate_text_width(&weather, 11.5) > body.w - 8.0 {
            9.5
        } else {
            11.5
        };
        p.text(
            weather,
            cx,
            body.y + 25.0,
            wsize,
            15.0,
            true,
            TEXT,
            body.w - 6.0,
            1,
        );
        let line = {
            with_a(CR_OUTLINE, 190)
        };
        p.rect(
            Rect::new(body.x + 12.0, body.y + 47.0, body.w - 24.0, 1.0),
            line,
            0.5,
        );
        let yy = local_year_short();
        p.text(
            format!("（{:02}/{:02}/{:02}）", yy, mo, day),
            cx,
            body.y + 52.0,
            9.4,
            14.0,
            true,
            TEXT,
            body.w - 4.0,
            1,
        );
        p.text(
            weekday_cn(wd),
            cx,
            body.y + 72.0,
            11.0,
            15.0,
            false,
            TEXT2,
            body.w - 6.0,
            1,
        );
        // 底部状态小点：暂存有内容（强调色）
        if self.stash_count > 0 {
            p.rect(Rect::new(cx - 3.0, body.y + body.h - 15.0, 6.0, 6.0), ACCENT_SOFT, 3.0);
        }
    }

    fn paint_compact_download_vertical(
        &self,
        p: &mut Painter,
        body: &Rect,
        downloads: &[DownloadItem],
        now: f64,
    ) {
        let Some(d) = downloads.iter().find(|d| d.active) else {
            return;
        };
        let cx = body.cx();
        let frac = if d.total > 0 {
            (d.received as f64 / d.total as f64).clamp(0.0, 1.0) as f32
        } else {
            0.0
        };
        // 顶部下载图标圆
        let ic = Rect::new(cx - 14.0, body.y + 13.0, 28.0, 28.0);
        p.rect(ic, ACCENT_SOFT, 14.0);
        p.icon("\u{E896}", cx, ic.cy(), 14.0, ACCENT);
        // 文件名两行居中
        let lines = wrap_text_lines(&d.name, 11.5, body.w - 22.0, 2);
        for (i, line) in lines.iter().enumerate() {
            p.text(
                line,
                cx,
                body.y + 47.0 + i as f32 * 15.0,
                11.5,
                15.0,
                true,
                TEXT,
                body.w - 18.0,
                1,
            );
        }
        let pct = if d.total > 0 {
            format!("{:.0}%", frac * 100.0)
        } else {
            "下载中".to_string()
        };
        p.text(
            &pct,
            cx,
            body.y + 82.0,
            15.5,
            21.0,
            true,
            TEXT,
            body.w - 20.0,
            1,
        );
        // 进度条
        let track_x = body.x + 14.0;
        let track_w = body.w - 28.0;
        let track_y = body.y + 112.0;
        p.rect(Rect::new(track_x, track_y, track_w, 4.0), [255, 255, 255, 44], 2.0);
        if d.total > 0 {
            let fw = (track_w * frac).max(4.0);
            let col = { CR_COPPER };
            p.rect(Rect::new(track_x, track_y, fw, 4.0), col, 2.0);
        } else {
            let tt = (now * 0.55).fract() as f32;
            let fw = track_w * 0.34;
            let fx = track_x + (track_w - fw) * (0.5 - 0.5 * (tt * std::f32::consts::TAU).cos());
            p.rect(Rect::new(fx, track_y, fw, 4.0), [200, 235, 255, 220], 2.0);
        }
        let status = format!("下载中 · {}", truncate_chars(&d.source, 8));
        p.text(
            &status,
            cx,
            body.y + 126.0,
            10.0,
            14.0,
            false,
            TEXT2,
            body.w - 20.0,
            1,
        );
    }

    fn paint_compact_music_vertical(
        &self,
        p: &mut Painter,
        body: &Rect,
        now: f64,
        media: &MediaSnapshot,
        cover: Option<&CoverData>,
    ) {
        let cx = body.cx();
        let has_media = media.has_session && !media.title.is_empty();

        // 顶部居中封面 44×44
        let cr = Rect::new(cx - 22.0, body.y + 9.0, 44.0, 44.0);
        let mut drew_cover = false;
        if has_media && cover.is_some() {
            p.cover(cr, 9.0, 1.0);
            drew_cover = true;
        }
        if !drew_cover {
            let bg = {
                with_a(CR_SLATE_LIGHT, 255)
            };
            p.rect(cr, bg, 9.0);
            draw_note(p, cr.cx(), cr.cy(), 18.0, [246, 250, 255, 205]);
        }

        // 中部播放/暂停键（居中，可点击且悬停不展开）
        let pr = Rect::new(cx - 15.0, body.y + 60.0, 30.0, 30.0);
        if p.hover == Some(Action::MediaPlayPause) {
            p.rect(pr, [255, 255, 255, 56], 15.0);
        }
        if media.playing {
            draw_pause(p, cx, pr.cy(), 4.2, 13.0, [246, 250, 255, 245]);
        } else {
            draw_triangle(p, cx - 4.0, pr.cy(), 10.0, 13.0, 1, [246, 250, 255, 245]);
        }
        p.hit(
            Rect::new(cx - 24.0, body.y + 44.0, 48.0, 44.0),
            Action::MediaPlayPause,
        );

        // 律动条：放在播放键右侧（4 根，f64 相位避免静止）
        let eq_heights = Self::music_eq_heights(now, media.playing);
        for i in 0..4 {
            let h = eq_heights[i].min(16.0);
            let br = Rect::new(cx + 22.0 + i as f32 * 4.6, pr.cy() - h * 0.5, 2.8, h);
            p.rect(br, [246, 250, 255, 216], 1.4);
        }

        // 细进度条
        let track_x = body.x + 12.0;
        let track_w = body.w - 24.0;
        let track_y = body.y + 95.0;
        p.rect(Rect::new(track_x, track_y, track_w, 2.6), [255, 255, 255, 36], 1.3);
        let pos = media.position_at(now);
        let dur = media.duration.max(0.01);
        let frac = (pos / dur).clamp(0.0, 1.0) as f32;
        if frac > 0.002 {
            let col = { CR_COPPER };
            p.rect(Rect::new(track_x, track_y, (track_w * frac).max(2.0), 2.6), col, 1.3);
        }

        // 下部歌词：完整折行显示当前歌词（最多 4 行，按宽度自适应字号，不省略）
        let text = if self.lyr_cur.is_empty() {
            if has_media {
                if media.artist.is_empty() {
                    media.title.clone()
                } else {
                    format!("{} · {}", media.title, media.artist)
                }
            } else {
                "未在播放".to_string()
            }
        } else {
            self.lyr_cur.clone()
        };
        let text_w = (body.w - 12.0).max(20.0);
        let avail_lines = 4usize;
        let mut fs = if self.lyr_is_lyric { 10.8 } else { 11.2 };
        let mut lines = wrap_text_lines(&text, fs, text_w, avail_lines + 1);
        if lines.len() > avail_lines {
            fs = 9.2;
            lines = wrap_text_lines(&text, fs, text_w, avail_lines);
        }
        let lh = if lines.len() >= 4 { 14.0 } else { 15.0 };
        let block_h = lines.len() as f32 * lh;
        let area_top = body.y + 103.0;
        let area_bottom = body.y + body.h - 6.0;
        let mut y = area_top + ((area_bottom - area_top - block_h) * 0.5).max(0.0);
        let k = ease_out_cubic(((now - self.lyr_t) / 0.32) as f32);
        let alpha = if k < 1.0 && !self.lyr_prev.is_empty() {
            (k * 255.0).clamp(0.0, 255.0) as u8
        } else {
            255
        };
        let col = if self.lyr_is_lyric {
            [TEXT[0], TEXT[1], TEXT[2], alpha]
        } else {
            [TEXT[0], TEXT[1], TEXT[2], (alpha as f32 * 0.78) as u8]
        };
        let bold = self.lyr_is_lyric;
        for line in &lines {
            p.text(line, cx, y, fs, lh, bold, col, text_w, 1);
            y += lh;
        }
        if lines.is_empty() {
            p.text("未在播放", cx, area_top + 14.0, 10.5, 15.0, false, TEXT2, text_w, 1);
        }
    }

    // ─────────────── 收起态微信消息预览 ───────────────

    fn paint_compact_message(&self, p: &mut Painter, body: &Rect, stacked: bool, now: f64) {
        let Some(msg) = self.msg.as_ref() else {
            return;
        };

        // 布局：
        // - 单行消息：头部占顶部 36px，悬停正文在下方，岛体向下/向上长出 MSG_DETAIL_H；
        // - 叠层消息：底部基础行固定不动，新增的 36px 预览行贴在基础行上方（底边吸附时岛体向上延长一倍），
        //   悬停时正文继续在预览行与基础行之间展开，岛体再向上长高。
        let is_top_edge = self.edge == Edge::Top;
        let acct_active = self.account_bar_active();
        let acct_full = if acct_active { ACCOUNT_ROW_H } else { 0.0 };
        let reveal;
        let header_y;
        let account_rect;
        let account_alpha;
        let detail_top;
        let detail_avail;
        if stacked {
            let extra = (body.h - COMPACT_H).max(0.0);
            let open_extra = extra.clamp(0.0, COMPACT_H);
            reveal = smoothstep(COMPACT_H * 0.65, COMPACT_H, open_extra);
            // 多账号行：在消息预览上方再增加一行；岛体先从 36 长到 72 显示消息行，
            // 再从 72 长到 108 顶出账号名行，二者各自独立淡入。
            let acct_eff = if acct_active {
                (extra - COMPACT_H).clamp(0.0, acct_full)
            } else {
                0.0
            };
            if is_top_edge {
                header_y = body.y + COMPACT_H + acct_eff;
                account_rect = Rect::new(body.x, body.y + COMPACT_H, body.w, acct_eff);
                detail_top = body.y + COMPACT_H + acct_full + COMPACT_H;
                let raw = (body.h - detail_top).clamp(0.0, MSG_DETAIL_H);
                detail_avail = if self.msg_hover || raw > 14.0 { raw } else { 0.0 };
            } else {
                header_y = body.y + acct_eff;
                account_rect = Rect::new(body.x, body.y, body.w, acct_eff);
                detail_top = header_y + COMPACT_H;
                let base_top = body.y + body.h - COMPACT_H;
                let raw = (base_top - detail_top).clamp(0.0, MSG_DETAIL_H);
                detail_avail = if self.msg_hover || raw > 14.0 { raw } else { 0.0 };
            }
            account_alpha = smoothstep(6.0, 22.0, acct_eff);
        } else {
            let acct_eff = if acct_active {
                (body.h - COMPACT_H).clamp(0.0, acct_full)
            } else {
                0.0
            };
            header_y = body.y + acct_eff;
            account_rect = Rect::new(body.x, body.y, body.w, acct_eff);
            detail_top = header_y + COMPACT_H;
            let raw = (body.h - acct_eff - COMPACT_H).clamp(0.0, MSG_DETAIL_H);
            detail_avail = if self.msg_hover || raw > 14.0 { raw } else { 0.0 };
            account_alpha = smoothstep(10.0, 24.0, acct_eff);
            if acct_active {
                reveal = smoothstep(COMPACT_H, COMPACT_H + 3.0, body.h);
            } else {
                reveal = 1.0;
            }
        }
        let header_cy = header_y + COMPACT_H * 0.5;
        if reveal <= 0.01 {
            return;
        }

        let saved_alpha = p.alpha;
        p.alpha = saved_alpha * reveal;

        let head_right = body.x + body.w - 12.0 - self.compact_weather_slot();
        let title_x = body.x + 42.0;

        // 左侧微信绿色圆形图标
        let cr = Rect::new(body.x + 10.0, header_cy - 12.0, 24.0, 24.0);
        p.rect(cr, WECHAT, 12.0);
        let on_wechat = {
            CR_CREAM
        };
        p.icon("\u{E8BD}", cr.cx(), header_cy - 0.5, 13.0, on_wechat);

        // 右侧：时间 + 未读总数 pill
        let stamp = if msg.time > 0.0 { msg.time } else { now };
        let (hh, mm) = hm_of_unix(stamp);
        p.text(
            format!("{:02}:{:02}", hh, mm),
            head_right,
            header_cy - 8.0,
            11.0,
            16.0,
            false,
            TEXT3,
            42.0,
            2,
        );
        let mut cursor_right = head_right - 42.0;
        let unread_total = self.unread_wechat.max(msg.unread);
        if unread_total > 0 {
            let txt = if unread_total >= 100 {
                "99+".to_string()
            } else {
                unread_total.to_string()
            };
            let pill_w = (estimate_text_width(&txt, 10.0) + 11.0).max(18.0);
            let pill = Rect::new(cursor_right - pill_w, header_cy - 8.5, pill_w, 17.0);
            p.rect(pill, WECHAT, 8.5);
            p.text(txt, pill.cx(), header_cy - 6.5, 10.0, 13.0, true, on_wechat, pill_w, 1);
            cursor_right = pill.x - 7.0;
        }

        // 标题：群名 / 联系人名，空间足够时附加「· 微信」
        let title = if msg.chat.is_empty() {
            "微信".to_string()
        } else {
            msg.chat.clone()
        };
        let max_title_w = (cursor_right - title_x).max(28.0);
        let app_w = estimate_text_width(" · 微信", 11.0);
        let show_app = !title.contains("微信")
            && max_title_w - estimate_text_width(&title, 12.5) >= app_w + 4.0;
        let title_limit = if show_app {
            max_title_w - app_w
        } else {
            max_title_w
        };
        let shown = truncate_to_width(&title, 12.5, title_limit);
        let shown_w = estimate_text_width(&shown, 12.5);
        p.text(&shown, title_x, header_cy - 10.0, 12.5, 18.0, true, TEXT, title_limit, 0);
        if show_app {
            p.text(
                " · 微信",
                title_x + shown_w + 1.0,
                header_cy - 8.5,
                11.0,
                16.0,
                false,
                TEXT2,
                app_w + 2.0,
                0,
            );
        }
        if !stacked {
            // 单行消息：右侧同样接出天气+日期两行文案（与空闲车票右侧一致）
            self.paint_compact_weather_info(
                p,
                Rect::new(body.x, header_y, body.w, COMPACT_H.min(body.h).max(1.0)),
            );
        }
        p.alpha = saved_alpha;
        // 多账号：消息上方那行账号名称
        if acct_active && account_rect.h > 4.0 && account_alpha > 0.01 {
            self.paint_account_strip(p, Rect::new(account_rect.x, account_rect.y, account_rect.w, account_rect.h), account_alpha * reveal);
        }

        // 悬停展开的正文块
        if detail_avail > 18.0 {
            let op = smoothstep(0.0, 1.0, (detail_avail / MSG_DETAIL_H).clamp(0.0, 1.0));
            if op <= 0.01 {
                return;
            }
            let box_r = Rect::new(
                body.x + 10.0,
                detail_top + 4.0,
                body.w - 20.0,
                (detail_avail - 11.0).max(1.0),
            );
            {
                p.rect_border(
                    box_r,
                    with_a(CR_CREAM, (255.0 * op) as u8),
                    6.0,
                    with_a(CR_COPPER, (255.0 * op) as u8),
                    1.0,
                );
            }
            let clip = [box_r.x + 1.0, box_r.y + 1.0, (box_r.w - 2.0).max(1.0), (box_r.h - 2.0).max(1.0)];
            let label_col = {
                with_a(CR_INK2, (255.0 * op).min(255.0) as u8)
            };
            p.text_clipped(
                "消息内容",
                box_r.x + 10.0,
                box_r.y + 6.0,
                10.5,
                15.0,
                false,
                label_col,
                120.0,
                0,
                clip,
            );
            let link_col = {
                with_a(CR_COPPER, (255.0 * op).min(255.0) as u8)
            };
            p.text_clipped(
                "点击打开微信",
                box_r.x + box_r.w - 10.0,
                box_r.y + 6.0,
                10.0,
                15.0,
                false,
                link_col,
                110.0,
                2,
                clip,
            );
            let detail = msg.detail_text();
            let text_w = box_r.w - 20.0;
            let body_col = {
                with_a(CR_INK, (255.0 * op).min(255.0) as u8)
            };
            let lines = wrap_text_lines(&detail, 12.0, text_w, 4);
            for (i, line) in lines.iter().enumerate() {
                p.text_clipped(
                    line,
                    box_r.x + 10.0,
                    box_r.y + 25.0 + i as f32 * 18.0,
                    12.0,
                    17.0,
                    false,
                    body_col,
                    text_w,
                    0,
                    clip,
                );
            }
        }
    }

    // ─────────────── 多微信号账号栏 ───────────────

    /// 消息上方的一行账号名称：左侧微信小图标 + “账号 · 昵称”，底部细分隔线。
    fn paint_account_strip(&self, p: &mut Painter, row: Rect, alpha: f32) {
        if alpha <= 0.01 || row.h < 8.0 {
            return;
        }
        let Some(msg) = self.msg.as_ref() else { return };
        if msg.account_name.trim().is_empty() {
            return;
        }
        let saved = p.alpha;
        p.alpha = saved * alpha.clamp(0.0, 1.0);
        let cy = row.cy();
        let icon = Rect::new(row.x + 12.0, cy - 9.0, 18.0, 18.0);
        {
            p.rect_border(icon, with_a(CR_COPPER, (255.0 * alpha) as u8), 5.0, CR_OUTLINE, 1.0);
            p.icon("\u{E8BD}", icon.cx(), icon.cy(), 10.0, CR_CREAM);
        }
        let label = format!("账号 · {}", truncate_chars(msg.account_name.trim(), 22));
        let text_w = (row.w - 48.0).max(20.0);
        let col = { CR_INK };
        p.text(&label, row.x + 36.0, cy - 8.5, 12.0, 17.0, true, col, text_w, 0);
        if row.h >= 24.0 {
            let line = {
                with_a(CR_OUTLINE, (210.0 * alpha) as u8)
            };
            p.rect(
                Rect::new(row.x + 12.0, row.y + row.h - 1.5, row.w - 24.0, 1.0),
                line,
                0.5,
            );
        }
        p.alpha = saved;
    }

    // ─────────────── 侧边吸附纵向微信消息 ───────────────

    fn paint_compact_message_vertical(&self, p: &mut Painter, body: Rect, stacked: bool, now: f64) {
        let Some(msg) = self.msg.as_ref() else { return };
        let acct_active = self.account_bar_active();
        let acct_full = if acct_active { SIDE_ACCOUNT_H } else { 0.0 };

        let (acct_eff, acct_alpha, reveal, detail_top_limit, raw_detail, my, msg_h) = if stacked {
            // 叠层：region 为底部基础卡片上方新增的消息区（含账号栏 + 紧凑头部 + 悬停正文）
            let acct_eff = if acct_active {
                (body.h - SIDE_STACK_MSG_H).clamp(0.0, acct_full)
            } else {
                0.0
            };
            let my = body.y + acct_eff;
            let msg_h = (body.h - acct_eff).max(0.0);
            let header_vis = smoothstep(18.0, 70.0, msg_h.min(SIDE_STACK_MSG_H));
            let raw = (msg_h - SIDE_STACK_MSG_H).clamp(0.0, SIDE_STACK_DETAIL_H);
            (
                acct_eff,
                smoothstep(8.0, 24.0, acct_eff),
                header_vis,
                my + SIDE_STACK_MSG_H,
                raw,
                my,
                msg_h,
            )
        } else {
            // 整张纵向消息卡：238 + 账号行 + 悬停正文 98
            let acct_eff = if acct_active {
                (body.h - SIDE_H_MSG).clamp(0.0, acct_full)
            } else {
                0.0
            };
            let my = body.y + acct_eff;
            let msg_h = (body.h - acct_eff).max(0.0);
            let vis = smoothstep(SIDE_H_MSG - 30.0, SIDE_H_MSG - 4.0, msg_h);
            let raw = (msg_h - SIDE_H_MSG).clamp(0.0, SIDE_MSG_DETAIL_H);
            (
                acct_eff,
                smoothstep(10.0, 28.0, acct_eff),
                vis,
                my + 172.0,
                raw,
                my,
                msg_h,
            )
        };
        if reveal <= 0.01 {
            return;
        }
        let detail_avail = if self.msg_hover || raw_detail > 12.0 {
            raw_detail
        } else {
            0.0
        };

        let cx = body.cx();
        let saved_alpha = p.alpha;

        // 多账号：顶部账号名栏
        if acct_active && acct_eff > 4.0 && acct_alpha > 0.01 {
            self.paint_account_strip(
                p,
                Rect::new(body.x, body.y, body.w, acct_eff),
                acct_alpha * reveal,
            );
        }

        p.alpha = saved_alpha * reveal;
        let on_wechat = {
            CR_CREAM
        };

        if stacked {
            // 紧凑纵向预览（112px 高）
            let cr = Rect::new(cx - 14.0, my + 8.0, 28.0, 28.0);
            p.rect(cr, WECHAT, 14.0);
            p.icon("\u{E8BD}", cr.cx(), cr.cy() - 0.5, 14.0, on_wechat);
            let title = if msg.chat.is_empty() { "微信".to_string() } else { msg.chat.clone() };
            let tw = body.w - 20.0;
            let shown = truncate_to_width(&title, 12.5, tw);
            p.text(&shown, cx, my + 40.0, 12.5, 17.0, true, TEXT, tw, 1);
            let stamp = if msg.time > 0.0 { msg.time } else { now };
            let (hh, mm) = hm_of_unix(stamp);
            let sub = if msg.is_group && !msg.sender_name.is_empty() {
                format!("{} · {:02}:{:02}", truncate_chars(&msg.sender_name, 9), hh, mm)
            } else {
                format!("{:02}:{:02} · 微信", hh, mm)
            };
            p.text(&sub, cx, my + 58.0, 10.5, 15.0, false, TEXT2, tw, 1);
            if detail_avail <= 12.0 {
                p.text("悬停查看正文", cx, my + 78.0, 10.0, 14.0, false, TEXT3, tw, 1);
            }
        } else {
            // 完整纵向消息卡
            let cr = Rect::new(cx - 15.0, my + 12.0, 30.0, 30.0);
            p.rect(cr, WECHAT, 15.0);
            p.icon("\u{E8BD}", cr.cx(), cr.cy() - 0.5, 15.0, on_wechat);
            p.text("微信", cx, my + 47.0, 11.5, 16.0, false, TEXT2, body.w - 12.0, 1);
            let stamp = if msg.time > 0.0 { msg.time } else { now };
            let (hh, mm) = hm_of_unix(stamp);
            p.text(
                format!("{:02}:{:02}", hh, mm),
                cx,
                my + 63.0,
                10.5,
                15.0,
                false,
                TEXT3,
                body.w - 12.0,
                1,
            );
            let line_col = {
                with_a(CR_OUTLINE, 210)
            };
            p.rect(Rect::new(body.x + 14.0, my + 83.0, body.w - 28.0, 1.0), line_col, 0.5);
            let title = if msg.chat.is_empty() { "微信".to_string() } else { msg.chat.clone() };
            let tw = body.w - 22.0;
            let lines = wrap_text_lines(&title, 13.0, tw, 2);
            for (i, line) in lines.iter().enumerate() {
                p.text(line, cx, my + 91.0 + i as f32 * 18.0, 13.0, 18.0, true, TEXT, tw, 1);
            }
            let mut info_y = my + 91.0 + lines.len() as f32 * 18.0 + 3.0;
            if msg.is_group && !msg.sender_name.is_empty() {
                let sn = truncate_to_width(&msg.sender_name, 10.5, tw);
                p.text(&format!("由 {} 发来", sn), cx, info_y, 10.5, 14.0, false, TEXT2, tw, 1);
                info_y += 16.0;
            }
            let unread_total = self.unread_wechat.max(msg.unread);
            if unread_total > 0 && detail_avail <= 12.0 {
                let txt = if unread_total >= 100 {
                    "99+".to_string()
                } else {
                    unread_total.to_string()
                };
                let pill_w = (estimate_text_width(&txt, 10.0) + 12.0).max(22.0);
                let pill = Rect::new(cx - pill_w * 0.5, info_y + 2.0, pill_w, 18.0);
                p.rect(pill, WECHAT, 9.0);
                p.text(txt, cx, pill.y + 2.2, 10.0, 13.0, true, on_wechat, pill_w, 1);
            }
            if detail_avail <= 12.0 {
                p.text(
                    "悬停看正文 · 点按打开",
                    cx,
                    my + msg_h - 25.0,
                    9.8,
                    14.0,
                    false,
                    TEXT3,
                    tw,
                    1,
                );
            }
        }
        p.alpha = saved_alpha;

        // 悬停展开正文块
        if detail_avail > 18.0 {
            let op = smoothstep(0.0, 1.0, (detail_avail / if stacked { SIDE_STACK_DETAIL_H } else { SIDE_MSG_DETAIL_H }).clamp(0.0, 1.0));
            if op <= 0.01 {
                return;
            }
            let box_r = if stacked {
                Rect::new(
                    body.x + 9.0,
                    detail_top_limit + 2.0,
                    body.w - 18.0,
                    (body.y + body.h - detail_top_limit - 8.0).max(1.0),
                )
            } else {
                Rect::new(
                    body.x + 9.0,
                    detail_top_limit + 2.0,
                    body.w - 18.0,
                    (body.y + body.h - detail_top_limit - 10.0).max(1.0),
                )
            };
            {
                p.rect_border(
                    box_r,
                    with_a(CR_CREAM, (255.0 * op) as u8),
                    6.0,
                    with_a(CR_COPPER, (255.0 * op) as u8),
                    1.0,
                );
            }
            let clip = [box_r.x + 1.0, box_r.y + 1.0, (box_r.w - 2.0).max(1.0), (box_r.h - 2.0).max(1.0)];
            let label_col = {
                with_a(CR_INK2, (255.0 * op).min(255.0) as u8)
            };
            p.text_clipped(
                "消息内容",
                box_r.x + 8.0,
                box_r.y + 5.0,
                10.0,
                14.0,
                false,
                label_col,
                82.0,
                0,
                clip,
            );
            let link_col = {
                with_a(CR_COPPER, (255.0 * op).min(255.0) as u8)
            };
            p.text_clipped(
                "点按打开微信",
                box_r.x + box_r.w - 8.0,
                box_r.y + 5.0,
                9.5,
                14.0,
                false,
                link_col,
                86.0,
                2,
                clip,
            );
            let detail = msg.detail_text();
            let text_w = box_r.w - 16.0;
            let body_col = {
                with_a(CR_INK, (255.0 * op).min(255.0) as u8)
            };
            let lh = 16.0;
            let max_lines = (((box_r.h - 26.0) / lh).floor() as usize).clamp(1, 5);
            let lines = wrap_text_lines(&detail, 11.5, text_w, max_lines);
            for (i, line) in lines.iter().enumerate() {
                p.text_clipped(
                    line,
                    box_r.x + 8.0,
                    box_r.y + 22.0 + i as f32 * lh,
                    11.5,
                    16.0,
                    false,
                    body_col,
                    text_w,
                    0,
                    clip,
                );
            }
        }
    }

    // ─────────────── 收起态音乐视图 ───────────────

    /// 收起态四根音频律动条的高度。相位用 f64 计算，避免 Unix 时间戳转 f32 后步进粗到肉眼静止。
fn music_eq_heights(now: f64, playing: bool) -> [f32; 4] {
    let amp = if playing { 1.0f64 } else { 0.22 };
    std::array::from_fn(|i| {
        let idx = i as f64;
        let ph = now * (7.3 + idx * 2.1) + idx * 1.7;
        let wave = ph.sin();
        let target = 0.18 + amp * (0.55 + 0.45 * wave * wave);
        (4.0 + 14.0 * target) as f32
    })
}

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
        let cr = Rect::new(body.x + 12.0, cy - 13.0, 26.0, 26.0);
        let mut drew_cover = false;
        if has_media && cover.is_some() {
            p.cover(cr, 7.0, 1.0);
            drew_cover = true;
        }
        if !drew_cover {
            p.rect(cr, [255, 255, 255, 30], 7.0);
            draw_note(p, cr.cx(), cr.cy(), 14.0, [246, 250, 255, 205]);
        }

        // 右侧追加天气文字栏：原有封面/歌词/律动条/播放键整体保持原布局，天气+日期文案接在最右侧
        let content_w = (body.w - self.compact_weather_slot()).max(1.0);
        let content_right = body.x + content_w;
        self.paint_compact_weather_info(p, *body);

        // 右侧播放 / 暂停键（位于天气文字栏左侧）
        let pr = Rect::new(content_right - 36.0, cy - 14.0, 28.0, 28.0);
        if p.hover == Some(Action::MediaPlayPause) {
            p.rect(Rect::new(pr.x, pr.y, pr.w, pr.h), [255, 255, 255, 56], 14.0);
        }
        if media.playing {
            draw_pause(p, pr.cx(), cy, 4.2, 13.0, [246, 250, 255, 245]);
        } else {
            draw_triangle(p, pr.cx() - 4.5, cy, 10.0, 13.0, 1, [246, 250, 255, 245]);
        }
        p.hit(self.compact_play_zone_for(*body), Action::MediaPlayPause);

        let bx = pr.x - 6.0 - 26.0;

        // 音频律动条（4 根）：必须用 f64 计算相位，f32 的 Unix 时间戳会丢精度导致静止
        let eq_heights = Self::music_eq_heights(now, media.playing);
        for i in 0..4 {
            let idx = i as f32;
            let h = eq_heights[i];
            let br = Rect::new(bx + idx * 7.0, cy - h * 0.5, 3.6, h);
            p.rect(br, [246, 250, 255, 216], 1.8);
        }

        // 中间文本：完整显示当前歌词（居中）或 标题 · 歌手（靠左）；胶囊宽度随整句自适应，长句缩放字号，不再滚动/省略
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
        let fs = self.lyr_font.clamp(7.0, MUSIC_FONT);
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
            let prev_max = tw.max(estimate_text_width(&self.lyr_prev, fs) * 1.12 + 16.0);
            p.text_clipped(
                &self.lyr_prev,
                ox,
                (body.cy() - 10.0).round() - 9.0 * k,
                fs,
                20.0,
                false,
                [246, 250, 255, a],
                prev_max,
                oa,
                clip,
            );
        }
        let y_new = (body.cy() - 10.0).round() + if animating { 9.0 * (1.0 - k) } else { 0.0 };
        let alpha_new = if animating {
            (k * 255.0).clamp(0.0, 255.0) as u8
        } else {
            255
        };
        // 胶囊正在弹簧伸缩时允许文本按目标宽度排版，仅由当前本体裁剪区裁切，避免过渡瞬间闪省略号
        let draw_max = tw.max(estimate_text_width(text, fs) * 1.12 + 16.0);
        let (x, align) = if self.lyr_is_lyric && text != "未在播放" {
            (tx + tw * 0.5, 1)
        } else {
            (tx, 0)
        };
        p.text_clipped(
            text,
            x,
            y_new,
            fs,
            20.0,
            false,
            [246, 250, 255, alpha_new],
            draw_max,
            align,
            clip,
        );
    }

    /// 底部导航栏独立动画：展开从中间向两边弹性铺开，收起从两边向中间收拢。
    /// 文字/图标字号与排版宽度保持固定（避免逐帧重排字形与省略号抖动），
    /// 通过位移、缩放容器（GPU 实例化）、裁剪窗口与透明度完成全部运动，稳定 60fps。
    fn paint_nav_bar(
        &self,
        p: &mut Painter,
        max_bar_w: f32,
        downloads: &[DownloadItem],
        stash: &[crate::model::StashItem],
    ) {
        if !self.nav_px_visible() {
            return;
        }
        let layer_a = p.alpha;
        let rects = self.nav_paint_rects();
        let shortcuts = nav_shortcut_rects();
        
        let hover_action = p.hover;
        let base_bar_cx = (PANEL_X + PANEL_W * 0.5).round();

        // ── 底栏背景：8 对 39px 像素砖块从中线向两边铺设 / 向中线抽砖（整数像素步进）──
        let bg_pairs = self.nav_px_bg.min(NAV_PX_BG_PAIRS);
        let cur_bar_w = nav_px_nav_bg(bg_pairs, max_bar_w, base_bar_cx).w;
        let nav_bg = nav_px_nav_bg(bg_pairs, max_bar_w, base_bar_cx);

        if bg_pairs > 0 {
            let mut bp = p.sub(layer_a);
            {
                bp.px_oct(nav_bg, 4.0, CR_OUTLINE);
                bp.px_oct(nav_bg.inflate(-2.0), 2.0, CR_SLATE);
                if cur_bar_w > 20.0 {
                    bp.px_raw(
                        Rect::new(nav_bg.x + 4.0, nav_bg.y + 2.0, (cur_bar_w - 8.0).round(), 2.0),
                        CR_SLATE_HI,
                    );
                    bp.px_raw(
                        Rect::new(
                            nav_bg.x + 4.0,
                            nav_bg.y + nav_bg.h - 4.0,
                            (cur_bar_w - 8.0).round(),
                            2.0,
                        ),
                        CR_SLATE_DK,
                    );
                }
            }
        }

        // 将关键帧矩形夹在“当前已铺出的底栏”内部（整数像素），保证中途反向也不漂出底栏
        let contain = |r: Rect| -> Rect { nav_px_contain(r, nav_bg, bg_pairs) };
        let closing = !self.expanded_target;
        let item_rs = nav_px_item_rects(&self.nav_px_pos, closing, base_bar_cx, &rects, &shortcuts, &contain);

        // ── 选中胶囊：固定等宽槽间滑动，统一内高 32、与未选中槽盒同宽同高 ──
        let active_tab = page_index(self.page);
        if self.nav_px_pos[active_tab] >= 5 && bg_pairs >= NAV_PX_BG_PAIRS / 2 {
            let px = self.nav_pill_x.x.round();
            let pw = self.nav_pill_w.x.round().clamp(NAV_SLOT_W * 0.6, NAV_SLOT_W + 6.0);
            let pill = Rect::new(
                px,
                (NAV_Y + (NAV_H - NAV_INNER_H) * 0.5).round(),
                pw,
                NAV_INNER_H,
            );
            let mut pp = p.sub(layer_a);
            {
                pp.px_box(pill, CR_BRASS, CR_BRASS_HI, CR_BRASS_DARK, CR_OUTLINE);
                if self.nav_px_pos[active_tab] >= NAV_PX_MAX {
                    pp.hatch(pill.x + 6.0, pill.y + pill.h - 9.0, 1, 5.0, 8.0, CR_BRASS_DEEP);
                }
            }
        }

        // ── 左侧截图 / 录制快捷按钮：同样走 0..6 像素关键帧，成型段用纯矩形像素图标 ──
        for (idx, _r0) in shortcuts.iter().enumerate() {
            let si = NAV_TABS.len() + idx;
            let p_step = self.nav_px_pos[si];
            if p_step == 0 {
                continue;
            }
            let Some(r) = item_rs[si] else { continue };
            if closing && p_step <= 2 {
                let hlen = p.hits.len();
                let mut sp = p.sub(layer_a);
                paint_px_gem(&mut sp, r, p_step, true);
                paint_px_particles(&mut sp, self.nav_px_pop[si], r.cx(), r.cy(), true);
                p.hits.truncate(hlen);
                continue;
            }
            let pose = if closing {
                PxPose {
                    text_lvl: 0,
                    block: true,
                    w_scale: 1.0,
                    w_min: 0.0,
                    ..nav_px_pose(p_step)
                }
            } else {
                nav_px_pose(p_step)
            };
            let (action, label, icon) = if idx == 0 {
                (Action::Screenshot, "截图", NavShortcutIcon::Snip)
            } else {
                (Action::ScreenRecord, "录制", NavShortcutIcon::Record)
            };
            let icon_k = if closing { 1.0 } else { if p_step == 2 { 0.9 } else { 1.0 } };
            let hlen = p.hits.len();
            {
                let mut sp = p.sub(layer_a);
                paint_nav_shortcut(
                    &mut sp,
                    r,
                    icon_k,
                    pose.text_lvl,
                    pose.block,
                    action,
                    label,
                    icon,
                    hover_action == Some(action),
                    true,
                );
                let icx = if pose.block {
                    (if r.w >= 52.0 { r.x + 18.0 } else { r.cx() }).round()
                } else {
                    lerp(r.cx(), r.x + 18.0, smoothstep(34.0, 52.0, r.w)).round()
                };
                paint_px_particles(&mut sp, self.nav_px_pop[si], icx, r.cy(), true);
            }
            if !self.expanded_target || p_step < 4 {
                p.hits.truncate(hlen);
            }
        }

        // ── 五个导航项：像素种子块 → 拔高弹出 → 外冲挤压过冲 → 回弹上跳 → 1px 微跳 → 落位 ──
        let active_dl = downloads.iter().any(|d| d.active);
        for i in 0..NAV_TABS.len() {
            let p_step = self.nav_px_pos[i];
            if p_step == 0 {
                continue;
            }
            let (pg, glyph, label) = NAV_TABS[i];
            let Some(r) = item_rs[i] else { continue };
            let active = self.page == pg;
            let hlen = p.hits.len();
            let mut np = p.sub(layer_a);

            if closing && p_step <= 2 {
                paint_px_gem(&mut np, r, p_step, true);
                paint_px_particles(&mut np, self.nav_px_pop[i], r.cx(), r.cy(), true);
                p.hits.truncate(hlen);
                continue;
            }
            let pose = if closing {
                // 收起图标方砖帧：不画文字，图标居中
                PxPose {
                    text_lvl: 0,
                    block: true,
                    w_scale: 1.0,
                    w_min: 0.0,
                    ..nav_px_pose(p_step)
                }
            } else {
                nav_px_pose(p_step)
            };

            if p_step == 1 {
                // 第 1 帧：中线处冒出一颗 12×12 黄铜像素种子块
                let seed_col = { CR_BRASS };
                let seed_bd = { CR_OUTLINE };
                np.rect_border(r, seed_col, 0.0, seed_bd, 1.0);
            } else { if pose.block {
                // 第 2~4 帧：方块成型并挤压拉伸（选中项直接长成黄铜块，不另起飞行胶囊）
                let (fill, bd) = {
                    if active {
                        (CR_BRASS, CR_OUTLINE)
                    } else {
                        (CR_SLATE_LIGHT, if p_step == 2 { CR_BRASS } else { CR_OUTLINE })
                    }
                };
                np.rect_border(r, fill, 0.0, bd, 1.0);
            } else {
                // 第 5~6 帧落位：未选中项也画统一高度与宽度的板岩槽盒（不再裸图标漂浮），选中项由黄铜胶囊承载
                if !active {
                    let hov = self.nav_hover_amt[i].x > 0.5;
                    let sr = Rect::new(
                        r.x.round(),
                        (NAV_Y + (NAV_H - NAV_INNER_H) * 0.5).round(),
                        r.w.round(),
                        NAV_INNER_H,
                    );
                    let face = if hov { CR_SLATE_HI } else { CR_SLATE_LIGHT };
                    np.px_box(sr, face, CR_SLATE_HI, CR_SLATE_DK, CR_OUTLINE);
                }
            } }

            if p_step >= 2 {
                let bounce = if p_step >= NAV_PX_MAX {
                    self.nav_bounce[i].x.clamp(-0.38, 1.2)
                } else {
                    0.0
                };
                let reveal_t = (pose.text_lvl as f32 / 4.0).clamp(0.0, 1.0);
                let icon_cx = if pose.block && pose.text_lvl == 0 {
                    r.cx().round()
                } else {
                    lerp(r.cx(), r.cx() - 15.0, reveal_t).round()
                };
                let icon_cy = (r.cy() + pose.icon_hop + (-6.0 * bounce).round()).round();
                // 字号固定 15（仅落位后悬停弹跳按 0.5 像素粒度量化），全程不触发字形重排
                let fs = if closing {
                    if p_step == 4 { 14.0 } else { 12.0 }
                } else { if p_step >= NAV_PX_MAX {
                    (((15.0 * (1.0 + 0.19 * bounce)).clamp(11.5, 20.5)) * 2.0).round() * 0.5
                } else {
                    15.0
                } };
                let icon_col = if active { CR_INK } else { CR_CREAM };
                np.icon(glyph, icon_cx, icon_cy, fs, icon_col);

                // 全部 Tab 常驻文字：固定 max_w、按 8px 像素块揭开，图标+文字成组居中于各自等宽槽
                if pose.text_lvl > 0 {
                    let full_max_w = estimate_text_width(label, 12.5) + 8.0;
                    let clip_w = px_text_clip_w(pose.text_lvl, full_max_w);
                    if clip_w > 1.0 {
                        let lx = (icon_cx + 12.0).round();
                        let col = if active { CR_INK } else { CR_CREAM };
                        np.text_clipped(
                            label,
                            lx,
                            (r.cy() - 10.0).round(),
                            12.5,
                            20.0,
                            active,
                            col,
                            full_max_w,
                            0,
                            [
                                (lx - 3.0).round(),
                                (r.y + 2.0).round(),
                                clip_w.round(),
                                (r.h - 4.0).round(),
                            ],
                        );
                    }
                }

                // 状态小方点（像素方块代替柔边圆点，落位后也保持 4×4 方正感）
                let dot = match pg {
                    Page::Downloads if active_dl => {
                        Some({ CR_COPPER })
                    }
                    Page::Stash if !stash.is_empty() => {
                        Some({ CR_CREAM })
                    }
                    _ => None,
                };
                if let Some(col) = dot {
                    if p_step >= 4 {
                        np.rect(
                            Rect::new((r.x + r.w - 12.0).round(), (r.y + 6.0).round(), 4.0, 4.0),
                            col,
                            0.0,
                        );
                    }
                }

                paint_px_particles(&mut np, self.nav_px_pop[i], icon_cx, icon_cy, true);
            }

            np.hit(r, Action::Nav(pg));
            drop(np);
            if !self.expanded_target || p_step < 4 {
                p.hits.truncate(hlen);
            }
        }
    }

    // ─────────────── 展开态绘制 ───────────────

    fn paint_expanded(
        &self,
        p: &mut Painter,
        panel: Rect,
        page_fit: f32,
        now: f64,
        downloads: &[DownloadItem],
        stash: &[crate::model::StashItem],
        scale: f32,
        media: &MediaSnapshot,
        lyrics: Option<&Lyrics>,
        cover: Option<&CoverData>,
        controls: &ControlsState,
    ) {
        // 底部 Tab 栏由 paint_nav_bar 独立绘制与驱动（随玻璃底部移动、收起时先向中线收拢）
        // ── 页面内容：Q 弹淡入 + 上浮回弹，页面高度增长途中先隐藏避免露出玻璃外 ──
        let raw_pt = self.page_t.x;
        let pt = raw_pt.clamp(0.0, 1.0);
        let page_alpha = page_fit * (0.10 + 0.90 * smoothstep(0.0, 0.88, pt)) * p.alpha;
        if page_alpha <= 0.005 {
            return;
        }
        let page_dy = (1.0 - raw_pt) * 12.0;
        let mut pp = Painter {
            shapes: &mut *p.shapes,
            images: &mut *p.images,
            texts: &mut *p.texts,
            hits: &mut *p.hits,
            scale,
            alpha: page_alpha,
            ox: p.ox,
            oy: p.oy + page_dy,
            hover: p.hover,
            ink_lums: p.ink_lums,
            ink_global_lum: p.ink_global_lum,
        };

        match self.page {
            Page::Home => self.paint_home(&mut pp, panel, now, downloads, media, lyrics, cover),
            Page::Downloads => self.paint_downloads(&mut pp, panel, downloads, now),
            Page::Stash => self.paint_stash(&mut pp, panel, stash),
            Page::Controls => self.paint_controls(&mut pp, panel, controls),
            Page::Settings => self.paint_settings(&mut pp, panel),
        }
    }

fn paint_home(
        &self,
        p: &mut Painter,
        panel: Rect,
        now: f64,
        downloads: &[DownloadItem],
        media: &MediaSnapshot,
        lyrics: Option<&Lyrics>,
        cover: Option<&CoverData>,
    ) {
        let _ = downloads;
        let g = home_grid(panel);
        let hov = self.media_hover.x.clamp(0.0, 1.2);
        let has_media = media.has_session && !media.title.is_empty();

        // ── 左栏：媒体卡（卡片容器 + 封面框 + 标题/歌手 + 单次绘制的刻槽进度条 + 同排三键 |◀ ▶ ▶|）──
        p.card_rect(g.media_card, false, 0.0);
        p.px_raw(
            Rect::new(g.media_card.cx() - 12.0, g.media_card.y + 6.0, 24.0, 3.0),
            CR_BRASS,
        );

        let cs = (72.0 + (2.0 * hov).round() * 2.0).round();
        let ccx = g.media_card.cx().round();
        let ccy = (g.cover_box.cy() - 2.0 * hov.round()).round();
        let cr = Rect::new((ccx - cs * 0.5).round(), (ccy - cs * 0.5).round(), cs, cs);
        p.px_box(cr.inflate(2.0), CR_PARCH_SH, CR_CREAM, CR_PARCH_DK, CR_OUTLINE);
        if has_media && cover.is_some() {
            p.cover(cr, 0.0, 1.0);
        } else {
            p.px_inset(cr, CR_PARCH_SH);
            draw_px_note(p, cr.cx(), cr.cy(), CR_COPPER);
        }

        let raw_title = if has_media {
            media.title.clone()
        } else {
            "未在播放".to_string()
        };
        let title_txt = truncate_to_width(&raw_title, 13.0, g.media_card.w - 22.0);
        p.text(
            title_txt,
            ccx,
            g.media_card.y + 96.0,
            13.0,
            18.0,
            true,
            CR_INK,
            g.media_card.w - 20.0,
            1,
        );
        if has_media && !media.artist.is_empty() {
            let artist_txt = truncate_to_width(&media.artist, 11.0, g.media_card.w - 24.0);
            p.text(
                artist_txt,
                ccx,
                g.media_card.y + 115.0,
                11.0,
                15.0,
                false,
                CR_INK2,
                g.media_card.w - 20.0,
                1,
            );
        }

        let (pos, dur) = if has_media {
            (media.position_at(now), media.duration)
        } else {
            (0.0, 0.0)
        };
        let frac = if dur > 0.0 {
            (pos / dur).clamp(0.0, 1.0) as f32
        } else {
            0.0
        };
        p.px_meter_bar(g.seek_bar, frac, CR_BRASS, CR_BRASS_DEEP);
        if has_media && dur > 0.0 {
            let kx = (g.seek_bar.x + 2.0 + (g.seek_bar.w - 4.0) * frac - 4.0)
                .clamp(g.seek_bar.x, (g.seek_bar.x + g.seek_bar.w) - 8.0);
            let kr = Rect::new(
                (kx / 2.0).round() * 2.0,
                (g.seek_bar.cy() - 7.0).round(),
                8.0,
                14.0,
            );
            p.px_box(kr, CR_BRASS, CR_BRASS_HI, CR_BRASS_DARK, CR_OUTLINE);
        }
        let fmt = |t: f64| {
            let s = t.max(0.0) as u64;
            format!("{:02}:{:02}", s / 60, s % 60)
        };
        let time_y = g.seek_bar.y + 18.0;
        p.text(
            if has_media { fmt(pos) } else { "00:00".to_string() },
            g.seek_bar.x,
            time_y,
            10.5,
            13.0,
            false,
            CR_INK2,
            64.0,
            0,
        );
        p.text(
            if has_media { fmt(dur) } else { "00:00".to_string() },
            (g.seek_bar.x + g.seek_bar.w),
            time_y,
            10.5,
            13.0,
            false,
            CR_INK2,
            64.0,
            2,
        );
        p.hit(g.seek_hit, Action::SeekZone);

        // 三键共享垂直中心线、互不重叠的热区；prev/next 带竖条符号不再与播放键混淆
        let prev_face = if p.hover == Some(Action::MediaPrev) { CR_BRASS_PALE } else { CR_PAPER_LIGHT };
        p.px_box(g.btn_prev, prev_face, CR_CREAM, CR_PARCH_SH, CR_OUTLINE);
        draw_px_skip(p, g.btn_prev.cx(), g.btn_prev.cy(), -1, CR_INK);
        p.hit(g.btn_prev, Action::MediaPrev);

        let play_hov: f32 = if p.hover == Some(Action::MediaPlayPause) { 1.0 } else { 0.0 };
        let pr = 22.0 + (play_hov * 2.0).round();
        let prc = Rect::new(
            (g.btn_play.cx() - pr).round(),
            (g.btn_play.cy() - pr).round(),
            pr * 2.0,
            pr * 2.0,
        );
        let play_fill = if has_media { CR_BRASS } else { CR_PARCH_SH };
        p.px_box(
            prc,
            play_fill,
            if has_media { CR_BRASS_HI } else { CR_CREAM },
            if has_media { CR_BRASS_DARK } else { CR_PARCH_DK },
            CR_OUTLINE,
        );
        if has_media && media.playing {
            draw_px_pause(p, prc.cx(), prc.cy(), CR_INK);
        } else {
            draw_px_play(p, prc.cx(), prc.cy(), CR_INK);
        }
        p.hit(prc, Action::MediaPlayPause);

        let next_face = if p.hover == Some(Action::MediaNext) { CR_BRASS_PALE } else { CR_PAPER_LIGHT };
        p.px_box(g.btn_next, next_face, CR_CREAM, CR_PARCH_SH, CR_OUTLINE);
        draw_px_skip(p, g.btn_next.cx(), g.btn_next.cy(), 1, CR_INK);
        p.hit(g.btn_next, Action::MediaNext);

        // ── 中栏：歌词卡片容器 + 平滑滚动歌词视口 ──
        p.card_rect(g.lyric_card, false, 0.0);

        // ── 右栏：三张同宽同高（136×76）快捷卡纵向等距铺满内容区高度，左图标徽章 + 右标题/状态 ──
        let pin_glyph = if self.pinned { "\u{E718}" } else { "\u{E77A}" };
        quick_action_card(
            p,
            g.quick[0],
            pin_glyph,
            "保持展开",
            if self.pinned { "已开启" } else { "已关闭" },
            Action::TogglePin,
            Some(self.pinned),
        );
        quick_action_card(
            p,
            g.quick[1],
            "\u{E80F}",
            "回原点",
            "收起回原位",
            Action::GoHome,
            None,
        );
        quick_action_card(
            p,
            g.quick[2],
            "\u{E753}",
            "天气动效",
            if self.weather_fx_enabled { "已开启" } else { "已关闭" },
            Action::ToggleWeatherFx,
            Some(self.weather_fx_enabled),
        );

        self.paint_home_lyrics(p, now, media, lyrics, g.lyric_view);
    }

    fn paint_home_lyrics(
        &self,
        p: &mut Painter,
        now: f64,
        media: &MediaSnapshot,
        lyrics: Option<&Lyrics>,
        view: Rect,
    ) {

        let cx = view.cx();
        let has_media = media.has_session && !media.title.is_empty();
        let usable = if has_media && !self.home_lyr_rows.is_empty() {
            lyrics.filter(|l| !l.lines.is_empty())
        } else {
            None
        };

        let Some(l) = usable else {
            let badge = Rect::new(
                (cx - 24.0).round(),
                (view.cy() - 42.0).round(),
                48.0,
                48.0,
            );
            p.px_box(badge, CR_PARCH_SH, CR_CREAM, CR_PARCH_DK, CR_OUTLINE);
            draw_px_note(p, cx, badge.cy() + 1.0, CR_COPPER);
            p.text(
                if has_media { "暂无歌词" } else { "等待播放" },
                cx,
                (view.cy() + 16.0).round(),
                12.0,
                18.0,
                false,
                CR_INK2,
                view.w - 16.0,
                1,
            );
            return;
        };

        let rows = &self.home_lyr_rows;
        let (idx, _, _) = l.at(media.position_at(now));
        let has_active = idx >= 0;
        let active = if has_active {
            (idx as usize).min(rows.len() - 1)
        } else {
            0
        };
        let anchor = view.y + view.h * HOME_LYRIC_ANCHOR_FRAC;
        let base_y = anchor - self.home_lyr_scroll.x;
        let clip = [view.x, view.y, view.w, view.h];
        let (cur_col, trans_col, dim_col) = {
            (CR_INK, CR_INK2, CR_INK3)
        };

        for (i, row) in rows.iter().enumerate() {
            let row_y = base_y + row.top;
            if row_y > view.y + view.h + 12.0 || row_y + row.height < view.y - 12.0 {
                continue;
            }
            let d_idx = (i as i32 - active as i32).abs();
            let is_current = has_active && i == active;
            let row_center = base_y + row.center;
            let top_fade = smoothstep(view.y, view.y + 30.0, row_center);
            let bot_fade = 1.0 - smoothstep(view.y + view.h - 34.0, view.y + view.h + 6.0, row_center);
            let edge_fade = top_fade.min(bot_fade).clamp(0.0, 1.0);
            if edge_fade <= 0.02 {
                continue;
            }
            let role = if !has_active {
                0.72
            } else { if is_current {
                1.0
            } else {
                match d_idx {
                    1 => 0.56,
                    2 => 0.30,
                    _ => 0.15,
                }
            } };
            let a = (role * edge_fade).clamp(0.0, 1.0);
            let orig_col = if is_current { cur_col } else { dim_col };
            let orig_alpha = (255.0 * a).round().clamp(0.0, 255.0) as u8;
            for (li, line) in row.orig.iter().enumerate() {
                let ly = row_y + li as f32 * HOME_LYRIC_LINE_H;
                p.text_clipped(
                    line,
                    cx,
                    ly,
                    HOME_LYRIC_FONT,
                    HOME_LYRIC_LINE_H,
                    is_current,
                    with_a(orig_col, orig_alpha),
                    HOME_LYRIC_TEXT_W,
                    1,
                    clip,
                );
            }
            if !row.trans.is_empty() {
                let ty = row_y + row.orig.len() as f32 * HOME_LYRIC_LINE_H + HOME_LYRIC_TRANS_GAP;
                let tr_a = if is_current { 0.86 * edge_fade } else { a * 0.78 };
                let tr_alpha = (255.0 * tr_a).round().clamp(0.0, 255.0) as u8;
                for (li, line) in row.trans.iter().enumerate() {
                    let ly = ty + li as f32 * HOME_LYRIC_TRANS_LINE_H;
                    p.text_clipped(
                        line,
                        cx,
                        ly,
                        HOME_LYRIC_TRANS_FONT,
                        HOME_LYRIC_TRANS_LINE_H,
                        false,
                        with_a(trans_col, tr_alpha),
                        HOME_LYRIC_TEXT_W,
                        1,
                        clip,
                    );
                }
            }
        }
    }

    fn paint_downloads(&self, p: &mut Painter, panel: Rect, downloads: &[DownloadItem], now: f64) {
        let c = content_rect(panel);
        p.text("下载任务", c.x, c.y, 15.5, 22.0, true, TEXT, 160.0, 0);
        let active_n = downloads.iter().filter(|d| d.active).count();
        let summary = if downloads.is_empty() {
            "暂无任务".to_string()
        } else { if active_n > 0 {
            format!("{} 个进行中 · 共 {} 个", active_n, downloads.len())
        } else {
            format!("共 {} 个", downloads.len())
        } };
        p.text(summary, c.x + c.w, c.y + 3.0, 11.5, 16.0, false, TEXT2, 220.0, 2);

        
        if downloads.is_empty() {
            let icx = c.cx();
            let icy = c.cy() - 12.0;
            {
                p.px_inset(Rect::new(icx - 24.0, icy - 24.0, 48.0, 48.0), CR_PAPER_LIGHT);
                p.icon("\u{E896}", icx, icy, 19.0, CR_COPPER);
            }
            p.text("当前没有下载任务", icx, icy + 32.0, 15.0, 21.0, true, TEXT, 300.0, 1);
            p.text(
                "在浏览器或网盘开始下载后会显示在这里",
                icx,
                icy + 56.0,
                11.5,
                16.0,
                false,
                TEXT3,
                360.0,
                1,
            );
            return;
        }

        let row_h = 44.0;
        let gap = 6.0;
        let max_rows = 4usize;
        let rows_y = c.y + 32.0;
        for (i, d) in downloads.iter().take(max_rows).enumerate() {
            let y = rows_y + i as f32 * (row_h + gap);
            let r = Rect::new(c.x, y, c.w, row_h);
            p.card_rect(r, false, 16.0);
            let frac = if d.total > 0 {
                (d.received as f64 / d.total as f64).clamp(0.0, 1.0) as f32
            } else {
                0.0
            };
            {
                p.rect_border(
                    Rect::new(r.x + 14.0, y + 9.0, 8.0, 8.0),
                    if d.active { CR_BRASS } else { CR_TEAL },
                    0.0,
                    CR_OUTLINE,
                    1.0,
                );
            }
            p.text(&d.name, r.x + 28.0, y + 6.0, 12.5, 18.0, true, TEXT, 320.0, 0);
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
                r.x + r.w - 15.0,
                y + 6.5,
                11.5,
                17.0,
                false,
                if d.active { TEXT2 } else { GREEN },
                240.0,
                2,
            );
            let track_x = r.x + 15.0;
            let track_y = y + 29.0;
            let track_w = r.w - 30.0;
            {
                let tr = Rect::new(track_x, track_y - 2.0, track_w, 8.0);
                if d.active && d.total == 0 {
                    let t = (now * 0.6).fract() as f32;
                    let pos = (0.5 - 0.5 * (t * std::f32::consts::TAU).cos()) * 0.7;
                    p.px_meter_bar(tr, pos, CR_COPPER_LIGHT, CR_COPPER_DARK);
                    let seg_w = (tr.w - 4.0) * 0.3;
                    let fx = tr.x + 2.0 + (tr.w - 4.0 - seg_w) * pos;
                    p.px_raw(Rect::new(fx, tr.y + 2.0, seg_w, 4.0), CR_COPPER_LIGHT);
                } else {
                    let fill = if d.active { frac } else { 1.0 };
                    let col = if d.active { CR_COPPER_LIGHT } else { CR_TEAL };
                    p.px_meter_bar(tr, fill, col, CR_COPPER_DARK);
                }
            }
        }
        if downloads.len() > max_rows {
            p.text(
                format!("还有 {} 个任务…", downloads.len() - max_rows),
                c.x + c.w,
                c.y + c.h - 15.0,
                10.5,
                14.0,
                false,
                TEXT3,
                180.0,
                2,
            );
        }
    }

    fn paint_stash(&self, p: &mut Painter, panel: Rect, stash: &[crate::model::StashItem]) {
        let c = content_rect(panel);
        p.text("暂存架", c.x, c.y, 15.5, 22.0, true, TEXT, 160.0, 0);
        let n_file = stash.iter().filter(|i| i.kind == "file").count();
        let n_text = stash.len() - n_file;
        let summary = if stash.is_empty() {
            "暂无内容".to_string()
        } else {
            format!("{} 个文件 · {} 条文本", n_file, n_text)
        };
        p.text(summary, c.x + c.w, c.y + 3.0, 11.5, 16.0, false, TEXT2, 240.0, 2);

        if stash.is_empty() {
            let icx = c.cx().round();
            let icy = c.cy().round() - 30.0;
            {
                // 像素箱子精灵：紫铜箱体 + 箱盖 + 黄铜箍带 + 中央黄铜锁扣（全 2px 整数块）
                p.rect_border(
                    Rect::new(icx - 24.0, icy - 4.0, 48.0, 28.0),
                    CR_COPPER_LIGHT,
                    0.0,
                    CR_OUTLINE,
                    2.0,
                );
                p.px_raw(Rect::new(icx - 22.0, icy + 20.0, 44.0, 2.0), CR_COPPER_DARK);
                p.rect_border(
                    Rect::new(icx - 26.0, icy - 16.0, 52.0, 10.0),
                    CR_COPPER,
                    0.0,
                    CR_OUTLINE,
                    2.0,
                );
                for bx in [icx - 18.0, icx + 14.0] {
                    p.rect_border(Rect::new(bx, icy - 16.0, 4.0, 40.0), CR_BRASS, 0.0, CR_OUTLINE, 1.0);
                }
                p.rect_border(
                    Rect::new(icx - 5.0, icy - 8.0, 10.0, 12.0),
                    CR_BRASS,
                    0.0,
                    CR_OUTLINE,
                    2.0,
                );
                p.px_raw(Rect::new(icx - 1.0, icy - 3.0, 2.0, 4.0), CR_COPPER_DARK);
            }
            p.text(
                "把文件拖到灵动岛上即可暂存",
                icx,
                icy + 36.0,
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
                icy + 60.0,
                11.5,
                16.0,
                false,
                TEXT3,
                360.0,
                1,
            );
            return;
        }

        let row_h = 44.0;
        let gap = 6.0;
        let max_rows = 4usize;
        let rows_y = c.y + 34.0;
        for (i, it) in stash.iter().take(max_rows).enumerate() {
            let y = rows_y + i as f32 * (row_h + gap);
            let r = Rect::new(c.x, y, c.w, row_h);
            let act = Action::ActivateStash(it.id);
            let hovered = p.hover == Some(act);
            p.card_rect(r, hovered, 16.0);
            let is_file = it.kind == "file";
            let icon_col = if is_file {
                ACCENT_SOFT
            } else {
                [185, 160, 255, 60]
            };
            let badge = Rect::new(r.x + 12.0, y + 8.0, 26.0, 26.0);
            {
                let face = if is_file { CR_BRASS } else { CR_COPPER };
                p.px_box(
                    badge,
                    face,
                    if is_file { CR_BRASS_HI } else { CR_COPPER_LIGHT },
                    if is_file { CR_BRASS_DARK } else { CR_COPPER_DARK },
                    CR_OUTLINE,
                );
            }
            p.text(
                if is_file {
                    if it.is_dir { "夹" } else { "文" }
                } else {
                    "字"
                },
                r.x + 25.0,
                badge.cy() - 8.0,
                11.5,
                16.0,
                true,
                {
                    if is_file { CR_INK } else { CR_CREAM }
                },
                30.0,
                1,
            );
            let name = if is_file {
                it.name.clone()
            } else {
                truncate_chars(&it.text.replace('\n', " "), 38)
            };
            p.text(&name, r.x + 47.0, y + 6.0, 12.5, 18.0, true, TEXT, 460.0, 0);
            let meta = if is_file {
                let kind = if it.is_dir { "文件夹" } else { "文件" };
                match std::fs::metadata(&it.path) {
                    Ok(m) if m.is_file() => format!("{} · {}", kind, format_bytes(m.len() as f64)),
                    _ => kind.to_string(),
                }
            } else {
                "文本".to_string()
            };
            p.text(&meta, r.x + 47.0, y + 24.0, 10.5, 14.0, false, TEXT3, 300.0, 0);
            p.hit(r, act);
            // 删除按钮
            let del = Rect::new(r.x + r.w - 38.0, y + 10.0, 24.0, 24.0);
            let dact = Action::RemoveStash(it.id);
            let dhover = p.hover == Some(dact);
            {
                p.px_box(
                    del,
                    if dhover { CR_COPPER_LIGHT } else { CR_PAPER_LIGHT },
                    CR_CREAM,
                    CR_PARCH_SH,
                    CR_OUTLINE,
                );
                p.icon(
                    "\u{E74D}",
                    del.cx(),
                    del.cy(),
                    10.5,
                    if dhover { CR_CREAM } else { CR_INK },
                );
            }
            p.hit(del, dact);
        }
        if stash.len() > max_rows {
            p.text(
                format!("还有 {} 项…", stash.len() - max_rows),
                c.x + c.w,
                c.y + c.h - 16.0,
                10.5,
                14.0,
                false,
                TEXT3,
                180.0,
                2,
            );
        }
    }

    fn paint_controls(&self, p: &mut Painter, panel: Rect, controls: &ControlsState) {
        if self.node_menu_open {
            self.paint_clash_menu(p, panel, controls);
            return;
        }
        if self.capture_settings_open {
            self.paint_capture_settings(p, panel);
            return;
        }
        let c = content_rect(panel);
        // 内容区顶部页标题，与设置页一致；下方 33px 起始留白避免压住控件。
        p.text("控制", c.x, c.y, 15.5, 22.0, true, TEXT, 120.0, 0);
        // 左侧：音量 / 亮度粗滑块（旧版 iOS 控制中心风格）
        
        let (vol_r, bri_r) = controls_slider_rects_for(true);
        let vol_glyph = if controls.muted {
            "\u{E74F}"
        } else { if controls.volume < 0.34 {
            "\u{E995}"
        } else {
            "\u{E767}"
        } };
        let vol_label = if controls.muted {
            "静音".to_string()
        } else { if controls.audio_ready {
            format!("{:.0}", (controls.volume * 100.0).round())
        } else {
            "不支持".to_string()
        } };
        draw_control_slider(
            p,
            vol_r,
            vol_glyph,
            self.ctrl_vol.x,
            &vol_label,
            controls.audio_ready || controls.muted,
            p.hover == Some(Action::VolumeSlider),
        );
        p.hit(vol_r, Action::VolumeSlider);

        let bri_glyph = "\u{E706}";
        let bri_ready = controls.brightness_ready && controls.brightness.is_some();
        let bri_label = if !controls.brightness_ready {
            "读取中".to_string()
        } else {
            controls
                .brightness
                .map(|v| format!("{:.0}", (v * 100.0).round()))
                .unwrap_or_else(|| "不支持".to_string())
        };
        draw_control_slider(
            p,
            bri_r,
            bri_glyph,
            self.ctrl_bri.x,
            &bri_label,
            bri_ready,
            p.hover == Some(Action::BrightnessSlider),
        );
        p.hit(bri_r, Action::BrightnessSlider);

        // 右侧：2×2 磁贴（WLAN / 蓝牙 / 系统代理 / 捕获设置）+ 第三行开机自启动。
        // 代理未运行时也保留完整 2×2 网格，避免中间空出一行。
        let (wifi_r, bt_r, proxy_r, capture_r, startup_r) = controls_tile_rects_for(true);
        let wifi_sub = if controls.wifi_available {
            if controls.wifi_on {
                if !controls.wifi_ssid.is_empty() {
                    match controls.wifi_signal {
                        Some(sig) => format!("{} · {}%", controls.wifi_ssid, sig),
                        None => controls.wifi_ssid.clone(),
                    }
                } else {
                    "已开启".to_string()
                }
            } else {
                "已关闭".to_string()
            }
        } else {
            "未检测到 · 点击打开设置".to_string()
        };
        draw_control_tile(
            p,
            wifi_r,
            "\u{E701}",
            "WLAN",
            &wifi_sub,
            self.ctrl_wifi.x,
            controls.wifi_available,
            Action::ToggleWifi,
        );
        let bt_sub = if controls.bt_available {
            if controls.bt_on {
                if controls.bt_device.is_empty() {
                    "已开启".to_string()
                } else {
                    controls.bt_device.clone()
                }
            } else {
                "已关闭".to_string()
            }
        } else {
            "未检测到 · 点击打开设置".to_string()
        };
        draw_control_tile(
            p,
            bt_r,
            "\u{E702}",
            "蓝牙",
            &bt_sub,
            self.ctrl_bt.x,
            controls.bt_available,
            Action::ToggleBt,
        );

        // 系统代理：开启时副标题直接显示系统代理地址（如 127.0.0.1:7897），与旧版一致
        let proxy_sub = if controls.sysproxy_on {
            if !controls.clash_srv.is_empty() {
                controls.clash_srv.clone()
            } else {
                "已开启".to_string()
            }
        } else { if controls.clash_running {
            "已关闭".to_string()
        } else {
            "未运行".to_string()
        } };
        draw_control_tile(
            p,
            proxy_r,
            "\u{E774}",
            "系统代理",
            &proxy_sub,
            self.ctrl_proxy.x,
            controls.clash_running || controls.sysproxy_on,
            Action::ToggleSysProxy,
        );
        // 捕获设置：替换原 TUN 模式磁贴，点击进入截图 / 录制 / 输出设置页
        draw_control_tile(
            p,
            capture_r,
            "\u{E722}",
            "捕获设置",
            &crate::capture::capture_summary(&self.capture_cfg),
            0.0,
            true,
            Action::CaptureSettings,
        );

        // 开机自启动：整行磁贴，开启后写入当前用户 Run 键，关闭时移除
        draw_control_tile(
            p,
            startup_r,
            "\u{E7E8}",
            "开机自启动",
            if self.autostart { "已开启" } else { "已关闭" },
            self.ctrl_startup.x,
            true,
            Action::ToggleAutostart,
        );

        // 左侧下方：代理状态卡（客户端 / 实时速率 / 模式分段 / 当前加速地区节点与延迟）
        self.paint_clash_card(p, controls);
    }

    /// 控制页“捕获设置”浮层：替换控制页内容区，分「截图 / 录制 / 滤镜 / 输出」四页；
    /// 面板高度与其他 Tab 一致，每页 4 行，超出内容用右侧滚动条或滚轮翻页。
    fn paint_capture_settings(&self, p: &mut Painter, panel: Rect) {
        
        let c = content_rect(panel);
        let cfg = &self.capture_cfg;

        // 标题 + 四页签 + 关闭
        p.text(
            "捕获设置",
            c.x + 2.0,
            c.y + 3.0,
            15.5,
            22.0,
            true,
            { CR_INK },
            84.0,
            0,
        );
        let (tab_w, tab_h, tab_gap) = (50.0f32, 24.0f32, 4.0f32);
        let mut tx = c.x + 88.0;
        for (i, label) in CAPTURE_TABS.iter().enumerate() {
            let r = Rect::new(tx, c.y + 2.0, tab_w, tab_h);
            let active = self.capture_tab == i as u8;
            let hovered = p.hover == Some(Action::CaptureTab(i as u8));
            {
                let (face, hi, lo, col) = if active {
                    (CR_BRASS, CR_BRASS_HI, CR_BRASS_DARK, CR_INK)
                } else { if hovered {
                    (CR_BRASS_PALE, CR_CREAM, CR_PARCH_DK, CR_INK)
                } else {
                    (CR_PAPER_LIGHT, CR_CREAM, CR_PARCH_SH, CR_INK2)
                } };
                p.px_box(r, face, hi, lo, CR_OUTLINE);
                p.text(*label, r.cx(), (r.cy() - 7.0).round(), 11.5, 14.0, active, col, r.w - 8.0, 1);
            }
            p.hit(r, Action::CaptureTab(i as u8));
            tx += tab_w + tab_gap;
        }
        let close_r = Rect::new(c.x + c.w - 58.0, c.y + 2.0, 58.0, 24.0);
        p.button(close_r, "关闭", Action::CaptureSettingsClose, false);

        // 滚动视口卡片：内容区统一 252 高，头部 32 + 卡片 + 底部提示 26 + 间距 8
        let body = Rect::new(c.x, c.y + 32.0, c.w, (c.h - 32.0 - 8.0 - 26.0).max(140.0));
        p.card_rect(body, false, { 6.0 });
        let inner_x = body.x + 18.0;
        let right = body.x + body.w - 32.0;
        let row_h = 34.0f32;
        let row_gap = 6.0f32;
        let control_h = 28.0f32;

        let tab = self.capture_tab.min(3);
        let max_page = capture_max_page_for(tab);
        let page = self.capture_scroll.min(max_page);
        let first_row = page * CAPTURE_ROWS_PER_PAGE;
        let last_row = (first_row + CAPTURE_ROWS_PER_PAGE).min(capture_tab_row_count(tab));
        let row_y = |i: usize| body.y + 14.0 + i.saturating_sub(first_row) as f32 * (row_h + row_gap);
        let ctrl_y = |i: usize| row_y(i) + 3.0;

        for i in first_row..last_row {
            let ry = row_y(i);
            let cy = ctrl_y(i);
            match (tab, i) {
                (0, 0) => {
                    capture_row_label(p, inner_x, ry, "截图方式");
                    let r = Rect::new(right - 288.0, cy, 288.0, control_h);
                    let idx = match cfg.shot_mode {
                        CaptureMode::Region => 0,
                        CaptureMode::Fullscreen => 1,
                        CaptureMode::Window => 2,
                        CaptureMode::Scroll => 3,
                    };
                    paint_capture_segmented(
                        p,
                        r,
                        &["区域", "全屏", "窗口", "长截图"],
                        idx,
                        &[
                            Action::CaptureShotMode(CaptureMode::Region),
                            Action::CaptureShotMode(CaptureMode::Fullscreen),
                            Action::CaptureShotMode(CaptureMode::Window),
                            Action::CaptureShotMode(CaptureMode::Scroll),
                        ],
                    );
                }
                (0, 1) => {
                    capture_row_label(p, inner_x, ry, "截图延时");
                    let r = Rect::new(right - 252.0, cy, 252.0, control_h);
                    let idx = delay_index(cfg.shot_delay_secs);
                    paint_capture_segmented(
                        p,
                        r,
                        &["关闭", "3 秒", "5 秒", "10 秒"],
                        idx,
                        &[
                            Action::CaptureShotDelay(0),
                            Action::CaptureShotDelay(3),
                            Action::CaptureShotDelay(5),
                            Action::CaptureShotDelay(10),
                        ],
                    );
                }
                (0, 2) => {
                    capture_row_label(p, inner_x, ry, "图片格式");
                    let r = Rect::new(right - 216.0, cy, 216.0, control_h);
                    let idx = match cfg.shot_format {
                        ImageFormat::Png => 0,
                        ImageFormat::Jpeg => 1,
                        ImageFormat::Webp => 2,
                    };
                    paint_capture_segmented(
                        p,
                        r,
                        &["PNG", "JPG", "WebP"],
                        idx,
                        &[
                            Action::CaptureShotFormat(ImageFormat::Png),
                            Action::CaptureShotFormat(ImageFormat::Jpeg),
                            Action::CaptureShotFormat(ImageFormat::Webp),
                        ],
                    );
                }
                (0, 3) => {
                    capture_row_label(p, inner_x, ry, "输出行为");
                    let save_r = Rect::new(right - 104.0, cy, 104.0, control_h);
                    let copy_r = Rect::new(save_r.x - 8.0 - 132.0, cy, 132.0, control_h);
                    paint_capture_toggle(p, copy_r, "复制到剪贴板", cfg.shot_copy, Action::CaptureToggleCopy);
                    paint_capture_toggle(p, save_r, "自动保存", cfg.shot_save, Action::CaptureToggleSave);
                }
                (0, 4) => {
                    capture_row_label(p, inner_x, ry, "标注 / 拼接");
                    let stitch_r = Rect::new(right - 108.0, cy, 108.0, control_h);
                    let annot_r = Rect::new(stitch_r.x - 8.0 - 132.0, cy, 132.0, control_h);
                    paint_capture_toggle(
                        p,
                        annot_r,
                        "截图后标注",
                        cfg.shot_annotate,
                        Action::CaptureToggleAnnotate,
                    );
                    p.button(stitch_r, "拼接截图", Action::StitchImages, false);
                }
                (1, 0) => {
                    capture_row_label(p, inner_x, ry, "声音来源");
                    let mic_r = Rect::new(right - 100.0, cy, 100.0, control_h);
                    let sys_r = Rect::new(mic_r.x - 8.0 - 112.0, cy, 112.0, control_h);
                    paint_capture_toggle(p, sys_r, "系统声音", cfg.rec_system_audio, Action::CaptureToggleRecSys);
                    paint_capture_toggle(p, mic_r, "麦克风", cfg.rec_mic, Action::CaptureToggleRecMic);
                }
                (1, 1) => {
                    capture_row_label(p, inner_x, ry, "打开延时");
                    let r = Rect::new(right - 252.0, cy, 252.0, control_h);
                    let idx = delay_index(cfg.rec_delay_secs);
                    paint_capture_segmented(
                        p,
                        r,
                        &["关闭", "3 秒", "5 秒", "10 秒"],
                        idx,
                        &[
                            Action::CaptureRecDelay(0),
                            Action::CaptureRecDelay(3),
                            Action::CaptureRecDelay(5),
                            Action::CaptureRecDelay(10),
                        ],
                    );
                }
                (1, 2) => {
                    capture_row_label(p, inner_x, ry, "录制格式");
                    let field = Rect::new(right - 262.0, cy, 262.0, control_h);
                    paint_capture_field(p, field, "MP4 · 系统屏幕录制", true);
                }
                (1, 3) => {
                    capture_row_label(p, inner_x, ry, "文件整理");
                    let collect_r = Rect::new(right - 196.0, cy, 196.0, control_h);
                    paint_capture_toggle(
                        p,
                        collect_r,
                        "录制完成后归入目录",
                        cfg.rec_collect,
                        Action::CaptureToggleRecCollect,
                    );
                }
                (2, 0) => {
                    capture_row_label(p, inner_x, ry, "基础滤镜");
                    let r = Rect::new(right - 288.0, cy, 288.0, control_h);
                    let idx = match cfg.shot_filter {
                        CaptureFilter::None => 0,
                        CaptureFilter::Warm => 1,
                        CaptureFilter::Cool => 2,
                        CaptureFilter::Mono => 3,
                        _ => 99,
                    };
                    paint_capture_segmented(
                        p,
                        r,
                        &["原图", "暖调", "冷调", "黑白"],
                        idx,
                        &[
                            Action::CaptureFilter(CaptureFilter::None),
                            Action::CaptureFilter(CaptureFilter::Warm),
                            Action::CaptureFilter(CaptureFilter::Cool),
                            Action::CaptureFilter(CaptureFilter::Mono),
                        ],
                    );
                }
                (2, 1) => {
                    capture_row_label(p, inner_x, ry, "风格滤镜");
                    let r = Rect::new(right - 288.0, cy, 288.0, control_h);
                    let idx = match cfg.shot_filter {
                        CaptureFilter::Film => 0,
                        CaptureFilter::Vintage => 1,
                        CaptureFilter::Vivid => 2,
                        CaptureFilter::Soft => 3,
                        _ => 99,
                    };
                    paint_capture_segmented(
                        p,
                        r,
                        &["胶片", "复古", "鲜艳", "柔和"],
                        idx,
                        &[
                            Action::CaptureFilter(CaptureFilter::Film),
                            Action::CaptureFilter(CaptureFilter::Vintage),
                            Action::CaptureFilter(CaptureFilter::Vivid),
                            Action::CaptureFilter(CaptureFilter::Soft),
                        ],
                    );
                }
                (2, 2) => {
                    capture_row_label(p, inner_x, ry, "滤镜强度");
                    let r = Rect::new(right - 252.0, cy, 252.0, control_h);
                    let idx = match cfg.shot_filter_strength {
                        0..=37 => 0,
                        38..=62 => 1,
                        63..=87 => 2,
                        _ => 3,
                    };
                    paint_capture_segmented(
                        p,
                        r,
                        &["25%", "50%", "75%", "100%"],
                        idx,
                        &[
                            Action::CaptureFilterStrength(25),
                            Action::CaptureFilterStrength(50),
                            Action::CaptureFilterStrength(75),
                            Action::CaptureFilterStrength(100),
                        ],
                    );
                }
                (2, 3) => {
                    capture_row_label(p, inner_x, ry, "暗角");
                    let r = Rect::new(right - 192.0, cy, 192.0, control_h);
                    paint_capture_segmented(
                        p,
                        r,
                        &["关闭", "轻", "中", "强"],
                        cfg.shot_vignette.min(3) as usize,
                        &[
                            Action::CaptureVignette(0),
                            Action::CaptureVignette(1),
                            Action::CaptureVignette(2),
                            Action::CaptureVignette(3),
                        ],
                    );
                }
                (2, 4) => {
                    capture_row_label(p, inner_x, ry, "颗粒");
                    let r = Rect::new(right - 192.0, cy, 192.0, control_h);
                    paint_capture_segmented(
                        p,
                        r,
                        &["关闭", "轻", "中", "强"],
                        cfg.shot_grain.min(3) as usize,
                        &[
                            Action::CaptureGrain(0),
                            Action::CaptureGrain(1),
                            Action::CaptureGrain(2),
                            Action::CaptureGrain(3),
                        ],
                    );
                }
                (2, 5) => {
                    capture_row_label(p, inner_x, ry, "作用范围");
                    let r = Rect::new(right - 288.0, cy, 288.0, control_h);
                    paint_capture_field(p, r, "截图 · 标注 · 长截图 · 拼接", true);
                }
                (3, 0) => {
                    let field_x = inner_x + 100.0;
                    let btn_w = 88.0f32;
                    let field_w = (right - btn_w - 8.0 - field_x).max(120.0);
                    capture_row_label(p, inner_x, ry, "截图目录");
                    let f0 = Rect::new(field_x, cy, field_w, control_h);
                    let shot_path = crate::capture::shot_dir(cfg).display().to_string();
                    paint_capture_field(p, f0, &shot_path, true);
                    let b0 = Rect::new(right - btn_w, cy, btn_w, control_h);
                    p.button(b0, "选择目录", Action::CapturePickShotDir, false);
                }
                (3, 1) => {
                    let field_x = inner_x + 100.0;
                    let btn_w = 88.0f32;
                    let field_w = (right - btn_w - 8.0 - field_x).max(120.0);
                    capture_row_label(p, inner_x, ry, "录制目录");
                    let f1 = Rect::new(field_x, cy, field_w, control_h);
                    let rec_path = crate::capture::rec_dir(cfg).display().to_string();
                    paint_capture_field(p, f1, &rec_path, true);
                    let b1 = Rect::new(right - btn_w, cy, btn_w, control_h);
                    p.button(b1, "选择目录", Action::CapturePickRecDir, false);
                }
                (3, 2) => {
                    capture_row_label(p, inner_x, ry, "快速打开");
                    let open_rec = Rect::new(right - 132.0, cy, 132.0, control_h);
                    let open_shot = Rect::new(open_rec.x - 8.0 - 132.0, cy, 132.0, control_h);
                    p.button(open_shot, "打开截图目录", Action::CaptureOpenShotDir, false);
                    p.button(open_rec, "打开录制目录", Action::CaptureOpenRecDir, false);
                }
                (3, 3) => {
                    let field_x = inner_x + 100.0;
                    capture_row_label(p, inner_x, ry, "最近捕获");
                    let f3 = Rect::new(field_x, cy, (right - field_x).max(120.0), control_h);
                    let status = if self.capture_status.trim().is_empty() {
                        "尚未执行捕获"
                    } else {
                        self.capture_status.trim()
                    };
                    paint_capture_field(p, f3, status, true);
                }
                _ => {}
            }
        }

        // 滚动条：仅在当前页内容超过一屏时出现，点击轨道或滚轮翻页
        if max_page > 0 {
            let pages = max_page + 1;
            let sb = {
                Rect::new(body.x + body.w - 16.0, body.y + 12.0, 8.0, body.h - 24.0)
            };
            {
                p.rect_border(sb, CR_PARCH_SH, 0.0, CR_OUTLINE, 1.0);
            }
            let seg_h = sb.h / pages as f32;
            let thumb_r = Rect::new(
                sb.x,
                sb.y + page as f32 * seg_h + 2.0,
                sb.w,
                (seg_h - 4.0).max(10.0),
            );
            {
                p.px_box(thumb_r, CR_BRASS, CR_BRASS_HI, CR_BRASS_DARK, CR_OUTLINE);
            }
            for pg in 0..pages {
                let hit_r = Rect::new(sb.x - 4.0, sb.y + pg as f32 * seg_h, sb.w + 8.0, seg_h);
                p.hit(hit_r, Action::CaptureScrollPage(pg));
            }
        }

        // 底部提示 + 页码 + 恢复默认
        let footer_y = body.y + body.h + 8.0;
        let hint = if max_page > 0 {
            "滚轮 / 滚动条翻页 · 更改即时生效"
        } else {
            "更改即时生效并写入 config.json"
        };
        p.text(
            hint,
            c.x + 2.0,
            footer_y + 4.0,
            11.0,
            18.0,
            false,
            { CR_INK2 },
            360.0,
            0,
        );
        let reset_r = Rect::new(c.x + c.w - 88.0, footer_y, 88.0, 26.0);
        if max_page > 0 {
            p.text(
                &format!("{}/{}", page + 1, max_page + 1),
                reset_r.x - 8.0,
                footer_y + 5.0,
                10.5,
                16.0,
                false,
                { CR_INK2 },
                42.0,
                2,
            );
        }
        p.button(reset_r, "恢复默认", Action::CaptureResetDefaults, false);
    }

    fn paint_clash_card(&self, p: &mut Painter, controls: &ControlsState) {
        
        let card = controls_card_rect_for(true);
        p.card_rect(card, false, { 6.0 });
        let row1_y = card.y + CTRL_CARD_PAD_Y;
        let open_r = controls_open_rect_for(true);
        let client = if controls.clash_client.is_empty() {
            "代理客户端"
        } else {
            controls.clash_client.as_str()
        };
        p.text(
            client,
            card.x + CTRL_CARD_PAD_L,
            row1_y,
            13.0,
            CTRL_ROW1_H,
            true,
            { CR_INK },
            130.0,
            0,
        );
        let speed = if controls.clash_api {
            format!(
                "↑ {}   ↓ {}",
                fmt_rate(controls.clash_up),
                fmt_rate(controls.clash_down)
            )
        } else { if controls.clash_running {
            "仅系统代理".to_string()
        } else {
            "未运行".to_string()
        } };
        p.text(
            &speed,
            open_r.x - 6.0,
            row1_y,
            11.5,
            CTRL_ROW1_H,
            false,
            { CR_INK2 },
            190.0,
            2,
        );
        // 打开代理客户端（旧版圆形 IconButton ±hover 底）
        {
            let hov = p.hover == Some(Action::ClashOpenApp);
            p.px_box(
                open_r,
                if hov { CR_BRASS_PALE } else { CR_PAPER_LIGHT },
                CR_CREAM,
                CR_PARCH_SH,
                CR_OUTLINE,
            );
            p.icon(
                "\u{E8A7}",
                open_r.cx(),
                open_r.cy(),
                13.0,
                CR_COPPER,
            );
        }
        p.hit(open_r, Action::ClashOpenApp);

        if !controls.clash_api {
            let hint = if controls.clash_running {
                "启动代理后可切换模式与节点"
            } else {
                "点击右上角按钮打开客户端"
            };
            p.text(
                hint,
                card.x + CTRL_CARD_PAD_L,
                row1_y + CTRL_ROW1_H + CTRL_ROW_GAP,
                11.5,
                CTRL_ROW2_H,
                false,
                {
                    with_a(CR_INK3, 200)
                },
                (card.w - CTRL_CARD_PAD_L - CTRL_CARD_PAD_R).max(40.0),
                0,
            );
            return;
        }

        // 第二行左：规则 / 全局 / 直连 分段选择（弹性滑块对齐旧版 Segmented）
        let seg = controls_seg_rect_for(true);
        let seg_w = seg.w / 3.0;
        let sel = match controls.clash_mode.as_str() {
            "global" => 1usize,
            "direct" => 2usize,
            _ => 0usize,
        };
        let pos = self.ctrl_mode.x.clamp(-0.2, 2.2);
        let pill = Rect::new(
            seg.x + seg_w * pos + 2.0,
            seg.y + 2.0,
            seg_w - 4.0,
            seg.h - 4.0,
        );
        {
            p.px_inset(seg, CR_PARCH_SH);
            let pill_px = Rect::new(
                (pill.x * 0.5).round() * 2.0,
                pill.y,
                pill.w,
                pill.h.max(10.0),
            );
            p.px_box(pill_px, CR_COPPER_LIGHT, CR_COPPER, CR_COPPER_DARK, CR_OUTLINE);
        }
        let modes = ["规则", "全局", "直连"];
        for (i, label) in modes.iter().enumerate() {
            let r = Rect::new(seg.x + seg_w * i as f32, seg.y, seg_w, seg.h);
            let active = i == sel;
            let col = {
                if active { CR_CREAM } else { CR_INK }
            };
            p.text(
                *label,
                r.cx(),
                seg.y,
                12.0,
                seg.h,
                active,
                col,
                seg_w - 6.0,
                1,
            );
            p.hit(r, Action::ClashMode(i as u8));
        }

        // 第二行右：当前节点胶囊（地区 / 节点名 + 延迟）
        let node_r = controls_node_rect_for(true, controls);
        let node_hover = p.hover == Some(Action::ClashNodeMenu);
        {
            p.px_box(
                node_r,
                if node_hover { CR_BRASS_PALE } else { CR_PAPER_LIGHT },
                CR_CREAM,
                CR_PARCH_SH,
                CR_OUTLINE,
            );
        }
        p.icon(
            "\u{E774}",
            node_r.x + 21.0,
            node_r.cy(),
            13.0,
            { CR_COPPER },
        );
        // 节点名 + 延迟：宽度不足时自动脱掉「2x专线-」这类前缀，始终保留地区与延迟
        let full = short_node(&controls.clash_node);
        let region = full.split_once('-').map(|(_, r)| r).unwrap_or(full.as_str());
        let delay_txt = controls.clash_delay.map(|ms| format!("{ms}ms"));
        let has_delay = delay_txt.is_some();
        let avail = (node_r.w - 44.0).max(16.0);
        let delay_w = delay_txt
            .as_deref()
            .map(|d| estimate_text_width(d, 11.5))
            .unwrap_or(0.0);
        let name_budget = if has_delay {
            (avail - delay_w - 6.0).max(20.0)
        } else {
            avail
        };
        let budget = name_budget.max(12.0);
        let fit_ellipsis = |txt: &str| -> String {
            if estimate_text_width(txt, 12.5) <= budget {
                return txt.to_string();
            }
            let mut acc = String::new();
            for ch in txt.chars() {
                let mut cand = acc.clone();
                cand.push(ch);
                cand.push('…');
                if estimate_text_width(&cand, 12.5) > budget {
                    break;
                }
                acc.push(ch);
            }
            acc.push('…');
            acc
        };
        let shown = if estimate_text_width(&full, 12.5) <= budget {
            full.clone()
        } else { if estimate_text_width(region, 12.5) <= budget {
            region.to_string()
        } else {
            fit_ellipsis(region)
        } };
        p.text(
            shown,
            node_r.x + 33.0,
            node_r.y,
            12.5,
            node_r.h,
            false,
            { CR_INK },
            name_budget,
            0,
        );
        if let Some(d) = delay_txt {
            p.text(
                d,
                node_r.x + node_r.w - 10.0,
                node_r.y,
                11.5,
                node_r.h,
                false,
                { CR_COPPER },
                delay_w + 2.0,
                2,
            );
        }
        p.hit(node_r, Action::ClashNodeMenu);
    }

    /// 节点选择内嵌面板：直接替换控制页内容区（与「捕获设置」同一 616×252 网格），
    /// 不超出车票主边框，因此鼠标从列表任何位置移动都不会离开灵动岛悬停判定区。
    fn paint_clash_menu(&self, p: &mut Painter, panel: Rect, controls: &ControlsState) {
        let total = controls.clash_nodes.len().min(60);
        if total == 0 {
            return;
        }
        let c = content_rect(panel);
        p.text("选择节点", c.x, c.y, 15.5, 22.0, true, CR_INK, 110.0, 0);
        p.text(
            format!("共 {} 个节点", total),
            c.x + 88.0,
            c.y + 4.0,
            11.0,
            16.0,
            false,
            CR_INK2,
            120.0,
            0,
        );
        let close_r = Rect::new(c.x + c.w - 58.0, c.y + 2.0, 58.0, 24.0);
        let delay_r = Rect::new(close_r.x - 8.0 - 88.0, c.y + 2.0, 88.0, 24.0);
        p.button(delay_r, "测试延迟", Action::ClashTestDelay, false);
        p.button(close_r, "关闭", Action::ClashMenuClose, false);

        // 主体卡片：与捕获设置完全相同的高度（252 - 32 - 8 - 26 = 186）
        let body = Rect::new(c.x, c.y + 32.0, c.w, (c.h - 32.0 - 8.0 - 26.0).max(140.0));
        p.card_rect(body, false, { 0.0 });

        let max_scroll = total.saturating_sub(CLASH_MENU_ROWS);
        let scroll = self.node_menu_scroll.min(max_scroll);
        let rows = total.min(CLASH_MENU_ROWS);
        let row_x = body.x + 12.0;
        let row_w = body.w - 40.0;
        for r in 0..rows {
            let idx = scroll + r;
            let Some(name) = controls.clash_nodes.get(idx) else {
                break;
            };
            let rr = Rect::new(
                row_x,
                body.y + 8.0 + r as f32 * CLASH_MENU_ROW_STEP + 1.0,
                row_w,
                CLASH_MENU_ROW_STEP - 3.0,
            );
            let act = Action::ClashPickNode(idx);
            let is_cur = *name == controls.clash_node;
            let hovered = p.hover == Some(act);
            if is_cur {
                p.px_box(rr, CR_BRASS_PALE, CR_CREAM, CR_PARCH_DK, CR_OUTLINE);
                p.rect(Rect::new(rr.x, rr.y, 3.0, rr.h), CR_COPPER, 0.0);
            } else if hovered {
                p.px_box(rr, CR_PAPER_LIGHT, CR_CREAM, CR_PARCH_SH, CR_COPPER);
            } else {
                p.rect_border(rr, CR_PAPER_LIGHT, 0.0, with_a(CR_COPPER, 95), 1.0);
            }

            if is_cur {
                p.icon(
                    "\u{E73E}",
                    rr.x + 15.0,
                    rr.cy(),
                    12.0,
                    { CR_COPPER },
                );
            }
            // 单行文字严格限制在 max_w 内，防止 cosmic-text 折行叠到下一行
            let max_label_w = (rr.w - 44.0).max(40.0);
            let mut chars: Vec<char> = short_node(name).chars().collect();
            while chars.len() > 4 {
                let cur: String = chars.iter().collect();
                if estimate_text_width(&cur, 12.0) <= max_label_w {
                    break;
                }
                chars.pop();
            }
            let label: String = chars.into_iter().collect();
            p.text(
                label,
                rr.x + 28.0,
                rr.y,
                12.0,
                rr.h,
                is_cur || hovered,
                CR_INK,
                max_label_w,
                0,
            );
            p.hit(rr, act);
        }

        if max_scroll > 0 {
            let sb = Rect::new(body.x + body.w - 16.0, body.y + 10.0, 8.0, body.h - 20.0);
            p.rect_border(sb, CR_PARCH_SH, 0.0, CR_OUTLINE, 1.0);
            let thumb_h = (sb.h * rows as f32 / total as f32).max(20.0);
            let thumb_y = sb.y + (sb.h - thumb_h) * (scroll as f32 / max_scroll.max(1) as f32);
            p.px_box(
                Rect::new(sb.x, thumb_y, sb.w, thumb_h),
                CR_BRASS,
                CR_BRASS_HI,
                CR_BRASS_DARK,
                CR_OUTLINE,
            );
        }

        // 底部提示与范围（与捕获设置底部提示同一行）
        let footer_y = body.y + body.h + 8.0;
        let hint = if max_scroll > 0 {
            "滚轮翻页 · 点击节点立即切换"
        } else {
            "点击节点立即切换 · 点关闭或 Tab 收起列表"
        };
        p.text(hint, c.x + 2.0, footer_y + 5.0, 11.0, 18.0, false, CR_INK2, c.w - 160.0, 0);
        let range_txt = if max_scroll > 0 {
            let end = (scroll + rows).min(total);
            format!("{}-{} / {}", scroll + 1, end, total)
        } else {
            format!("共 {} 项", total)
        };
        p.text(
            range_txt,
            c.x + c.w - 2.0,
            footer_y + 6.0,
            11.0,
            16.0,
            false,
            CR_INK2,
            140.0,
            2,
        );
    }

    fn paint_settings(&self, p: &mut Painter, panel: Rect) {
        let c = content_rect(panel);
        p.text("设置", c.x, c.y, 15.5, 22.0, true, TEXT, 120.0, 0);
        p.text(
            "Rust 原生版 · wgpu",
            c.x + c.w,
            c.y + 3.0,
            11.0,
            15.0,
            false,
            TEXT3,
            220.0,
            2,
        );

        let mut rows: Vec<(&str, &str, &str, Action, bool)> = Vec::new();
        rows.push((
            "展开方式",
            if self.pinned {
                "当前：常驻展开"
            } else {
                "当前：悬停展开，移开 0.3 秒后收起"
            },
            if self.pinned { "切换为悬停" } else { "切换为常驻" },
            Action::TogglePin,
            self.pinned,
        ));
        rows.push((
            "吸附到这条边中间",
            "把灵动岛平滑吸到当前贴靠边缘的正中间",
            "吸附居中",
            Action::SnapEdgeCenter,
            false,
        ));
        rows.push((
            "检查更新",
            if self.update_status.is_empty() {
                "从 GitHub 获取最新版本并自动安装"
            } else {
                self.update_status.as_str()
            },
            if self.update_busy { "正在更新…" } else { "检查更新并获取" },
            Action::CheckUpdate,
            self.update_busy,
        ));
        rows.push((
            "数据与暂存",
            "config.json / stash.json 所在目录",
            "打开目录",
            Action::OpenDataDir,
            false,
        ));

        let start_y = c.y + 34.0;
        let gap = 6.0;
        let n = rows.len() as f32;
        // 主题切换只在主页提供；设置页保持 4 项，按剩余高度自适应行高
        let row_h = (((c.h - 34.0 - gap * (n - 1.0)) / n).clamp(36.0, 48.0)).min(48.0);
        let compact_row = row_h < 44.0;
        for (i, (title, desc, btn, act, on)) in rows.iter().enumerate() {
            let r = Rect::new(c.x, start_y + i as f32 * (row_h + gap), c.w, row_h);
            p.card_rect(r, false, 18.0);
            let title_y = r.y + if compact_row { 3.0 } else { 6.0 };
            let desc_y = r.y + if compact_row { 20.5 } else { 25.0 };
            p.text(*title, r.x + 18.0, title_y, 12.5, 17.0, true, TEXT, 260.0, 0);
            p.text(*desc, r.x + 18.0, desc_y, 10.5, 14.0, false, TEXT3, 400.0, 0);
            let btn_h = if compact_row { 25.0 } else { 28.0 };
            let br = Rect::new(
                r.x + r.w - 128.0,
                r.cy() - btn_h * 0.5,
                112.0,
                btn_h,
            );
            p.button(br, btn, *act, *on);
        }
    }
}


fn draw_control_slider(
    p: &mut Painter,
    r: Rect,
    glyph: &str,
    shown: f32,
    label: &str,
    available: bool,
    hovered: bool,
) {
    let v = shown.clamp(0.0, 1.0);
    
    {
        // 像素分段能量槽：20 格方块电平表（紫铜填充块带黄铜亮顶 + 羊皮纸暗槽空格），2px 整格硬边
        p.px_inset(r, CR_PAPER);
        let n_seg = 20usize;
        let inner_w = (r.w - 12.0).max(20.0);
        let slot_w = inner_w / n_seg as f32;
        let lit = if available {
            (v * n_seg as f32).round() as usize
        } else {
            0
        }
        .min(n_seg);
        for i in 0..n_seg {
            let bx = ((r.x + 6.0 + i as f32 * slot_w) * 0.5).round() * 2.0;
            let next_bx = ((r.x + 6.0 + (i + 1) as f32 * slot_w) * 0.5).round() * 2.0;
            let bw = ((next_bx - bx) - 2.0).max(2.0);
            let by = (r.y + 5.0).round();
            let bh = ((r.h - 10.0) / 2.0).round() * 2.0;
            if i < lit {
                p.px_raw(Rect::new(bx, by, bw, bh), CR_COPPER_LIGHT);
                p.px_raw(Rect::new(bx, by, bw, 2.0), if hovered { CR_BRASS_HI } else { CR_BRASS });
            } else {
                p.px_raw(Rect::new(bx, by, bw, bh), CR_PARCH_SH);
            }
        }
        let lit_right = if lit > 0 {
            let last_bx = ((r.x + 6.0 + (lit - 1) as f32 * slot_w) * 0.5).round() * 2.0;
            last_bx + slot_w
        } else {
            r.x
        };
        let icon_cx = r.x + r.h * 0.55;
        let on_fill = lit_right >= icon_cx + 5.0;
        let icon_col = if !available {
            CR_INK2
        } else { if on_fill {
            CR_CREAM
        } else {
            CR_INK
        } };
        p.icon(glyph, icon_cx, r.cy(), 15.0, icon_col);
        let label_col = if !available {
            CR_INK2
        } else { if v > 0.9 {
            CR_CREAM
        } else {
            CR_INK
        } };
        p.text(
            label,
            r.x + r.w - 13.0,
            (r.cy() - 8.0).round(),
            11.5,
            16.0,
            true,
            label_col,
            90.0,
            2,
        );
        return;
    }
    let track = if hovered {
        [255, 255, 255, 50]
    } else {
        TRACK
    };
    p.rect(r, track, r.h * 0.5);
    let mut fill_right = r.x;
    if v > 0.001 && available {
        let fw = (r.w * v).max(r.h).min(r.w);
        fill_right = r.x + fw;
        p.rect(
            Rect::new(r.x, r.y, fw, r.h),
            [245, 250, 255, 240],
            r.h * 0.5,
        );
    }
    // 图标：被白色填充盖住时改用深色，否则用半透明白
    let icon_cx = r.x + r.h * 0.55;
    let on_fill = fill_right >= icon_cx + 5.0;
    let icon_col = if on_fill {
        [28, 30, 36, 235]
    } else { if available {
        [246, 250, 255, 217]
    } else {
        [246, 250, 255, 128]
    } };
    p.icon(glyph, icon_cx, r.cy(), 15.0, icon_col);

    // 右侧数值 / 状态标签
    let label_col = if !available {
        [246, 250, 255, 120]
    } else { if v > 0.9 {
        [28, 30, 36, 190]
    } else {
        TEXT2
    } };
    p.text(
        label,
        r.x + r.w - 15.0,
        r.y + (r.h - 16.0) * 0.5 - 0.5,
        11.5,
        16.0,
        true,
        label_col,
        90.0,
        2,
    );
}

fn delay_index(secs: u8) -> usize {
    match crate::model::normalize_delay(secs) {
        0 => 0,
        3 => 1,
        5 => 2,
        _ => 3,
    }
}

const CAPTURE_TABS: [&str; 4] = ["截图", "录制", "滤镜", "输出"];
/// 捕获设置每页显示 4 行，超出部分通过右侧滚动条 / 滚轮翻页。
const CAPTURE_ROWS_PER_PAGE: usize = 4;

fn capture_tab_row_count(tab: u8) -> usize {
    match tab.min(3) {
        0 => 5,
        1 => 4,
        2 => 6,
        _ => 4,
    }
}

fn capture_max_page_for(tab: u8) -> usize {
    capture_tab_row_count(tab)
        .saturating_sub(1)
        .div_euclid(CAPTURE_ROWS_PER_PAGE)
}

fn capture_row_label(p: &mut Painter, x: f32, y: f32, label: &str) {
    
    p.text(
        label,
        x,
        y + 7.5,
        12.5,
        19.0,
        true,
        { CR_INK },
        120.0,
        0,
    );
}

fn paint_capture_segmented(
    p: &mut Painter,
    r: Rect,
    items: &[&str],
    selected: usize,
    actions: &[Action],
) {
    
    if items.is_empty() {
        return;
    }
    let n = items.len();
    let seg_w = r.w / n as f32;
    {
        p.px_inset(r, CR_PARCH_SH);
    }
    for (i, label) in items.iter().enumerate() {
        let seg = Rect::new(r.x + i as f32 * seg_w, r.y, seg_w, r.h);
        let action = actions.get(i).copied();
        let hovered = action.map(|a| p.hover == Some(a)).unwrap_or(false);
        let active = i == selected;
        {
            let inner = Rect::new(seg.x + 2.0, seg.y + 2.0, (seg.w - 4.0).max(4.0), (seg.h - 4.0).max(4.0));
            if active {
                p.px_box(inner, CR_BRASS, CR_BRASS_HI, CR_BRASS_DARK, CR_OUTLINE);
            } else { if hovered {
                p.px_oct(inner, 2.0, CR_PAPER_LIGHT);
            } }
            p.text(
                *label,
                seg.cx(),
                (seg.cy() - 7.5).round(),
                11.5,
                15.0,
                active,
                if active {
                    CR_INK
                } else { if hovered {
                    CR_INK
                } else {
                    CR_INK2
                } },
                (seg.w - 10.0).max(8.0),
                1,
            );
        }
        if let Some(a) = action {
            p.hit(seg, a);
        }
    }
}

fn paint_capture_toggle(p: &mut Painter, r: Rect, label: &str, on: bool, action: Action) {
    
    let hovered = p.hover == Some(action);
    {
        let (face, hi, lo, txt) = if on {
            (CR_BRASS_PALE, CR_CREAM, CR_PARCH_DK, CR_INK)
        } else { if hovered {
            (CR_CREAM, CR_CREAM, CR_PARCH_DK, CR_INK)
        } else {
            (CR_PAPER_LIGHT, CR_CREAM, CR_PARCH_SH, CR_INK2)
        } };
        p.px_box(r, face, hi, lo, CR_OUTLINE);
        // 像素复选方框：外黑框 + 奶油底 + 选中时 5 格像素勾（高对比、一眼可辨）
        let bx = (r.x + 8.0).round();
        let by = (r.cy() - 7.0).round();
        let box_r = Rect::new(bx, by, 14.0, 14.0);
        p.px_oct(box_r, 2.0, CR_OUTLINE);
        p.px_raw(Rect::new(bx + 2.0, by + 2.0, 10.0, 10.0), CR_CREAM);
        if on {
            for (dx, dy) in [(2.0, 4.0), (4.0, 6.0), (6.0, 8.0), (8.0, 6.0), (10.0, 4.0)] {
                p.px_raw(Rect::new(bx + dx, by + dy, 2.0, 2.0), CR_INK);
            }
        }
        p.text(
            label,
            r.x + 28.0,
            (r.cy() - 7.5).round(),
            11.5,
            15.0,
            on,
            txt,
            (r.w - 34.0).max(12.0),
            0,
        );
    }
    p.hit(r, action);
}

fn paint_capture_field(p: &mut Painter, r: Rect, text: &str, create: bool) {
    {
        p.px_inset(r, CR_PAPER_LIGHT);
    }
    let max_w = (r.w - 18.0).max(12.0);
    let shown = truncate_to_width(text, 11.0, max_w);
    p.text(
        shown,
        r.x + 9.0,
        { (r.cy() - 7.5).round() },
        11.0,
        15.0,
        false,
        { CR_INK },
        max_w,
        0,
    );
}

fn draw_control_tile(
    p: &mut Painter,
    r: Rect,
    glyph: &str,
    title: &str,
    sub: &str,
    on_spring: f32,
    enabled: bool,
    action: Action,
) {
    let hovered = p.hover == Some(action);
    
    {
        p.px_card(r, hovered);
        // 方形像素图标徽章（开启=紫铜面奶油图标；关闭=羊皮纸面炭墨图标）+ 右上角像素状态方灯
        let d = 26.0;
        let circle = Rect::new(r.x + 10.0, r.y + 7.0, d, d);
        let t = on_spring.clamp(0.0, 1.0);
        let on = t > 0.5;
        p.px_box(
            circle,
            if on { CR_COPPER } else { CR_PARCH_SH },
            if on { CR_COPPER_LIGHT } else { CR_CREAM },
            if on { CR_COPPER_DARK } else { CR_PARCH_DK },
            CR_OUTLINE,
        );
        p.icon(
            glyph,
            circle.cx(),
            circle.cy(),
            13.5,
            if on {
                CR_CREAM
            } else { if enabled {
                CR_INK
            } else {
                CR_INK2
            } },
        );
        let show_led = action != Action::CaptureSettings && r.w >= 100.0;
        if show_led {
            p.rect_border(
                Rect::new(r.x + r.w - 16.0, r.y + 8.0, 8.0, 8.0),
                if on { CR_BRASS } else { CR_STEEL },
                0.0,
                CR_OUTLINE,
                1.0,
            );
        }
        let tx = circle.x + circle.w + 8.0;
        let tw = (r.x + r.w - 7.0 - if show_led { 13.0 } else { 0.0 } - tx).max(20.0);
        let a: u8 = if enabled { 255 } else { 170 };
        p.text(
            title,
            tx,
            r.y + 8.5,
            12.5,
            17.0,
            true,
            with_a(CR_INK, a),
            tw,
            0,
        );
        let sub_w = (r.w - 20.0).max(24.0);
        let sub_size: f32 = if estimate_text_width(sub, 11.0) > sub_w { 10.0 } else { 11.0 };
        let sub_txt = if estimate_text_width(sub, sub_size) > sub_w {
            truncate_to_width(sub, sub_size, sub_w)
        } else {
            sub.to_string()
        };
        p.text(
            &sub_txt,
            r.x + 10.0,
            r.y + 33.0,
            sub_size,
            15.0,
            false,
            with_a(CR_INK2, a),
            sub_w,
            0,
        );
        p.hit(r, action);
        return;
    }
    p.rect(
        r,
        if hovered { CARD_HOVER } else { CARD },
        16.0,
    );
    let d = 26.0;
    let circle = Rect::new(r.x + 9.0, r.y + 4.0, d, d);
    let t = on_spring.clamp(0.0, 1.0);
    // 圆底颜色从轨道白 40 过渡到强调蓝 #79d8ff
    let col = [
        (255.0 + (121.0 - 255.0) * t).round() as u8,
        (255.0 + (216.0 - 255.0) * t).round() as u8,
        (255.0 + (255.0 - 255.0) * t).round() as u8,
        (40.0 + (255.0 - 40.0) * t).round() as u8,
    ];
    p.rect(circle, col, d * 0.5);
    p.icon(
        glyph,
        circle.cx(),
        circle.cy(),
        13.5,
        if t > 0.5 {
            DARK
        } else {
            [246, 250, 255, 217]
        },
    );
    let tx = circle.x + circle.w + 8.0;
    let tw = (r.x + r.w - 7.0 - tx).max(20.0);
    let a = if enabled { 1.0 } else { 0.45 };
    p.text(
        title,
        tx,
        r.y + 7.0,
        12.5,
        17.0,
        true,
        [TEXT[0], TEXT[1], TEXT[2], (255.0 * a) as u8],
        tw,
        0,
    );
    let sub_w = (r.w - 20.0).max(24.0);
    let sub_size = if estimate_text_width(sub, 11.0) > sub_w { 10.0 } else { 11.0 };
    let sub_txt = if estimate_text_width(sub, sub_size) > sub_w {
        truncate_to_width(sub, sub_size, sub_w)
    } else {
        sub.to_string()
    };
    p.text(
        &sub_txt,
        r.x + 10.0,
        r.y + 30.5,
        sub_size,
        15.0,
        false,
        [TEXT[0], TEXT[1], TEXT[2], (189.0 * a) as u8],
        sub_w,
        0,
    );
    p.hit(r, action);
}

/// 播放三角：9 行 2px 像素条，x_base 为竖直底边；dir=1 尖朝右，dir=-1 尖朝左。
fn draw_px_tri(p: &mut Painter, x_base: f32, cy: f32, dir: i32, color: [u8; 4]) {
    let widths = [2.0f32, 4.0, 6.0, 8.0, 10.0, 8.0, 6.0, 4.0, 2.0];
    let xb = x_base.round();
    let cy = cy.round();
    for (i, ww) in widths.iter().enumerate() {
        let y = cy - 9.0 + i as f32 * 2.0;
        let x = if dir >= 0 { xb } else { xb - *ww };
        p.px_raw(Rect::new(x, y, *ww, 2.0), color);
    }
}

fn draw_px_play(p: &mut Painter, cx: f32, cy: f32, color: [u8; 4]) {
    draw_px_tri(p, (cx - 4.0).round(), cy.round(), 1, color);
}

fn draw_px_pause(p: &mut Painter, cx: f32, cy: f32, color: [u8; 4]) {
    let cx = cx.round();
    let cy = cy.round();
    p.px_raw(Rect::new(cx - 6.0, cy - 8.0, 4.0, 16.0), color);
    p.px_raw(Rect::new(cx + 2.0, cy - 8.0, 4.0, 16.0), color);
}

/// 上一首 |◀（dir<0）/ 下一首 ▶|（dir>0）：三角 + 竖条，整体视觉外框严格居中于 cx。
fn draw_px_skip(p: &mut Painter, cx: f32, cy: f32, dir: i32, color: [u8; 4]) {
    let cx = cx.round();
    let cy = cy.round();
    if dir < 0 {
        p.px_raw(Rect::new(cx - 7.0, cy - 7.0, 2.0, 14.0), color);
        draw_px_tri(p, cx + 7.0, cy, -1, color);
    } else {
        draw_px_tri(p, cx - 7.0, cy, 1, color);
        p.px_raw(Rect::new(cx + 5.0, cy - 7.0, 2.0, 14.0), color);
    }
}

/// 像素八分音符占位图（纯整数硬边矩形，不依赖字体字形）。
fn draw_px_note(p: &mut Painter, cx: f32, cy: f32, color: [u8; 4]) {
    let cx = cx.round();
    let cy = cy.round();
    p.px_raw(Rect::new(cx - 10.0, cy + 4.0, 12.0, 8.0), color);
    p.px_raw(Rect::new(cx - 8.0, cy + 2.0, 8.0, 12.0), color);
    p.px_raw(Rect::new(cx - 2.0, cy - 14.0, 4.0, 20.0), color);
    p.px_raw(Rect::new(cx + 2.0, cy - 14.0, 8.0, 4.0), color);
    p.px_raw(Rect::new(cx + 6.0, cy - 10.0, 4.0, 6.0), color);
}

/// 主页右栏快捷卡：136×76 统一规格，左 36×36 图标徽章（开=紫铜底奶油图标）+ 右标题/状态两行。
fn quick_action_card(
    p: &mut Painter,
    r: Rect,
    glyph: &str,
    title: &str,
    status: &str,
    action: Action,
    on: Option<bool>,
) {
    let hovered = p.hover == Some(action);
    p.card_rect(r, hovered, 0.0);
    let active_on = on == Some(true);
    let b = Rect::new((r.x + 12.0).round(), (r.cy() - 18.0).round(), 36.0, 36.0);
    if active_on {
        p.px_box(b, CR_COPPER, CR_COPPER_LIGHT, CR_COPPER_DARK, CR_OUTLINE);
    } else {
        p.px_box(b, CR_PARCH_SH, CR_CREAM, CR_PARCH_DK, CR_OUTLINE);
    }
    let icon_col = if active_on { CR_CREAM } else { CR_INK };
    p.icon(glyph, (b.cx()).round(), (b.cy()).round(), 18.0, icon_col);

    let tx = ((b.x + b.w) + 12.0).round();
    let max_w = (((r.x + r.w) - 8.0) - tx).max(40.0);
    let title_s = truncate_to_width(title, 12.0, max_w - 2.0);
    let status_s = truncate_to_width(status, 10.5, max_w - 2.0);
    p.text(title_s, tx, (r.y + 22.0).round(), 12.0, 16.0, true, CR_INK, max_w, 0);
    p.text(
        status_s,
        tx,
        (r.y + 40.0).round(),
        10.5,
        14.0,
        false,
        if active_on { CR_COPPER } else { CR_INK2 },
        max_w,
        0,
    );
    p.hit(r, action);
}

// ───────────────────────── 绘制辅助 ─────────────────────────

pub struct Painter<'a> {
    pub shapes: &'a mut Vec<ShapeInstance>,
    pub images: &'a mut Vec<ImageInstance>,
    pub texts: &'a mut Vec<TextSpec>,
    pub hits: &'a mut Vec<(Rect, Action)>,
    pub scale: f32,
    pub alpha: f32,
    /// 展开页整体平移：把旧版底边基准的页面内容搬到当前吸附边的实际位置
    pub ox: f32,
    pub oy: f32,
    pub hover: Option<Action>,
    /// 6×4 背景局部亮度网格（自适应文字墨色，对齐旧版 ThemedPainter）
    pub ink_lums: Option<&'a [f32; 24]>,
    pub ink_global_lum: f32,
}

impl<'a> Painter<'a> {
    /// 派生一个共享绘制缓冲、但透明度独立的子 Painter（alpha 为该层的绝对透明度，不再乘父层）。
    pub fn sub(&mut self, alpha: f32) -> Painter<'_> {
        Painter {
            shapes: &mut *self.shapes,
            images: &mut *self.images,
            texts: &mut *self.texts,
            hits: &mut *self.hits,
            scale: self.scale,
            alpha,
            ox: self.ox,
            oy: self.oy,
            hover: self.hover,
            ink_lums: self.ink_lums,
            ink_global_lum: self.ink_global_lum,
        }
    }

    /// 像素原语：把矩形吸附到物理像素整数边界，纯直角、零旋转、不透明平涂（保留层透明度）。
    fn px_raw(&mut self, r: Rect, color: [u8; 4]) {
        if r.w <= 0.0 || r.h <= 0.0 {
            return;
        }
        let x0 = ((r.x + self.ox) * self.scale).round();
        let y0 = ((r.y + self.oy) * self.scale).round();
        let x1 = ((r.x + r.w + self.ox) * self.scale).round();
        let y1 = ((r.y + r.h + self.oy) * self.scale).round();
        if x1 <= x0 || y1 <= y0 {
            return;
        }
        self.shapes.push(ShapeInstance {
            rect: [x0, y0, x1 - x0, y1 - y0],
            color: self.rgba(color, 1.0),
            params: [0.0, 0.0, 0.0, 0.0],
            border: [0.0; 4],
        });
    }

    /// 像素阶梯切角矩形（2px 为一阶）：cut=4 时是 4+2 两级阶梯角，所有色块都是无圆角矩形。
    pub fn px_oct(&mut self, r: Rect, cut: f32, color: [u8; 4]) {
        let rx = r.x.round();
        let ry = r.y.round();
        let rw = (r.x + r.w).round() - rx;
        let rh = (r.y + r.h).round() - ry;
        if rw <= 0.0 || rh <= 0.0 {
            return;
        }
        let rr = Rect::new(rx, ry, rw, rh);
        let c = (cut.max(0.0) / 2.0).round() * 2.0;
        if c < 2.0 || rw < 2.0 * c + 2.0 || rh < 2.0 * c + 2.0 {
            self.px_raw(rr, color);
            return;
        }
        let step = 2.0f32;
        let n = (c / step) as usize;
        for i in 0..n {
            let inset = c - i as f32 * step;
            let y_top = ry + i as f32 * step;
            let y_bot = ry + rh - (i as f32 + 1.0) * step;
            let w = rw - 2.0 * inset;
            self.px_raw(Rect::new(rx + inset, y_top, w, step), color);
            self.px_raw(Rect::new(rx + inset, y_bot, w, step), color);
        }
        self.px_raw(Rect::new(rx, ry + c, rw, rh - 2.0 * c), color);
    }

    /// 内层 2px 斜棱四条边：精确落在 px_oct(inflate(-2), 2) 的内侧条带内，不碰切角空缺。
    fn px_bevel_bars(&mut self, r: Rect, tl: [u8; 4], br: [u8; 4]) {
        let rx = r.x.round();
        let ry = r.y.round();
        let rw = (r.x + r.w).round() - rx;
        let rh = (r.y + r.h).round() - ry;
        let top_w = (rw - 8.0).max(2.0);
        let side_h = (rh - 8.0).max(2.0);
        self.px_raw(Rect::new(rx + 4.0, ry + 2.0, top_w, 2.0), tl);
        self.px_raw(Rect::new(rx + 2.0, ry + 4.0, 2.0, side_h), tl);
        self.px_raw(Rect::new(rx + 4.0, ry + rh - 4.0, top_w, 2.0), br);
        self.px_raw(Rect::new(rx + rw - 4.0, ry + 4.0, 2.0, side_h), br);
    }

    /// 凸起像素按钮/盒：2px 深色外框 + 阶梯切角面 + 左上亮棱 / 右下暗棱。
    pub fn px_box(
        &mut self,
        r: Rect,
        face: [u8; 4],
        hi: [u8; 4],
        lo: [u8; 4],
        border: [u8; 4],
    ) {
        if r.w < 10.0 || r.h < 10.0 {
            self.px_raw(r, border);
            self.px_raw(r.inflate(-1.0), face);
            return;
        }
        self.px_oct(r, 4.0, border);
        self.px_oct(r.inflate(-2.0), 2.0, face);
        self.px_bevel_bars(r, hi, lo);
    }

    /// 凹陷像素槽（输入框 / 滑轨 / 空槽）：2px 黑框 + 凹槽底 + 内上左暗棱、下右亮棱。
    pub fn px_inset(&mut self, r: Rect, groove: [u8; 4]) {
        if r.w < 10.0 || r.h < 10.0 {
            self.px_raw(r, CR_OUTLINE);
            self.px_raw(r.inflate(-2.0), groove);
            return;
        }
        self.px_oct(r, 4.0, CR_OUTLINE);
        self.px_oct(r.inflate(-2.0), 2.0, groove);
        self.px_bevel_bars(r, CR_PARCH_DK, CR_CREAM);
    }

    /// 像素细框轨道条 + 分段刻槽进度条（用于音乐进度、下载进度等细长进度条）。
    pub fn px_meter_bar(&mut self, r: Rect, frac: f32, fill: [u8; 4], tick: [u8; 4]) {
        self.px_oct(r, 2.0, CR_OUTLINE);
        self.px_oct(r.inflate(-2.0), 0.0, CR_PARCH_DK);
        let ix = r.x + 2.0;
        let iy = r.y + 2.0;
        let iw = (r.w - 4.0).max(0.0);
        let ih = (r.h - 4.0).max(1.0);
        let fw = (iw * frac.clamp(0.0, 1.0)).round();
        if fw > 0.0 {
            self.px_raw(Rect::new(ix, iy, fw.min(iw), ih), fill);
            if ih >= 6.0 {
                self.px_raw(Rect::new(ix, iy, fw.min(iw), 2.0), CR_BRASS_HI);
            }
        }
        // 分段刻槽：每 12px 一道 2px 竖向刻度，像素格整数步进
        let mut tx = ix + 10.0;
        let end = (ix + fw.min(iw)).round();
        while tx + 2.0 < ix + iw {
            if tx < end {
                self.px_raw(Rect::new(tx, iy, 2.0, ih), tick);
            }
            tx += 12.0;
        }
    }

    fn px_card(&mut self, r: Rect, hovered: bool) {
        let (face, hi, lo) = if hovered {
            (CR_BRASS_PALE, CR_CREAM, CR_PARCH_DK)
        } else {
            (CR_PAPER_LIGHT, CR_CREAM, CR_PARCH_SH)
        };
        self.px_box(r, face, hi, lo, CR_OUTLINE);
    }

    fn px_button(&mut self, r: Rect, label: &str, action: Action, active: bool) {
        let hovered = self.hover == Some(action);
        let (face, hi, lo, fg, bold) = if active {
            // 按下态：左上暗棱、右下亮棱的内凹按钮
            (CR_BRASS, CR_BRASS_DEEP, CR_BRASS_HI, CR_INK, true)
        } else { if hovered {
            (CR_BRASS_PALE, CR_CREAM, CR_PARCH_DK, CR_INK, true)
        } else {
            (CR_PAPER_LIGHT, CR_CREAM, CR_PARCH_SH, CR_INK, false)
        } };
        self.px_box(r, face, hi, lo, CR_OUTLINE);
        let fs = if r.w < 56.0 { 11.0 } else { 11.5 };
        self.text(
            label,
            r.cx(),
            (r.cy() - 8.0).round(),
            fs,
            16.0,
            bold,
            fg,
            (r.w - 10.0).max(8.0),
            1,
        );
        self.hit(r, action);
    }

    fn rgba(&self, c: [u8; 4], a: f32) -> [f32; 4] {
        let c = {
            create_map(c)
        };
        let alpha = (c[3] as f32 / 255.0) * self.alpha * a;
        [c[0] as f32 / 255.0, c[1] as f32 / 255.0, c[2] as f32 / 255.0, alpha.clamp(0.0, 1.0)]
    }

    /// 自适应墨色：背景（液态玻璃最终亮度）偏亮时，把浅色字自动压成近黑墨蓝，
    /// 避免白字糊在亮桌面/白窗口上（旧版 ThemedPainter._bg_lum 同款阈值 0.52）。
    /// Create 主题是不透明羊皮纸面板，颜色固定，不做背景自适应翻转。
    fn adapt_ink(&self, color: [u8; 4], x: f32, y: f32) -> [u8; 4] {
        {
            return create_map(color);
        }
        let Some(lums) = self.ink_lums else {
            return color;
        };
        if color[3] < 8 {
            return color;
        }
        let r = color[0] as f32 / 255.0;
        let g = color[1] as f32 / 255.0;
        let b = color[2] as f32 / 255.0;
        let tone = 0.2126 * r + 0.7152 * g + 0.0722 * b;
        if tone < 0.55 {
            return color;
        }
        // 强调色（青蓝）保持自身颜色，不因背景明亮被墨化
        if color[0] < 170 && color[1] > 180 && color[2] > 220 {
            return color;
        }
        let gx = ((x / WIN_W) * 6.0).floor().clamp(0.0, 5.0) as usize;
        let gy = ((y / WIN_H) * 4.0).floor().clamp(0.0, 3.0) as usize;
        let base = lums[gy * 6 + gx];
        let d = ((self.ink_global_lum - 0.32) / 0.68).clamp(0.0, 1.0) * (86.0 / 255.0);
        let v = base * (1.0 - d) + 0.05 * d + 0.07;
        if v >= 0.52 {
            [12, 17, 28, color[3]]
        } else {
            color
        }
    }

    /// 纵向渐变圆角矩形（color → border；shader 参数 z=1 关闭描边语义）
    /// Create 主题禁用渐变：回退为纯色平涂。
    pub fn rect_grad(&mut self, r: Rect, top: [u8; 4], bottom: [u8; 4], radius: f32) {
        {
            let flat = [
                ((top[0] as u16 + bottom[0] as u16) / 2) as u8,
                ((top[1] as u16 + bottom[1] as u16) / 2) as u8,
                ((top[2] as u16 + bottom[2] as u16) / 2) as u8,
                ((top[3] as u16 + bottom[3] as u16) / 2) as u8,
            ];
            self.rect(r, flat, radius);
            return;
        }
        self.shapes.push(ShapeInstance {
            rect: [
                (r.x + self.ox) * self.scale,
                (r.y + self.oy) * self.scale,
                r.w * self.scale,
                r.h * self.scale,
            ],
            color: self.rgba(top, 1.0),
            params: [radius * self.scale, 0.0, 1.0, 0.0],
            border: self.rgba(bottom, 1.0),
        });
    }

    pub fn rect(&mut self, r: Rect, color: [u8; 4], radius: f32) {
        {
            self.px_raw(r, color);
            return;
        }
        self.shapes.push(ShapeInstance {
            rect: [
                (r.x + self.ox) * self.scale,
                (r.y + self.oy) * self.scale,
                r.w * self.scale,
                r.h * self.scale,
            ],
            color: self.rgba(color, 1.0),
            params: [radius * self.scale, 0.0, 0.0, 0.0],
            border: [0.0; 4],
        });
    }

    /// 卡片：液态主题为半透明白圆角块；Create 主题为平涂奶油卡片 + 1px 紫铜外框 + 内侧细线。
    pub fn card_rect(&mut self, r: Rect, hovered: bool, radius: f32) {
        {

                self.px_card(r, hovered);
            
}
    }

    /// 任意角度细线（Create 主题的斜向排线用；angle 为弧度，正方向为顺时针）。
    pub fn line(&mut self, cx: f32, cy: f32, len: f32, thick: f32, angle: f32, color: [u8; 4]) {
        self.shapes.push(ShapeInstance {
            rect: [
                (cx - len * 0.5 + self.ox) * self.scale,
                (cy - thick * 0.5 + self.oy) * self.scale,
                len * self.scale,
                thick * self.scale,
            ],
            color: self.rgba(color, 1.0),
            params: [0.0, 0.0, 0.0, angle],
            border: [0.0; 4],
        });
    }

    /// 3–5 笔一组的 45° 短斜排线，落在按钮/标题端头等小面积表面。
    pub fn hatch(&mut self, x: f32, cy: f32, count: usize, step: f32, len: f32, color: [u8; 4]) {
        {
            // 像素阶梯排线：每条斜纹用 4 颗 2×2 像素方块沿 45° 阶梯拼出，不画抗锯齿斜线
            let solid = with_a(color, 255);
            for i in 0..count {
                let sx = (x + i as f32 * step).round();
                let sy = (cy + (i as f32 - (count.saturating_sub(1)) as f32 * 0.5) * (step * 0.35)).round();
                for k in 0..4i32 {
                    let off = (k - 1) as f32 * 2.0;
                    self.px_raw(Rect::new(sx + off - 1.0, sy - off - 1.0, 2.0, 2.0), solid);
                }
            }
            let _ = len;
            return;
        }
        let angle = -std::f32::consts::FRAC_PI_4;
        for i in 0..count {
            self.line(
                x + i as f32 * step,
                cy + (i as f32 - (count.saturating_sub(1)) as f32 * 0.5) * (step * 0.35),
                len,
                1.4,
                angle,
                color,
            );
        }
    }

    pub fn rect_border(
        &mut self,
        r: Rect,
        color: [u8; 4],
        radius: f32,
        border_color: [u8; 4],
        border_w: f32,
    ) {
        {
            let x0 = ((r.x + self.ox) * self.scale).round();
            let y0 = ((r.y + self.oy) * self.scale).round();
            let x1 = ((r.x + r.w + self.ox) * self.scale).round();
            let y1 = ((r.y + r.h + self.oy) * self.scale).round();
            if x1 <= x0 || y1 <= y0 {
                return;
            }
            // SHAPE_WGSL 的 bm = clamp(bw + sd, 0, 1) 在整数像素格中心处 sd = -k - 0.5；
            // bw = n + 0.5 恰好让前 n 个物理像素 100% 描边、后续像素 0% 描边（零抗锯齿灰边）。
            let bw = if border_w > 0.0 {
                ((border_w * self.scale).round()).max(1.0) + 0.5
            } else {
                0.0
            };
            self.shapes.push(ShapeInstance {
                rect: [x0, y0, x1 - x0, y1 - y0],
                color: self.rgba(color, 1.0),
                params: [0.0, bw, 0.0, 0.0],
                border: self.rgba(border_color, 1.0),
            });
            return;
        }
        self.shapes.push(ShapeInstance {
            rect: [
                (r.x + self.ox) * self.scale,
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
        let est = estimate_text_width(&text, size).min(max_w.max(1.0));
        let sx = match align {
            0 => x + est * 0.5,
            1 => x,
            _ => x - est * 0.5,
        };
        let color = self.adapt_ink(color, sx + self.ox, y + self.oy + line_h * 0.5);
        self.texts.push(TextSpec {
            text,
            x: x + self.ox,
            y: y + self.oy,
            size,
            line_h,
            bold,
            color: [color[0], color[1], color[2], a],
            max_w,
            align,
            clip: None,
            font: 0,
        });
    }

    /// 图标字体（Segoe Fluent Icons）字形：以 (cx, cy) 为中心绘制，size 为字号
    pub fn icon(&mut self, glyph: &str, cx: f32, cy: f32, size: f32, color: [u8; 4]) {
        let a = ((color[3] as f32) * self.alpha).round().clamp(0.0, 255.0) as u8;
        if a == 0 {
            return;
        }
        let color = self.adapt_ink(color, cx + self.ox, cy + self.oy);
        let lh = size * 1.30;
        self.texts.push(TextSpec {
            text: glyph.to_string(),
            x: cx + self.ox,
            y: cy - lh * 0.5 + 0.5 + self.oy,
            size,
            line_h: lh,
            bold: false,
            color: [color[0], color[1], color[2], a],
            max_w: 80.0,
            align: 1,
            clip: None,
            font: 1,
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
        let est = estimate_text_width(&text, size).min(max_w.max(1.0));
        let sx = match align {
            0 => x + est * 0.5,
            1 => x,
            _ => x - est * 0.5,
        };
        let color = self.adapt_ink(color, sx + self.ox, y + self.oy + line_h * 0.5);
        self.texts.push(TextSpec {
            text,
            x: x + self.ox,
            y: y + self.oy,
            size,
            line_h,
            bold,
            color: [color[0], color[1], color[2], a],
            max_w,
            align,
            clip: Some([clip[0] + self.ox, clip[1] + self.oy, clip[2], clip[3]]),
            font: 0,
        });
    }

    /// 绘制当前封面纹理（圆角矩形，纹理坐标自动适配）
    pub fn cover(&mut self, r: Rect, radius: f32, alpha: f32) {
        let a = (self.alpha * alpha).clamp(0.0, 1.0);
        if a <= 0.001 || r.w <= 0.0 || r.h <= 0.0 {
            return;
        }
        {
            let x0 = ((r.x + self.ox) * self.scale).round();
            let y0 = ((r.y + self.oy) * self.scale).round();
            let x1 = ((r.x + r.w + self.ox) * self.scale).round();
            let y1 = ((r.y + r.h + self.oy) * self.scale).round();
            self.images.push(ImageInstance {
                rect: [x0, y0, (x1 - x0).max(1.0), (y1 - y0).max(1.0)],
                params: [0.0, a, 0.0, 0.0],
            });
            return;
        }
        self.images.push(ImageInstance {
            rect: [
                (r.x + self.ox) * self.scale,
                (r.y + self.oy) * self.scale,
                r.w * self.scale,
                r.h * self.scale,
            ],
            params: [radius * self.scale, a, 0.0, 0.0],
        });
    }

    pub fn hit(&mut self, r: Rect, action: Action) {
        self.hits.push((r.shift(self.ox, self.oy), action));
    }

    pub fn button(&mut self, r: Rect, label: &str, action: Action, active: bool) {
        let hovered = self.hover == Some(action);
        {
            self.px_button(r, label, action, active);
            return;
        }
        if active {
            self.rect(r, [121, 216, 255, 224], r.h * 0.5);
            self.text(label, r.cx(), r.y + 7.0, 11.5, 16.0, true, DARK, r.w - 8.0, 1);
        } else {
            let fill = if hovered {
                [255, 255, 255, 56]
            } else {
                [255, 255, 255, 28]
            };
            let rad = { 4.0 };
            self.rect_border(r, fill, rad, [255, 255, 255, 74], 1.0);
            self.text(label, r.cx(), r.y + 7.0, 11.5, 16.0, false, TEXT, r.w - 8.0, 1);
        }
        self.hit(r, action);
    }
}

pub fn local_time_parts() -> (u16, u16, u16, u16, u16) {
    use windows::Win32::System::SystemInformation::GetLocalTime;
    let st = unsafe { GetLocalTime() };
    (st.wHour, st.wMinute, st.wMonth, st.wDay, st.wDayOfWeek)
}

pub fn local_year_short() -> u16 {
    use windows::Win32::System::SystemInformation::GetLocalTime;
    let st = unsafe { GetLocalTime() };
    st.wYear % 100
}

fn weekday_cn(wd: u16) -> &'static str {
    ["周日", "周一", "周二", "周三", "周四", "周五", "周六"]
        .get(wd as usize)
        .copied()
        .unwrap_or("周六")
}

/// 收起态日期格式：`（YY/MM/DD）周X`
/// 自然呼吸波形（周期 4.4s）：1.6s 吸气上升 → 0.4s 肺满屏息 → 1.8s 呼气回落 → 0.6s 肺底停歇。
/// 吸/呼段使用五次 smootherstep，首尾一阶与二阶导数均为 0，没有折角与机械等速感。
fn breath_wave(t: f64) -> f32 {
    let p = t.rem_euclid(4.4);
    let smoother = |u: f64| u * u * u * (u * (u * 6.0 - 15.0) + 10.0);
    let v = if p < 1.6 {
        smoother(p / 1.6)
    } else { if p < 2.0 {
        1.0
    } else { if p < 3.8 {
        1.0 - smoother((p - 2.0) / 1.8)
    } else {
        0.0
    } } };
    v as f32
}

fn compact_date_label(yy: u16, mo: u16, day: u16, wd: u16) -> String {
    format!("（{:02}/{:02}/{:02}）{}", yy % 100, mo, day, weekday_cn(wd))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn inflated(text: &str, font: f32) -> f32 {
        estimate_text_width(text, font) * 1.08 + 12.0
    }

    #[test]
    fn short_lyric_stays_min_width_and_full_size() {
        let (w, font) = music_lyric_layout("夜色渐浓");
        assert_eq!(w, MUSIC_MIN_W);
        assert_eq!(font, MUSIC_FONT);
        let tw = w - MUSIC_TEXT_CHROME;
        assert!(inflated("夜色渐浓", font) <= tw);
    }

    #[test]
    fn medium_lyric_widens_capsule_instead_of_scrolling() {
        let line = "沿着没有尽头的街道一直走到天亮";
        let (w, font) = music_lyric_layout(line);
        assert!(w > MUSIC_MIN_W && w < MUSIC_MAX_W);
        assert_eq!(font, MUSIC_FONT);
        let tw = w - MUSIC_TEXT_CHROME;
        assert!(inflated(line, font) <= tw);
    }

    #[test]
    fn very_long_lyric_caps_at_max_width_and_shrinks_font() {
        let line = "这是一句非常非常非常长的歌词用来验证极端情况下也能在收起态胶囊里整句完整显示出来不会出现省略号或者滚动条";
        let (w, font) = music_lyric_layout(line);
        assert_eq!(w, MUSIC_MAX_W);
        assert!(font < MUSIC_FONT && font >= 7.0);
        let tw = w - MUSIC_TEXT_CHROME;
        let usable = tw - MUSIC_TEXT_PAD;
        assert!(inflated(line, font) <= usable + 0.01);
    }

    #[test]
    fn mixed_english_lyric_fits_width() {
        let line = "We are running through the neon lights tonight";
        let (w, font) = music_lyric_layout(line);
        assert!(w >= MUSIC_MIN_W && w <= MUSIC_MAX_W);
        let tw = w - MUSIC_TEXT_CHROME;
        assert!(inflated(line, font) <= tw);
    }

    #[test]
    fn equalizer_bars_move_even_with_unix_timestamp() {
        let a = Ui::music_eq_heights(1_760_000_000.0, true);
        let b = Ui::music_eq_heights(1_760_000_000.18, true);
        assert!(
            (0..4).any(|i| (a[i] - b[i]).abs() > 0.3),
            "律动条应随时间明显变化"
        );
        assert!(a.iter().all(|h| *h >= 4.0 && *h <= 22.0));
        let paused_a = Ui::music_eq_heights(1_760_000_000.0, false);
        let paused_b = Ui::music_eq_heights(1_760_000_000.18, false);
        assert!(paused_a.iter().all(|h| *h >= 4.0 && *h <= 12.0));
        assert!((0..4).any(|i| (paused_a[i] - paused_b[i]).abs() > 0.02));
    }

    #[test]
    fn idle_clock_uses_ticket_stub_with_weather_and_date() {
        let mut ui = Ui::new(false);
        ui.edge = Edge::Bottom;
        ui.body_along = WIN_W * 0.5;
        ui.weather_place = "上党区".into();
        ui.weather_desc = "阴".into();
        let media = MediaSnapshot::default();
        let controls = ControlsState::default();
        let t0 = Instant::now();
        for i in 0..90 {
            ui.tick(
                0.016,
                t0 + Duration::from_millis(i * 16),
                None,
                &[],
                0,
                &media,
                None,
                0.0,
                &controls,
            );
        }
        assert!(ui.show_split_clock, "空闲收起态也应显示车票存根");
        let body = ui.body_rect();
        let stub = ui
            .split_clock_rect(body)
            .expect("空闲收起态车票存根应有矩形");
        assert!(stub.x < body.x);
        assert!((stub.w - STUB_W).abs() < 2.0);
        assert!(
            (body.w - COMPACT_W_CREATE).abs() < 2.0,
            "Create 空闲收起态主岛应收短到 {}，实际 {}",
            COMPACT_W_CREATE,
            body.w
        );
        let scene = ui.build_scene(
            crate::model::now_unix(),
            &[],
            &[],
            0.25,
            &[0.25; 24],
            1.0,
            &media,
            None,
            None,
            &controls,
        );
        assert!(scene.texts.iter().any(|t| t.text == "上党区 阴"));
        let (hh, mm, mo, day, wd) = local_time_parts();
        let time = format!("{:02}:{:02}", hh, mm);
        let date = compact_date_label(local_year_short(), mo, day, wd);
        assert!(scene.texts.iter().any(|t| t.text == time && t.x > stub.x && t.x < stub.x + stub.w));
        assert!(scene.texts.iter().any(|t| t.text == date));
    }

    #[test]
    fn create_compact_breath_wave_is_continuous_smooth_and_natural() {
        // 1. 波形连续无跳变、单调吸/呼与屏息/停歇节奏正确
        let dt: f64 = 0.016;
        let n = (4.4 / dt).round() as usize;
        let mut max_step = 0.0f32;
        let mut prev = breath_wave(0.0);
        let mut mid_levels = std::collections::HashSet::new();
        for i in 1..=n {
            let t = i as f64 * dt;
            let v = breath_wave(t);
            assert!((0.0..=1.0).contains(&v), "呼吸波形值域必须在 [0,1] 内，实际 {v}");
            max_step = max_step.max((v - prev).abs());
            prev = v;
            if v > 0.05 && v < 0.95 {
                mid_levels.insert((v * 100.0).round() as i32);
            }
            // 各阶段单调性
            let v_next = breath_wave(t + 0.001);
            if t >= 0.05 && t <= 1.55 {
                assert!(v_next >= v - 1e-6, "吸气段应单调上升 t={t}");
            } else { if (1.6..=1.99).contains(&t) {
                assert!(v > 0.999, "屏息段应保持在满吸状态 t={t}");
            } else { if (2.01..=3.75).contains(&t) {
                assert!(v_next <= v + 1e-6, "呼气段应单调下降 t={t}");
            } else { if (3.8..4.4).contains(&t) {
                assert!(v < 0.001, "停歇段应回到自然放松基线 t={t}");
            } } } }
        }
        assert!(max_step < 0.03, "16ms 帧间波形变化必须足够细腻（最大步进 {max_step}，旧跳变版会达 1.0）");
        assert!(mid_levels.len() >= 50, "吸/呼过程必须包含丰富的中间态而非两档切换，实际 {}", mid_levels.len());
        // 首尾周期衔接连续
        assert!((breath_wave(4.3999) - breath_wave(4.4001)).abs() < 0.001);
    }

    #[test]
    fn create_compact_ticket_breathes_whole_ticket_with_text_in_sync() {
        let media = MediaSnapshot::default();
        let controls = ControlsState::default();
        let t0 = Instant::now();
        let mut ui = Ui::new(false);
        ui.edge = Edge::Top;
        ui.body_along = WIN_W * 0.5;
        let (hh, mm, _, _, _) = local_time_parts();
        let time_str = format!("{:02}:{:02}", hh, mm);

        // 先远离光标静置 4.8s，让收起弹簧与呼吸包络都进入平稳状态
        for i in 0..300 {
            let t_sec = i as f64 * 0.016;
            ui.tick(
                0.016,
                t0 + Duration::from_millis(i * 16),
                Some((40.0, 500.0)),
                &[],
                0,
                &media,
                None,
                t_sec,
                &controls,
            );
        }
        assert!(ui.breath_active(), "稳定收起态应处于呼吸激活状态");

        // 在波谷相位（p=0.0）与吸气满屏息相位（p=1.8，差 1.8s）对比整张票的几何与文字位置
        let mut sample_at = |t_sec: f64| {
            for _ in 0..4 {
                ui.tick(
                    0.05,
                    t0 + Duration::from_secs_f64(t_sec),
                    Some((40.0, 500.0)),
                    &[],
                    0,
                    &media,
                    None,
                    t_sec,
                    &controls,
                );
            }
            ui.build_scene(
                t_sec,
                &[],
                &[],
                0.25,
                &[0.25; 24],
                1.0,
                &media,
                None,
                None,
                &controls,
            )
        };
        // 包络已经完全为 1（从前面 4.8s 平静累积）：取 p=0.02 与 p=1.80
        let s_low = sample_at(4.4 * 2.0 + 0.02);
        let s_high = sample_at(4.4 * 2.0 + 1.80);
        let top_low = s_low.glass.cy - s_low.glass.half_h;
        let top_high = s_high.glass.cy - s_high.glass.half_h;
        assert!(top_low.abs() < 0.05, "顶边贴屏幕侧必须锚定不动，实际 top={top_low}");
        assert!(top_high.abs() < 0.05, "顶边贴屏幕侧必须锚定不动，实际 top={top_high}");

        assert!(
            (s_low.glass.half_h - COMPACT_H * 0.5).abs() < 0.05,
            "波谷票面半高应回到静止 COMPACT_H/2，实际 {}",
            s_low.glass.half_h
        );
        assert!(
            (s_high.glass.half_h - (COMPACT_H * 0.5 + 2.0)).abs() < 0.05,
            "吸气峰值票面半高应平滑涨 2px（+4px 全高），实际 {}",
            s_high.glass.half_h
        );
        let dw = s_high.glass.half_w - s_low.glass.half_w;
        assert!(dw > 1.5 && dw < 2.5, "吸气时票面宽度也应随之舒展（半宽增量约 2px），实际 {dw}");

        // 存根时间文字与主票日期文字都必须跟着各自半张票一起位移（不是钉死在原地）
        let find_t = |sc: &Scene, needle: &str, color: [u8; 4]| -> (f32, f32) {
            let t = sc
                .texts
                .iter()
                .find(|t| t.text == needle && t.color[0] == color[0] && t.color[1] == color[1] && t.color[2] == color[2])
                .unwrap_or_else(|| panic!("找不到文字 {needle}"));
            (t.x, t.y)
        };
        let (_, _, m0, d0, _) = local_time_parts();
        let serial = format!("NO. {:02}{:02}", m0, d0);
        let date = compact_date_label(local_year_short(), m0, d0, local_time_parts().4);

        let (sx_lo, sy_lo) = find_t(&s_low, &serial, CR_CREAM);
        let (sx_hi, sy_hi) = find_t(&s_high, &serial, CR_CREAM);
        let (dx_lo, dy_lo) = find_t(&s_low, &date, CR_INK3);
        let (dx_hi, dy_hi) = find_t(&s_high, &date, CR_INK3);
        let _ = time_str;
        assert!(
            sy_hi > sy_lo && dy_hi > dy_lo,
            "吸气鼓起时存根时间（{sy_lo}->{sy_hi}）与主票日期（{dy_lo}->{dy_hi}）都应随票面向下微移"
        );
        assert!(
            (sy_hi - sy_lo - (dy_hi - dy_lo)).abs() <= 2.0,
            "存根与主票应同呼吸协调移动，而不是各动各的"
        );
        // 中点保持：主岛 + 存根整体视觉中心 x 在呼吸前后保持对称于原中点
        let gcx_lo = s_low.glass.cx;
        let gcx_hi = s_high.glass.cx;
        assert!((gcx_hi - gcx_lo).abs() <= 1.0, "整票水平中心只允许 1px 取整微步进：{gcx_lo} -> {gcx_hi}");

        // 连续扫过整个 4.4s 周期：半高必须经历多个不同档位（非二值跳变），且相邻采样平滑
        let mut half_hs = Vec::new();
        let mut breaths = Vec::new();
        for k in 0..88 {
            let t = 4.4 * 3.0 + k as f64 * 0.05;
            ui.tick(
                0.05,
                t0 + Duration::from_secs_f64(t),
                Some((40.0, 500.0)),
                &[],
                0,
                &media,
                None,
                t,
                &controls,
            );
            let sc = ui.build_scene(t, &[], &[], 0.25, &[0.25; 24], 1.0, &media, None, None, &controls);
            half_hs.push(sc.glass.half_h);
            breaths.push(sc.glass.breath);
            let seam_abs = sc.glass.cx + sc.glass.seam_x;
            // 拼接缝位置必须等于主票左边界（与紧凑布局同一推导），且齿孔撕裂线坐标非异常
            assert!(seam_abs > sc.glass.cx - sc.glass.half_w && seam_abs < sc.glass.cx + sc.glass.half_w);
        }
        let min_h = half_hs.iter().cloned().fold(f32::INFINITY, f32::min);
        let max_h = half_hs.iter().cloned().fold(f32::NEG_INFINITY, f32::max);
        assert!(max_h - min_h >= 1.95, "一个完整呼吸周期内票面全高起伏应有 4px（半高 2px）幅度：{min_h}..{max_h}");
        let distinct: std::collections::HashSet<_> = half_hs.iter().map(|v| (v * 100.0).round() as i32).collect();
        assert!(distinct.len() >= 4, "呼吸外框半高应多档细腻起伏：{distinct:?}");
        // 连续面色呼吸（不受 2px 像素网格量化限制）：一个周期内 >=40 个连续强度值，相邻帧变化平滑，能吸满与呼尽
        let b_distinct: std::collections::HashSet<_> = breaths.iter().map(|v| (v * 1000.0).round() as i32).collect();
        assert!(b_distinct.len() >= 40, "呼吸面色强度必须连续多值而非两档硬跳：{}", b_distinct.len());
        let b_max = breaths.iter().cloned().fold(f32::NEG_INFINITY, f32::max);
        let b_min = breaths.iter().cloned().fold(f32::INFINITY, f32::min);
        assert!(b_max > 0.98 && b_min < 0.02, "呼吸应能充分吸满与呼尽：{b_min}..{b_max}");
        let max_step = breaths.windows(2).map(|w| (w[1] - w[0]).abs()).fold(0.0f32, f32::max);
        assert!(max_step < 0.08, "相邻采样帧呼吸强度变化必须平滑细腻：max_step={max_step}");
    }

    #[test]
    fn island_midpoint_uses_stub_and_body_as_one_stamp() {
        let t0 = Instant::now();
        let media = MediaSnapshot::default();
        let controls = ControlsState::default();
        for edge in [Edge::Bottom, Edge::Right] {
            let mut ui = Ui::new(false);
            ui.edge = edge;
            ui.body_along = if edge.horizontal() {
                WIN_W * 0.5
            } else {
                WIN_H * 0.5
            };
            ui.weather_place = "测试区".into();
            ui.weather_desc = "晴".into();
            ui.weather_code = Some(0);
            for i in 0..120 {
                ui.tick(
                    0.016,
                    t0 + Duration::from_millis(i * 16),
                    None,
                    &[],
                    0,
                    &media,
                    None,
                    0.0,
                    &controls,
                );
            }
            let stub = ui
                .split_clock_rect(ui.body_rect())
                .expect("空闲态应有车票存根");
            assert!(stub.x < ui.body_rect().x || stub.y < ui.body_rect().y);
            let island = ui.island_rect();
            let mid = if edge.horizontal() {
                island.cx()
            } else {
                island.cy()
            };
            assert!(
                (mid - ui.body_along).abs() < 1.5,
                "收起态 {:?}: 视觉中点 {} 应等于 body_along {}",
                edge,
                mid,
                ui.body_along
            );

            ui.begin_expand(t0);
            for i in 0..240 {
                ui.tick(
                    0.016,
                    t0 + Duration::from_millis((120 + i) * 16),
                    None,
                    &[],
                    0,
                    &media,
                    None,
                    0.0,
                    &controls,
                );
            }
            let island = ui.island_rect();
            let mid = if edge.horizontal() {
                island.cx()
            } else {
                island.cy()
            };
            assert!(
                (mid - ui.body_along).abs() < 1.5,
                "展开态 {:?}: 视觉中点 {} 应等于 body_along {}",
                edge,
                mid,
                ui.body_along
            );
        }
    }

    #[test]
    fn create_compact_ticket_has_train_ticket_barcode_and_punch_hole() {
        let mut ui = Ui::new(false);
        ui.edge = Edge::Top;
        ui.body_along = WIN_W * 0.5;
        ui.weather_place = "上党区".into();
        ui.weather_desc = "晴".into();
        let media = MediaSnapshot::default();
        let controls = ControlsState::default();
        let t0 = Instant::now();
        for i in 0..120 {
            ui.tick(
                0.016,
                t0 + Duration::from_millis(i * 16),
                Some((80.0, 500.0)),
                &[],
                0,
                &media,
                None,
                0.0,
                &controls,
            );
        }
        let scene = ui.build_scene(
            crate::model::now_unix(),
            &[],
            &[],
            0.25,
            &[0.25; 24],
            1.0,
            &media,
            None,
            None,
            &controls,
        );
        assert!(scene.glass.ticket_k > 0.5, "收起态应开启车票骨架增强");
        assert!(scene.glass.ticket_deco > 0.5, "空闲单层车票应开启检票孔细节");
        assert_eq!(scene.glass.radii, [0.0; 4], "像素车票玻璃外框 radii 必须为 0");
        assert!(
            (scene.glass.half_h * 2.0 - COMPACT_H).abs() < 4.1,
            "收起态主票高应接近新票高 COMPACT_H={}"
            , COMPACT_H
        );
        // 条形码与检票孔在玻璃 shader 票面层绘制，shapes 层保持为空（无天气图标色块）
        assert!(scene.shapes.is_empty(), "车票票面细节应在 shader 绘制，shapes 应保持为空");
        // 所有文字不超出 max_w（不折行），且主票正文文字在条码右侧、检票孔左侧
        for t in &scene.texts {
            assert!(
                estimate_text_width(&t.text, t.size) <= t.max_w + 2.0,
                "文字 {:?} 估算宽超 max_w={}",
                t.text,
                t.max_w
            );
        }
        let weather_t = scene.texts.iter().find(|t| t.text == "上党区 晴").expect("应有天气文字");
        let (_, _, _, _, _) = local_time_parts();
        assert!(weather_t.x > ui.body_rect().x + 30.0);
        assert!(weather_t.x < ui.body_rect().x + ui.body_rect().w - 20.0);

        // 放歌态保留车票骨架但不画检票孔（避免与歌词/律动条/暂停键重叠）
        let mut media_on = MediaSnapshot::default();
        media_on.has_session = true;
        media_on.title = "Snow Halation".into();
        media_on.artist = "μ's".into();
        media_on.playing = true;
        ui.compact_view = CompactView::Music;
        for i in 0..60 {
            ui.tick(
                0.016,
                t0 + Duration::from_millis(3000 + i * 16),
                Some((80.0, 500.0)),
                &[],
                0,
                &media_on,
                None,
                0.0,
                &controls,
            );
        }
        let scene_m = ui.build_scene(
            crate::model::now_unix(),
            &[],
            &[],
            0.25,
            &[0.25; 24],
            1.0,
            &media_on,
            None,
            None,
            &controls,
        );
        assert!(scene_m.glass.ticket_k > 0.5, "放歌态也应保持车票骨架");
        assert!(scene_m.glass.ticket_deco < 0.5, "放歌态不画检票孔避免压歌词");
    }

    #[test]
    fn compact_ticket_flatter_50px_keeps_text_inside_inner_frame() {
        assert!((COMPACT_H - 50.0).abs() < 1e-4, "收起态主票高应为 50px 扁票");
        let mut ui = Ui::new(false);
        ui.edge = Edge::Top;
        ui.body_along = WIN_W * 0.5;
        ui.weather_place = "上党区".into();
        ui.weather_desc = "阴".into();
        let media = MediaSnapshot::default();
        let controls = ControlsState::default();
        let t0 = Instant::now();
        for i in 0..120 {
            ui.tick(
                0.016,
                t0 + Duration::from_millis(i * 16),
                Some((80.0, 500.0)),
                &[],
                0,
                &media,
                None,
                0.0,
                &controls,
            );
        }
        // 锁定非呼吸静止几何，验证静态票面内框净区（上下内框线在 y=6 与 y=h-8 处，内侧净区 [y+8, y+h-8)）
        ui.breath_env = Spring::new(0.0, 36.0, 1.0);
        ui.breath_calm = false;
        let body = ui.body_rect();
        assert!((body.h - 50.0).abs() < 0.5, "静止态主票高应稳定在 50，实际 {}", body.h);
        let scene = ui.build_scene(
            crate::model::now_unix(),
            &[],
            &[],
            0.25,
            &[0.25; 24],
            1.0,
            &media,
            None,
            None,
            &controls,
        );
        let top_clear = body.y + 8.0;
        let bot_clear = body.y + body.h - 8.0;
        let mut checked = 0;
        for t in &scene.texts {
            if t.text.contains("上党区") || t.text.starts_with("（") || t.text.starts_with("NO.") || (t.text.contains(':') && t.text.len() == 5) {
                let glyph_top = t.y + 1.0;
                let glyph_bot = t.y + t.size + 2.0;
                assert!(glyph_top >= top_clear && glyph_bot <= bot_clear, "文字 {:?} 纵向超出扁票内框净区: y={}..{} 净区={}..{}", t.text, glyph_top, glyph_bot, top_clear, bot_clear);
                checked += 1;
            }
        }
        assert!(checked >= 4, "应至少检查到天气/日期/票号/时间四段文字，实际 {checked}");
    }

    #[test]
    fn compact_date_label_matches_requested_format() {
        assert_eq!(compact_date_label(26, 12, 22, 2), "（26/12/22）周二");
        assert_eq!(compact_date_label(5, 1, 4, 0), "（05/01/04）周日");
    }

    #[test]
    fn create_compact_ticket_has_stub_proportion_and_centered_text() {
        let mut ui = Ui::new(false);
        ui.edge = Edge::Top;
        ui.body_along = WIN_W * 0.5;
        ui.weather_place = "上党区".into();
        ui.weather_desc = "阴".into();
        let media = MediaSnapshot::default();
        let controls = ControlsState::default();
        let t0 = Instant::now();
        for i in 0..120 {
            ui.tick(
                0.016,
                t0 + Duration::from_millis(i * 16),
                Some((80.0, 400.0)),
                &[],
                0,
                &media,
                None,
                0.0,
                &controls,
            );
        }
        let body = ui.body_rect();
        let stub = ui.split_clock_rect(body).expect("紧凑态应有左侧存根");
        assert!((body.h - COMPACT_H).abs() < 1.0, "紧凑票高应为 {}", COMPACT_H);
        assert!((stub.h - body.h).abs() < 0.5, "存根与主票上下边必须齐平");
        assert!((stub.w - STUB_W).abs() < 1.5);
        let island = ui.island_rect();
        let ratio = island.w / island.h;
        assert!(
            (4.3..=5.2).contains(&ratio),
            "压扁后整票应呈更扁的横式车票比例，实际宽高比 {} ({}x{})",
            ratio,
            island.w,
            island.h
        );
        assert!(
            (island.cx() - ui.body_along).abs() < 1.5,
            "中点必须保持主岛+存根整体中点"
        );
        let scene = ui.build_scene(
            crate::model::now_unix(),
            &[],
            &[],
            0.25,
            &[0.25; 24],
            1.0,
            &media,
            None,
            None,
            &controls,
        );
        let (hh, mm, mo, day, _) = local_time_parts();
        let serial_s = format!("NO. {:02}{:02}", mo, day);
        let time_s = format!("{:02}:{:02}", hh, mm);
        let stub_texts: Vec<_> = scene
            .texts
            .iter()
            .filter(|t| (t.text == serial_s || t.text == time_s) && t.x > stub.x - 2.0 && t.x < stub.x + stub.w + 2.0)
            .collect();
        assert!(stub_texts.len() >= 2, "存根应有票号与时间两行字");
        for t in &stub_texts {
            assert!(t.y.fract().abs() < 1e-4, "存根文字 y 须整数对齐");
            assert!(
                estimate_text_width(&t.text, t.size) <= t.max_w + 2.0,
                "存根文字 {:?} 不得超出 max_w={} 触发折行",
                t.text,
                t.max_w
            );
        }
    }

    #[test]
    fn weather_icon_and_ticket_fx_follow_condition_and_temperature() {
        let mut ui = Ui::new(false);
        ui.weather_place = "测试区".into();
        ui.weather_desc = "小雨".into();
        ui.weather_code = Some(61);
        ui.weather_temp = Some(12.0);
        assert_eq!(ui.weather_icon_kind(), WeatherIconKind::Rain);
        assert_eq!(ui.weather_fx_kind(), WeatherFxKind::Rain);

        ui.weather_desc = "小雪".into();
        ui.weather_code = Some(71);
        ui.weather_temp = Some(-3.0);
        assert_eq!(ui.weather_icon_kind(), WeatherIconKind::Snow);
        assert_eq!(ui.weather_fx_kind(), WeatherFxKind::Snow);

        ui.weather_desc = "雷暴".into();
        ui.weather_code = Some(95);
        assert_eq!(ui.weather_icon_kind(), WeatherIconKind::Thunder);
        assert_eq!(ui.weather_fx_kind(), WeatherFxKind::Thunder);

        ui.weather_desc = "雷暴伴冰雹".into();
        ui.weather_code = Some(96);
        assert_eq!(ui.weather_icon_kind(), WeatherIconKind::Hail);
        assert_eq!(ui.weather_fx_kind(), WeatherFxKind::Hail);

        ui.weather_desc = "雨夹雪".into();
        ui.weather_code = Some(66);
        assert_eq!(ui.weather_icon_kind(), WeatherIconKind::Sleet);
        assert_eq!(ui.weather_fx_kind(), WeatherFxKind::Sleet);

        ui.weather_desc = "霾".into();
        ui.weather_code = Some(45);
        assert_eq!(ui.weather_icon_kind(), WeatherIconKind::Haze);
        assert_eq!(ui.weather_fx_kind(), WeatherFxKind::Haze);

        ui.weather_desc = "晴间多云".into();
        ui.weather_code = Some(1);
        assert_eq!(ui.weather_icon_kind(), WeatherIconKind::Partly);
        assert_eq!(ui.weather_fx_kind(), WeatherFxKind::Cloudy);

        ui.weather_desc = "晴".into();
        ui.weather_code = Some(0);
        ui.weather_temp = Some(31.0);
        assert_eq!(ui.weather_icon_kind(), WeatherIconKind::Clear);
        assert_eq!(ui.weather_fx_kind(), WeatherFxKind::Heat);
        ui.weather_temp = Some(29.0);
        assert_eq!(ui.weather_fx_kind(), WeatherFxKind::None);

        ui.weather_desc = "大雾".into();
        ui.weather_code = Some(45);
        ui.weather_temp = Some(8.0);
        assert_eq!(ui.weather_icon_kind(), WeatherIconKind::Fog);
        assert_eq!(ui.weather_fx_kind(), WeatherFxKind::Fog);

        ui.weather_desc = "阴".into();
        ui.weather_code = Some(3);
        ui.weather_temp = Some(16.0);
        assert_eq!(ui.weather_icon_kind(), WeatherIconKind::Cloudy);
        assert_eq!(ui.weather_fx_kind(), WeatherFxKind::Cloudy);

        // 空数据（尚未拉到天气）不触发任何车票特效
        let loading = Ui::new(false);
        assert_eq!(loading.weather_fx_kind(), WeatherFxKind::None);
    }

    #[test]
    fn idle_clock_weather_text_and_fx_reach_glass_scene_without_icon() {
        let mut ui = Ui::new(false);
        ui.edge = Edge::Bottom;
        ui.body_along = WIN_W * 0.5;
        ui.weather_place = "测试区".into();
        ui.weather_desc = "小雨".into();
        ui.weather_code = Some(61);
        ui.weather_temp = Some(12.0);
        let media = MediaSnapshot::default();
        let controls = ControlsState::default();
        let t0 = Instant::now();
        for i in 0..90 {
            ui.tick(
                0.016,
                t0 + Duration::from_millis(i * 16),
                None,
                &[],
                0,
                &media,
                None,
                0.0,
                &controls,
            );
        }
        // 本测试校验静态票面文案居中，固定呼吸包络为 0 避免待机呼吸位移干扰像素断言
        ui.breath_env = Spring::new(0.0, 36.0, 1.0);
        ui.breath_calm = false;
        let scene = ui.build_scene(
            crate::model::now_unix(),
            &[],
            &[],
            0.25,
            &[0.25; 24],
            1.0,
            &media,
            None,
            None,
            &controls,
        );
        assert_eq!(scene.glass.fx, 1.0);
        assert_eq!(scene.glass.fx_k, 1.0);
        assert!(scene.glass.time >= 0.0 && scene.glass.time < 3600.0);
        assert!(ui.weather_fx_animating());
        // 天气图标已移除：收起态时钟票面不再画任何像素色块，只保留玻璃票面与两行文案
        assert!(
            scene.shapes.is_empty(),
            "不应再绘制天气图标，shapes={}",
            scene.shapes.len()
        );
        // 去掉图标后天气文案铺满主票面并水平居中（不再为右侧图标留位）
        let body = ui.body_rect();
        let wtxt = scene
            .texts
            .iter()
            .find(|t| t.text == "测试区 小雨")
            .expect("天气文案应进入场景");
        assert!(
            (wtxt.x - body.cx()).abs() < 0.6,
            "天气文案应居中于主票面: x={} body_cx={}",
            wtxt.x,
            body.cx()
        );
        assert!(wtxt.max_w >= body.w - 20.0, "文案可用宽={}", wtxt.max_w);
    }

    #[test]
    fn weather_fx_toggle_off_hides_ticket_effects_but_keeps_weather_info() {
        // 旧 config.json 缺省 weather_fx 时按默认开启处理
        let cfg: crate::model::Config = serde_json::from_str("{}").unwrap();
        assert!(cfg.weather_fx);

        let mut ui = Ui::new(false);
        assert!(ui.weather_fx_enabled);
        ui.edge = Edge::Bottom;
        ui.body_along = WIN_W * 0.5;
        ui.weather_place = "测试区".into();
        ui.weather_desc = "小雨".into();
        ui.weather_code = Some(61);
        ui.weather_temp = Some(12.0);
        assert_eq!(ui.weather_fx_kind(), WeatherFxKind::Rain);
        ui.weather_fx_enabled = false;
        assert_eq!(ui.weather_fx_kind(), WeatherFxKind::None);

        let media = MediaSnapshot::default();
        let controls = ControlsState::default();
        let t0 = Instant::now();
        for i in 0..90 {
            ui.tick(
                0.016,
                t0 + Duration::from_millis(i * 16),
                None,
                &[],
                0,
                &media,
                None,
                0.0,
                &controls,
            );
        }
        let scene = ui.build_scene(
            crate::model::now_unix(),
            &[],
            &[],
            0.25,
            &[0.25; 24],
            1.0,
            &media,
            None,
            None,
            &controls,
        );
        assert_eq!(scene.glass.fx, 0.0);
        assert_eq!(scene.glass.fx_k, 0.0);
        assert!(!ui.weather_fx_animating());
        // 关闭动效后仍保留天气文案，但不再绘制像素天气图标
        assert!(scene.texts.iter().any(|t| t.text == "测试区 小雨"));
        assert!(
            scene.shapes.is_empty(),
            "不应再绘制天气图标，shapes={}",
            scene.shapes.len()
        );
    }

    #[test]
    fn weather_fx_and_right_info_stay_in_music_and_message_states() {
        let mut ui = Ui::new(false);
        ui.edge = Edge::Bottom;
        ui.body_along = WIN_W * 0.5;
        ui.weather_place = "测试区".into();
        ui.weather_desc = "小雨".into();
        ui.weather_code = Some(61);
        ui.weather_temp = Some(12.0);
        let media = MediaSnapshot {
            has_session: true,
            title: "测试歌曲".into(),
            artist: "测试歌手".into(),
            playing: true,
            ..Default::default()
        };
        let controls = ControlsState::default();
        let t0 = Instant::now();

        // 放歌状态：天气特效保留，右侧追加天气文字栏
        ui.set_compact_view(CompactView::Music);
        for i in 0..30 {
            ui.tick(
                0.016,
                t0 + Duration::from_millis(i * 16),
                None,
                &[],
                0,
                &media,
                None,
                0.0,
                &controls,
            );
        }
        let scene = ui.build_scene(
            crate::model::now_unix(),
            &[],
            &[],
            0.25,
            &[0.25; 24],
            1.0,
            &media,
            None,
            None,
            &controls,
        );
        let body = ui.body_rect();
        assert_eq!(scene.glass.fx, 1.0, "放歌时天气特效应保持");
        assert!(ui.weather_fx_animating());
        assert!(body.w > COMPACT_W + 20.0, "音乐胶囊应加宽出右侧天气栏");
        assert!(ui.show_split_clock, "放歌收起态也应保留左侧时间存根");
        let stub = ui
            .split_clock_rect(body)
            .expect("音乐收起态应有车票存根");
        assert!(stub.x >= 0.0 && stub.x < body.x, "音乐存根应贴在主岛左侧且不出窗口");
        assert!((stub.w - STUB_W).abs() < 2.0, "音乐存根宽度应保持票根比例");
        assert!(
            scene.texts.iter().any(|t| t.text == "测试区 小雨"),
            "音乐态右侧应显示天气文案"
        );
        let (_, _, mo, day, wd) = local_time_parts();
        let expected_date = compact_date_label(local_year_short(), mo, day, wd);
        assert!(
            scene.texts.iter().any(|t| t.text == expected_date),
            "音乐态右侧应完整显示日期"
        );

        // 新消息状态（无媒体）：天气特效保留，右侧显示与空闲车票一致的天气+日期文案
        ui.set_compact_view(CompactView::Clock);
        let plain_media = MediaSnapshot::default();
        ui.on_wechat_message(
            WeChatMessage {
                chat: "测试群".into(),
                text: "新消息".into(),
                unread: 1,
                ..Default::default()
            },
            t0 + Duration::from_millis(600),
        );
        for i in 0..30 {
            ui.tick(
                0.016,
                t0 + Duration::from_millis(600 + i * 16),
                None,
                &[],
                0,
                &plain_media,
                None,
                0.0,
                &controls,
            );
        }
        let scene = ui.build_scene(
            crate::model::now_unix(),
            &[],
            &[],
            0.25,
            &[0.25; 24],
            1.0,
            &plain_media,
            None,
            None,
            &controls,
        );
        let body = ui.body_rect();
        assert_eq!(scene.glass.fx, 1.0, "新消息预览时天气特效应保持");
        assert!(ui.weather_fx_animating());
        assert!(body.w > MSG_COMPACT_W + 20.0, "消息态应加宽出右侧天气栏");
        assert!(ui.show_split_clock, "新消息收起态也应保留左侧时间存根");
        let stub = ui
            .split_clock_rect(body)
            .expect("消息收起态应有车票存根");
        assert!(stub.x >= 0.0 && stub.x < body.x, "消息存根应贴在主岛左侧且不出窗口");
        assert!((stub.w - STUB_W).abs() < 2.0, "消息存根宽度应保持票根比例");
        assert!(
            scene.texts.iter().any(|t| t.text == "测试区 小雨"),
            "消息态右侧应显示天气文案"
        );
        let (_, _, mo, day, wd) = local_time_parts();
        let expected_date = compact_date_label(local_year_short(), mo, day, wd);
        assert!(
            scene.texts.iter().any(|t| t.text == expected_date),
            "消息态右侧应完整显示日期"
        );
    }

    #[test]
    fn create_music_capsule_caps_width_and_shrinks_long_lyrics() {
        let mut ui = Ui::new(false);
        ui.edge = Edge::Bottom;
        ui.weather_place = "测试区".into();
        ui.weather_desc = "晴".into();
        ui.weather_code = Some(0);
        let slot = ui.compact_weather_slot();
        assert!(slot > 0.0);

        let (min_w, min_font) = ui.compact_music_layout("未在播放");
        assert!((min_w - (MUSIC_MIN_W_CREATE + slot)).abs() < 0.01);
        assert_eq!(min_font, MUSIC_FONT);

        let long_line = "这是一句需要在收起态完整显示的特别特别长的歌词，用来确认胶囊不会把窗口撑到半屏宽";
        let (w, font) = ui.compact_music_layout(long_line);
        assert!(
            w <= MUSIC_MAX_W_CREATE + slot + 0.01,
            "w={w} should stay capped"
        );
        assert!(font >= 7.0 && font < MUSIC_FONT, "长句应缩字号而非拉长胶囊");
    }

#[test]
    fn home_weather_fx_tile_replaces_quit_and_is_clickable() {
        let mut ui = Ui::new(true);
        ui.edge = Edge::Bottom;
        ui.body_along = WIN_W * 0.5;
        let media = MediaSnapshot::default();
        let controls = ControlsState::default();
        let t0 = Instant::now();
        for i in 0..140 {
            ui.tick(
                0.016,
                t0 + Duration::from_millis(i * 16),
                None,
                &[],
                0,
                &media,
                None,
                0.0,
                &controls,
            );
        }
        let scene = ui.build_scene(
            crate::model::now_unix(),
            &[],
            &[],
            0.25,
            &[0.25; 24],
            1.0,
            &media,
            None,
            None,
            &controls,
        );
        assert!(scene.texts.iter().any(|t| t.text == "天气动效"));
        assert!(!scene.texts.iter().any(|t| t.text == "退出"));
        let hit = ui
            .hits
            .iter()
            .find(|(_, a)| *a == Action::ToggleWeatherFx)
            .map(|(r, _)| *r)
            .expect("主页天气动效磁贴应注册点击区域");
        assert_eq!(ui.hit_test(hit.cx(), hit.cy()), Some(Action::ToggleWeatherFx));
    }

    #[test]
    fn compact_music_pause_stays_clickable_without_hover_expand() {
        let mut ui = Ui::new(false);
        ui.edge = Edge::Bottom;
        ui.body_along = WIN_W * 0.5;
        ui.set_compact_view(CompactView::Music);
        let media = MediaSnapshot {
            has_session: true,
            title: "测试歌曲".into(),
            artist: "测试歌手".into(),
            playing: true,
            ..Default::default()
        };
        let controls = ControlsState::default();
        let t0 = Instant::now();
        ui.tick(0.016, t0, None, &[], 0, &media, None, 0.0, &controls);
        let zone = ui.compact_play_zone_for(ui.body_rect());
        let on_btn = (zone.x + zone.w * 0.5, zone.y + zone.h * 0.5);
        ui.tick(
            0.016,
            t0 + Duration::from_millis(10),
            Some(on_btn),
            &[],
            0,
            &media,
            None,
            0.0,
            &controls,
        );
        ui.tick(
            0.016,
            t0 + Duration::from_millis(500),
            Some(on_btn),
            &[],
            0,
            &media,
            None,
            0.0,
            &controls,
        );
        assert!(!ui.expanded_target, "悬停在暂停键上不应触发面板展开");

        let b = ui.body_rect();
        let on_lyrics = (b.x + b.w * 0.35, b.cy());
        ui.tick(
            0.016,
            t0 + Duration::from_millis(510),
            Some(on_lyrics),
            &[],
            0,
            &media,
            None,
            0.0,
            &controls,
        );
        ui.tick(
            0.016,
            t0 + Duration::from_millis(800),
            Some(on_lyrics),
            &[],
            0,
            &media,
            None,
            0.0,
            &controls,
        );
        assert!(ui.expanded_target, "移回歌词区域停留后应正常展开");
    }

    #[test]
    fn stacked_message_doubles_height_above_playing_music() {
        let mut ui = Ui::new(false);
        ui.edge = Edge::Bottom;
        ui.body_along = WIN_W * 0.5;
        ui.set_compact_view(CompactView::Music);
        let media = MediaSnapshot {
            has_session: true,
            title: "测试歌曲".into(),
            artist: "测试歌手".into(),
            playing: true,
            ..Default::default()
        };
        let controls = ControlsState::default();
        let t0 = Instant::now();
        ui.tick(0.016, t0, None, &[], 0, &media, None, 0.0, &controls);
        let before = ui.body_rect();
        assert!((before.h - COMPACT_H).abs() < 1.0);
        let bottom_before = before.y + before.h;

        let msg = WeChatMessage {
            chat: "测试群".into(),
            text: "新消息".into(),
            unread: 2,
            ..Default::default()
        };
        ui.on_wechat_message(msg, t0);
        assert!(ui.msg_stacked, "放歌时的新消息应叠在音乐胶囊上方");
        ui.tick(0.016, t0, None, &[], 0, &media, None, 0.0, &controls);
        assert!(
            (ui.sh.target - COMPACT_H * 2.0).abs() < 0.5,
            "目标高度应向上延长一倍"
        );
        // 推进弹簧让岛体长到 72
        for i in 1..=70 {
            ui.tick(
                0.016,
                t0 + Duration::from_millis(i * 16),
                None,
                &[],
                0,
                &media,
                None,
                0.0,
                &controls,
            );
        }
        let stacked = ui.body_rect();
        assert!(stacked.h > COMPACT_H * 2.0 - 1.5 && stacked.h < COMPACT_H * 2.0 + 3.0);
        assert!(
            ((stacked.y + stacked.h) - bottom_before).abs() < 0.8,
            "底边吸附时岛体应向上延长，底边保持不动"
        );
        // 上方预览行属于消息区，下方基础行仍属于音乐胶囊
        let top_pt = (stacked.cx(), stacked.y + COMPACT_H * 0.5);
        let base_row = ui.compact_base_row(&stacked, true);
        let base_pt = (stacked.cx(), base_row.cy());
        assert!(ui.msg_clickable(top_pt.0, top_pt.1, &[]));
        assert!(!ui.msg_clickable(base_pt.0, base_pt.1, &[]));

        // 悬停消息预览区：正文继续展开，悬停区稳定不抖动
        for i in 0..45 {
            ui.tick(
                0.016,
                t0 + Duration::from_millis(1200 + i * 16),
                Some(top_pt),
                &[],
                0,
                &media,
                None,
                0.0,
                &controls,
            );
        }
        assert!(ui.msg_hover);
        assert!(ui.sh.target > COMPACT_H * 2.0 + MSG_DETAIL_H - 0.5);
        let hovered = ui.body_rect();
        assert!(hovered.h > COMPACT_H * 2.0 + MSG_DETAIL_H - 4.0);
        assert!((hovered.y + hovered.h - bottom_before).abs() < 0.8);

        ui.dismiss_msg_preview();
        for i in 0..80 {
            ui.tick(
                0.016,
                t0 + Duration::from_millis(2000 + i * 16),
                None,
                &[],
                0,
                &media,
                None,
                0.0,
                &controls,
            );
        }
        let after = ui.body_rect();
        assert!((after.h - COMPACT_H).abs() < 1.5, "消息收起后回到单行高度");
        assert_eq!(ui.compact_view, CompactView::Music, "底部音乐视图保留");
    }

    #[test]
    fn media_starting_during_single_message_stacks_into_extra_row() {
        let mut ui = Ui::new(false);
        ui.edge = Edge::Bottom;
        ui.body_along = WIN_W * 0.5;
        let media = MediaSnapshot {
            has_session: true,
            title: "视频标题".into(),
            artist: "up主".into(),
            playing: true,
            ..Default::default()
        };
        let controls = ControlsState::default();
        let t0 = Instant::now();
        ui.tick(0.016, t0, None, &[], 0, &media, None, 0.0, &controls);
        ui.on_wechat_message(
            WeChatMessage {
                chat: "测试".into(),
                text: "来了".into(),
                ..Default::default()
            },
            t0,
        );
        assert!(!ui.msg_stacked, "空闲时钟态下消息仍是单行卡片");
        ui.tick(
            0.016,
            t0 + Duration::from_millis(16),
            None,
            &[],
            0,
            &media,
            None,
            0.0,
            &controls,
        );
        assert!(!ui.msg_stacked);
        assert!((ui.sh.target - COMPACT_H).abs() < 0.5);

        // 媒体开始播放：底部切到媒体胶囊，消息自动叠到上方
        ui.set_compact_view(CompactView::Music);
        ui.tick(
            0.016,
            t0 + Duration::from_millis(32),
            None,
            &[],
            0,
            &media,
            None,
            0.0,
            &controls,
        );
        assert!(ui.msg_stacked, "新媒体预览到来后应与消息形成叠层");
        assert!((ui.sh.target - COMPACT_H * 2.0).abs() < 0.5);
    }

    #[test]
    fn home_lyric_rows_wrap_translate_and_scroll_monotonically() {
        let lyr = Lyrics::new(
            vec![
                (0.0, "第一句".into()),
                (
                    5.0,
                    "这是一句足够长会被自动折成两行显示的歌词测试文本".into(),
                ),
                (10.0, "".into()),
            ],
            vec![
                (0.0, "第一句翻译".into()),
                (
                    5.0,
                    "a fairly long translation line that should wrap".into(),
                ),
            ],
        )
        .unwrap();
        let rows = home_lyric_rows(&lyr);
        assert_eq!(rows.len(), 3);
        assert_eq!(rows[0].orig, vec!["第一句".to_string()]);
        assert!(!rows[0].trans.is_empty());
        assert!(rows[1].orig.len() >= 2, "长句应折行");
        assert!(rows[1].height > rows[0].height);
        for line in &rows[1].orig {
            assert!(estimate_text_width(line, HOME_LYRIC_FONT) <= HOME_LYRIC_TEXT_W + 0.01);
        }
        assert_eq!(rows[2].orig, vec!["♪".to_string()]);
        let t0 = home_lyric_scroll_target(&rows, 0);
        let t1 = home_lyric_scroll_target(&rows, 1);
        let t2 = home_lyric_scroll_target(&rows, 2);
        assert!(t1 > t0 + 20.0);
        assert!(t2 > t1 + 20.0);
        assert_eq!(home_lyric_scroll_target(&rows, -1), t0);

        let english = Lyrics::new(
            vec![(0.0, "I have you all to myself tonight".into())],
            Vec::new(),
        )
        .unwrap();
        let erows = home_lyric_rows(&english);
        assert!(erows[0].orig.len() <= 2);
        let words: Vec<&str> = erows[0]
            .orig
            .iter()
            .flat_map(|l| l.split_whitespace())
            .collect();
        assert_eq!(
            words,
            vec!["I", "have", "you", "all", "to", "myself", "tonight"],
            "英文歌词不应把单词拦腰截断"
        );
        for line in &erows[0].orig {
            assert!(estimate_text_width(line, HOME_LYRIC_FONT) <= HOME_LYRIC_TEXT_W + 0.01);
        }
    }

    #[test]
    fn nav_bar_pixel_frames_step_at_20hz_and_stay_inside_glass() {
        let render_nav_only = |ui: &Ui| -> (Vec<crate::gfx::ShapeInstance>, Vec<TextSpec>, Rect) {
            let body = ui.body_rect();
            let mut shapes = Vec::new();
            let mut images = Vec::new();
            let mut texts = Vec::new();
            let mut hits = Vec::new();
            if ui.nav_px_visible() && body.h >= 50.5 {
                let nav_top = body.y + body.h - (PAD - 2.0) - NAV_H;
                let dx = (body.cx() - (PANEL_X + PANEL_W * 0.5)).round();
                let dy = (nav_top - NAV_Y).round();
                let mut np = Painter {
                    shapes: &mut shapes,
                    images: &mut images,
                    texts: &mut texts,
                    hits: &mut hits,
                    scale: 1.0,
                    alpha: 1.0,
                    ox: dx,
                    oy: dy,
                    hover: None,
                    ink_lums: None,
                    ink_global_lum: 0.25,
                };
                ui.paint_nav_bar(&mut np, (body.w - 12.0).max(4.0), &[], &[]);
            }
            (shapes, texts, body)
        };

        for edge in [Edge::Top, Edge::Bottom] {
            let mut ui = Ui::new(false);
            ui.edge = edge;
            let media = MediaSnapshot::default();
            let controls = ControlsState::default();
            let t0 = Instant::now();

            ui.begin_expand(t0);
            let mut prev_pos = ui.nav_px_pos;
            let mut steps_seen = 0;
            let mut mid_frames = 0;
            for i in 1..=90 {
                let now = t0 + Duration::from_millis(i * 16);
                let inside = {
                    let z = ui.expanded_stamp_target_rect();
                    (z.cx(), z.cy())
                };
                ui.tick(0.016, now, Some(inside), &[], 0, &media, None, 0.0, &controls);
                if ui.nav_px_pos != prev_pos {
                    steps_seen += 1;
                    prev_pos = ui.nav_px_pos;
                }
                let (shapes, texts, body) = render_nav_only(&ui);
                for t in &texts {
                    assert!(!t.text.contains('…'), "像素展开途中不应出现省略号：{}", t.text);
                    if t.font == 1 {
                        assert!((t.size - 15.0).abs() < 0.01, "抽帧途中图标字号固定 15");
                    }
                }
                if ui.nav_px_visible() && body.h >= 50.5 {
                    mid_frames += 1;
                    for s in &shapes {
                        // 像素风所有色块严格整数像素对齐
                        if s.params[3].abs() < 1e-4 && s.params[0].fract().abs() < 1e-4 && s.rect[2] >= 8.0 && s.rect[3] >= 8.0 {
                            for v in s.rect {
                                assert!((v - v.round()).abs() < 1e-3, "{edge:?} 非整数像素色块: {:?}", s.rect);
                            }
                        }
                        // 色块整体留在当前玻璃体内（上下 0.5px 容差）
                        assert!(
                            s.rect[1] >= body.y - 0.5 && s.rect[1] + s.rect[3] <= body.y + body.h + 0.5,
                            "{edge:?} 像素块超出玻璃：rect={:?}, body_bottom={:.1}, body_h={:.1}",
                            s.rect,
                            body.y,
                            body.y + body.h
                        );
                    }
                    for t in &texts {
                        assert!(
                            t.y >= body.y - 0.5 && t.y + t.line_h <= body.y + body.h + 0.5,
                            "{edge:?} 文字超出玻璃：y={:.1}, body=({:.1},{:.1})",
                            t.y,
                            body.y,
                            body.h
                        );
                    }
                }
            }
            assert!(steps_seen >= 5, "展开应经历多个离散像素关键帧，实际 {steps_seen} 步");
            assert!(mid_frames >= 15, "应有充足中间帧检查，实际 {mid_frames}");
            assert!(
                ui.nav_px_pos.iter().all(|&p| p == NAV_PX_MAX) && ui.nav_px_bg == NAV_PX_BG_PAIRS,
                "展开完成后所有像素块应落位"
            );

            // 收起：真实 build_scene 不保留点击热区，且像素块先收拢再消失
            ui.begin_collapse();
            let t1 = t0 + Duration::from_secs(2);
            let mut saw_retract = false;
            let mut close_drawn_frames = 0u32;
            let mut gem_frames = 0u32;
            let mut gone_at: [Option<usize>; 7] = [None; 7];
            for i in 1..=60 {
                let now = t1 + Duration::from_millis(i * 16);
                ui.tick(0.016, now, None, &[], 0, &media, None, 0.0, &controls);
                for k in 0..7 {
                    if ui.nav_px_pos[k] == 0 && gone_at[k].is_none() {
                        gone_at[k] = Some(i as usize);
                    }
                }
                let body_now = ui.body_rect();
                // 凡 nav_px_visible 为真时都必须满足 build_scene 的绘制高度门槛，保证每一帧像素收起都真的上屏
                if ui.nav_px_visible() {
                    assert!(
                        body_now.h >= 50.5,
                        "{edge:?} 像素收起尚未结束时玻璃高度已跌破绘制门槛：h={:.1}",
                        body_now.h
                    );
                    close_drawn_frames += 1;
                    if (0..7).any(|k| ui.nav_px_pos[k] > 0 && ui.nav_px_pos[k] <= 2) {
                        gem_frames += 1;
                    }
                }
                // 同一帧内任意两个按钮像素块绝不重叠（各自留在槽位车道内收缩）
                let base_cx = (PANEL_X + PANEL_W * 0.5).round();
                let max_bar_w = (body_now.w - 12.0).max(4.0);
                let nav_bg = nav_px_nav_bg(ui.nav_px_bg, max_bar_w, base_cx);
                let contain = |r: Rect| nav_px_contain(r, nav_bg, ui.nav_px_bg);
                let irs = nav_px_item_rects(
                    &ui.nav_px_pos,
                    !ui.expanded_target,
                    base_cx,
                    &ui.nav_paint_rects(),
                    &nav_shortcut_rects(),
                    &contain,
                );
                let present: Vec<(usize, Rect)> =
                    irs.iter().enumerate().filter_map(|(k, r)| r.map(|rr| (k, rr))).collect();
                for a in 0..present.len() {
                    for b in (a + 1)..present.len() {
                        let (ia, ra) = present[a];
                        let (ib, rb) = present[b];
                        if ui.expanded_target {
                            continue;
                        }
                        let overlap_x = (ra.x + ra.w).min(rb.x + rb.w) - ra.x.max(rb.x);
                        let overlap_y = (ra.y + ra.h).min(rb.y + rb.h) - ra.y.max(rb.y);
                        assert!(
                            overlap_x <= 0.01 || overlap_y <= 0.01,
                            "{edge:?} 收起第 {i} 帧按钮块重叠：item {ia} {:?} 与 item {ib} {:?}",
                            ra, rb
                        );
                    }
                }
                let _scene = ui.build_scene(
                    crate::model::now_unix(),
                    &[],
                    &[],
                    0.25,
                    &[0.25; 24],
                    1.0,
                    &media,
                    None,
                    None,
                    &controls,
                );
                assert!(
                    !ui.hits.iter().any(|(_, a)| matches!(
                        a,
                        Action::Nav(_) | Action::Screenshot | Action::ScreenRecord
                    )),
                    "收起途中不应保留 Tab 栏或快捷按钮点击热区"
                );
                if ui.nav_px_bg > 0 && ui.nav_px_bg < NAV_PX_BG_PAIRS {
                    saw_retract = true;
                }
                let (shapes, texts, _) = render_nav_only(&ui);
                for t in &texts {
                    assert!(!t.text.contains('…'), "像素收起途中不应出现省略号");
                }
                for s in &shapes {
                    if s.params[3].abs() < 1e-4 && s.params[0].fract().abs() < 1e-4 && s.rect[2] >= 8.0 && s.rect[3] >= 8.0 {
                        for v in s.rect {
                            assert!((v - v.round()).abs() < 1e-3, "收起非整数像素色块: {:?}", s.rect);
                        }
                    }
                }
            }
            assert!(saw_retract, "收起时底栏应按砖块向中线收缩");
            assert!(
                close_drawn_frames >= 16,
                "{edge:?} 收起像素过程上屏帧数不足（要求至少 0.25s 持续可见）：{close_drawn_frames}"
            );
            assert!(gem_frames >= 3, "{edge:?} 收起应经历像素晶石收尾关键帧：{gem_frames}");
            // 外侧槽位不晚于内侧槽位消失（严格外圈先收、中心最后收）
            // 用真实车道中心比较距离，避免硬编码
            let real_cx: [f32; 7] = std::array::from_fn(|k| ui.nav_px_item_base_cx(k));
            let bar_center = (PANEL_X + PANEL_W * 0.5).round();
            for a in 0..7 {
                for b in 0..7 {
                    let da = (real_cx[a] - bar_center).abs();
                    let db = (real_cx[b] - bar_center).abs();
                    if da > db + 20.0 {
                        assert!(
                            gone_at[a].unwrap_or(999) <= gone_at[b].unwrap_or(999),
                            "{edge:?} 外圈 item {a}（dist={da:.0}）应不晚于内圈 item {b}（dist={db:.0}）消失：{:?} vs {:?}",
                            gone_at[a], gone_at[b]
                        );
                    }
                }
            }
            assert!(
                ui.nav_px_pos.iter().all(|&p| p == 0) && ui.nav_px_bg == 0,
                "收起完成后所有像素块应消失"
            );
        }
    }

    #[test]
    fn nav_bar_pixel_wave_goes_center_out_on_open_and_outer_in_on_close() {
        let mut ui = Ui::new(false);
        let media = MediaSnapshot::default();
        let controls = ControlsState::default();
        let t0 = Instant::now();
        ui.tick(0.016, t0, None, &[], 0, &media, None, 0.0, &controls);
        assert_eq!(ui.nav_px_bg, 0);

        ui.begin_expand(t0);
        let inside = {
            let z = ui.expanded_stamp_target_rect();
            (z.cx(), z.cy())
        };
        let mut saw_center_before_outer = false;
        for i in 1..=100 {
            let now = t0 + Duration::from_millis(i * 16);
            ui.tick(0.016, now, Some(inside), &[], 0, &media, None, 0.0, &controls);
            // 中心项（索引 1、2 离中线最近）已经出现时，最左侧录制/截图快捷键尚未出现 → 中心向外波浪
            if (ui.nav_px_pos[1] > 0 || ui.nav_px_pos[2] > 0) && ui.nav_px_pos[6] == 0 {
                saw_center_before_outer = true;
            }
        }
        assert!(saw_center_before_outer, "展开时中心像素块应先于外侧快捷按钮出现");

        ui.begin_collapse();
        let t1 = t0 + Duration::from_millis(1700);
        let mut drop_frame = [0i32; NAV_PX_ITEMS];
        let mut f = 0i32;
        for i in 1..=100 {
            let now = t1 + Duration::from_millis(i * 16);
            let before = ui.nav_px_pos;
            ui.tick(0.016, now, None, &[], 0, &media, None, 0.0, &controls);
            if ui.nav_px_pos != before {
                f += 1;
                for k in 0..NAV_PX_ITEMS {
                    if drop_frame[k] == 0 && ui.nav_px_pos[k] < before[k] {
                        drop_frame[k] = f;
                    }
                }
            }
        }
        // 最外侧两个快捷按钮（5、6）都比中心项（1、2）更早开始收拢
        assert!(drop_frame[5] > 0 && drop_frame[5] < drop_frame[1], "{drop_frame:?}");
        assert!(drop_frame[6] > 0 && drop_frame[6] < drop_frame[2], "{drop_frame:?}");
        assert!(ui.nav_px_pos.iter().all(|&p| p == 0) && !ui.nav_px_visible());
    }

    #[test]
    fn nav_shortcuts_fit_left_gutter_and_register_hits() {
        let rects = nav_shortcut_rects();
        let nav_bg = Rect::new(
            PANEL_X + PAD - 4.0,
            NAV_Y - 4.0,
            PANEL_W - 2.0 * (PAD - 4.0),
            NAV_H + 8.0,
        );
        let nav_top = NAV_Y;
        let nav_bottom = NAV_Y + NAV_H;
        for r in rects {
            assert!(r.x >= nav_bg.x && r.x + r.w <= nav_bg.x + nav_bg.w);
            assert!(r.y >= nav_top && r.y + r.h <= nav_bottom);
        }
        let tabs = nav_slot_rects();
        assert!(
            rects[1].x + rects[1].w + 8.0 <= tabs[0].x,
            "shortcut group should stay clear of first nav tab"
        );
        for (i, w) in tabs.iter().enumerate() {
            assert!((w.w - NAV_SLOT_W).abs() < 0.01, "all 5 tab slots must share fixed width");
            assert!((w.h - NAV_H).abs() < 0.01);
            assert!((w.y - NAV_Y).abs() < 0.01);
            if i > 0 {
                assert!(w.x - (tabs[i - 1].x + tabs[i - 1].w) >= NAV_SLOT_GAP - 0.01, "slots must not overlap");
            }
        }
        assert!(rects[0].w - rects[0].h == NAV_SHORTCUT_W - NAV_SHORTCUT_H);
        assert!(((rects[0].y + rects[0].h * 0.5) - (tabs[0].y + NAV_INNER_H * 0.5 + 2.0)).abs() <= 2.0);

        let mut ui = Ui::new(true);
        ui.edge = Edge::Bottom;
        let media = MediaSnapshot::default();
        let controls = ControlsState::default();
        let t0 = Instant::now();
        ui.tick(0.016, t0, None, &[], 0, &media, None, 0.0, &controls);
        let scene = ui.build_scene(
            crate::model::now_unix(),
            &[],
            &[],
            0.25,
            &[0.25; 24],
            1.0,
            &media,
            None,
            None,
            &controls,
        );
        assert!(scene.texts.iter().any(|t| t.text == "截图"));
        assert!(scene.texts.iter().any(|t| t.text == "录制"));
        for (action, label) in [(Action::Screenshot, "截图"), (Action::ScreenRecord, "录制")] {
            let hit = ui
                .hits
                .iter()
                .find(|(_, a)| *a == action)
                .map(|(r, _)| *r)
                .unwrap_or_else(|| panic!("{label} 快捷按钮应注册点击区域"));
            assert_eq!(ui.hit_test(hit.cx(), hit.cy()), Some(action));
        }
    }

    #[test]
    fn home_layout_columns_share_edges_and_controls_dont_overlap() {
        let base_panel = home_base_panel();
        let c = content_rect(base_panel);
        let g = home_grid(base_panel);
        assert!((g.media_card.y - c.y).abs() < 0.01 && (g.lyric_card.y - c.y).abs() < 0.01);
        assert!(((g.media_card.y + g.media_card.h) - (c.y + c.h)).abs() < 0.01);
        assert!(((g.lyric_card.y + g.lyric_card.h) - (c.y + c.h)).abs() < 0.01);
        assert!((g.quick[0].y - c.y).abs() < 0.01);
        assert!(((g.quick[2].y + g.quick[2].h) - (c.y + c.h)).abs() < 0.01);
        assert!(((g.quick[2].x + g.quick[2].w) - (c.x + c.w)).abs() < 0.01);
        assert!((g.lyric_card.x - (g.media_card.x + g.media_card.w) - HOME_COL_GAP).abs() < 0.01);
        assert!((g.quick[0].x - (g.lyric_card.x + g.lyric_card.w) - HOME_COL_GAP).abs() < 0.01);
        for i in 1..3 {
            assert!((g.quick[i].y - (g.quick[i - 1].y + g.quick[i - 1].h) - HOME_COL_GAP).abs() < 0.01);
            assert!((g.quick[i].h - g.quick[0].h).abs() < 0.01);
        }

        let mut ui = Ui::new(true);
        ui.edge = Edge::Top;
        ui.body_along = WIN_W * 0.5;
        let media = MediaSnapshot {
            has_session: true,
            app_id: "qa".into(),
            app_name: "QA".into(),
            title: "这是一首名字特别特别长用来验证主页标题不会换行也不会撑破卡片的测试歌曲".into(),
            artist: "Plume & Friends Long Artist Name".into(),
            album: "QA".into(),
            playing: true,
            position: 72.0,
            duration: 240.0,
            stamp: crate::model::now_unix(),
            can_prev: true,
            can_next: true,
            song_id: "qa1".into(),
            source: "qa".into(),
        };
        let lyr = crate::lyrics::Lyrics::new(
            vec![
                (0.0, "晚风把云吹成了海".to_string()),
                (60.0, "我把没说完的话折成纸船顺着夜色慢慢漂向远方".to_string()),
                (120.0, "窗台的月光轻轻落在指尖".to_string()),
            ],
            vec![(60.0, "Fold the unsaid into a paper boat".to_string())],
        );
        let controls = ControlsState::default();
        let t0 = Instant::now();
        for i in 0..150 {
            ui.tick(
                0.016,
                t0 + Duration::from_millis(i * 16),
                None,
                &[],
                0,
                &media,
                lyr.as_ref(),
                crate::model::now_unix(),
                &controls,
            );
        }
        let scene = ui.build_scene(
            crate::model::now_unix(),
            &[],
            &[],
            0.25,
            &[0.25; 24],
            1.0,
            &media,
            lyr.as_ref(),
            None,
            &controls,
        );
        for t in &scene.texts {
            if t.font != 1 {
                assert!(
                    estimate_text_width(&t.text, t.size) <= t.max_w + 2.0,
                    "text overflows max_w: {} ({} > {})",
                    t.text, estimate_text_width(&t.text, t.size), t.max_w
                );
            }
        }
        assert!(scene.texts.iter().any(|t| t.text.ends_with('…') && t.size == 13.0), "超长标题应省略号截断");

        let find_hit = |a: Action| -> Rect {
            ui.hits.iter().find(|(_, x)| *x == a).map(|(r, _)| *r).unwrap_or_else(|| panic!("missing hit {:?}", a))
        };
        let seek_h = find_hit(Action::SeekZone);
        let prev_h = find_hit(Action::MediaPrev);
        let play_h = find_hit(Action::MediaPlayPause);
        let next_h = find_hit(Action::MediaNext);
        for (name, a, b) in [
            ("seek-prev", seek_h, prev_h),
            ("seek-play", seek_h, play_h),
            ("seek-next", seek_h, next_h),
            ("prev-play", prev_h, play_h),
            ("play-next", play_h, next_h),
            ("prev-next", prev_h, next_h),
        ] {
            let ox = (a.x + a.w).min(b.x + b.w) - a.x.max(b.x);
            let oy = (a.y + a.h).min(b.y + b.h) - a.y.max(b.y);
            assert!(ox <= 0.01 || oy <= 0.01, "hit overlap {name}: {:?} {:?}", a, b);
        }
        for (act, r) in [(Action::MediaPrev, prev_h), (Action::MediaPlayPause, play_h), (Action::MediaNext, next_h)] {
            assert_eq!(ui.hit_test(r.cx(), r.cy()), Some(act), "hit_test must match button center");
        }
        assert!((prev_h.cy() - play_h.cy()).abs() < 0.01 && (next_h.cy() - play_h.cy()).abs() < 0.01);
        let mc = ui.home_media_rect_actual();
        assert!(((prev_h.cx() + next_h.cx()) * 0.5 - play_h.cx()).abs() < 1.0, "prev/next symmetric about play");
        assert!((play_h.cx() - mc.cx()).abs() < 1.5, "transport group centered on media card");

        let s = g.seek_bar;
        assert!((seek_fraction(s.x) - 0.0).abs() < 1e-6);
        assert!((seek_fraction(s.cx()) - 0.5).abs() < 1e-6);
        assert!((seek_fraction((s.x + s.w)) - 1.0).abs() < 1e-6);

        for act in [Action::TogglePin, Action::GoHome, Action::ToggleWeatherFx] {
            let r = find_hit(act);
            assert_eq!(ui.hit_test(r.cx(), r.cy()), Some(act));
        }
        assert!(scene.texts.iter().any(|t| t.text == "天气动效"));
        assert!(scene.texts.iter().any(|t| t.text == "回原点"));
        for (pg, _, label) in NAV_TABS {
            assert!(scene.texts.iter().any(|t| t.text == label && t.font == 0), "tab label {label} always visible");
            let r = find_hit(Action::Nav(pg));
            assert_eq!(ui.hit_test(r.cx(), r.cy()), Some(Action::Nav(pg)));
        }
    }

    #[test]
    fn nav_slots_stay_fixed_when_switching_and_hovering() {
        let mut ui = Ui::new(true);
        ui.edge = Edge::Bottom;
        ui.body_along = WIN_W * 0.5;
        let media = MediaSnapshot::default();
        let controls = ControlsState::default();
        let t0 = Instant::now();
        for i in 0..120 {
            ui.tick(0.016, t0 + Duration::from_millis(i * 16), None, &[], 0, &media, None, 0.0, &controls);
        }
        let before = ui.nav_settled_rects();
        ui.set_page(Page::Settings);
        for i in 120..260 {
            ui.tick(0.016, t0 + Duration::from_millis(i * 16), None, &[], 0, &media, None, 0.0, &controls);
        }
        let after = ui.nav_settled_rects();
        let painted = ui.nav_paint_rects();
        for i in 0..5 {
            assert!((after[i].x - before[i].x).abs() < 0.01, "slot x must not move on tab switch");
            assert!((after[i].w - before[i].w).abs() < 0.01, "slot w must not change on tab switch");
            assert!((painted[i].x - before[i].x).abs() < 0.01, "painted slot must equal settled slot");
        }

        // 把光标放在“控制”槽中心连续 tick：悬停命中不丢失、切到 Controls 后槽位不动
        let (dx, dy) = ui.content_offset();
        let target = before[3].shift(dx, dy);
        for i in 260..340 {
            ui.tick(0.016, t0 + Duration::from_millis(i * 16), Some((target.cx(), target.cy())), &[], 0, &media, None, 0.0, &controls);
        }
        assert_eq!(ui.page, Page::Controls, "hover on Controls slot must switch page");
        assert_eq!(ui.nav_hover_idx, Some(3), "cursor stays on the same fixed slot after switching");

        // 收起途中不注册任何 Tab/快捷键点击热区
        ui.pinned = false;
        ui.begin_collapse();
        // pinned=false 下 begin_collapse 保持收起目标
        for i in 340..380 {
            ui.tick(0.016, t0 + Duration::from_millis(i * 16), None, &[], 0, &media, None, 0.0, &controls);
            assert!(!ui.expanded_target, "非驻留态收起目标不应被自动拉回展开");
            let _ = ui.build_scene(crate::model::now_unix(), &[], &[], 0.25, &[0.25; 24], 1.0, &media, None, None, &controls);
            assert!(!ui.hits.iter().any(|(_, a)| matches!(a, Action::Nav(_) | Action::Screenshot | Action::ScreenRecord)));
        }
    }

    #[test]
    fn controls_page_renders_title_above_controls_in_both_themes() {
        let media = MediaSnapshot::default();
        let controls = ControlsState::default();
        let t0 = Instant::now();
        {
            
            let mut ui = Ui::new(true);
            ui.edge = Edge::Bottom;
            ui.set_page(Page::Controls);
            for i in 0..120 {
                ui.tick(
                    0.016,
                    t0 + Duration::from_millis(i * 16),
                    None,
                    &[],
                    0,
                    &media,
                    None,
                    0.0,
                    &controls,
                );
            }
            let scene = ui.build_scene(
                crate::model::now_unix(),
                &[],
                &[],
                0.25,
                &[0.25; 24],
                1.0,
                &media,
                None,
                None,
                &controls,
            );
            let title = scene
                .texts
                .iter()
                .find(|t| t.text == "控制" && t.size > 14.0)
                .unwrap_or_else(|| panic!("控制页顶部应显示「控制」页标题"));
            let (vol, _) = ui.control_slider_rects();
            let (dx, dy) = ui.content_offset();
            let first_tile = controls_tile_rects_for(true).0.shift(dx, dy);
            assert!(
                title.y + title.line_h <= vol.y + 0.01,
                "控制页标题不应压住音量滑条（标题底 {:.1}，滑条顶 {:.1}）",
                title.y + title.line_h,
                vol.y
            );
            assert!(
                title.y + title.line_h <= first_tile.y + 0.01,
                "控制页标题不应压住右侧磁贴"
            );
        }
    }

    #[test]
    fn all_tabs_keep_same_panel_and_nav_height() {
        let pages = [
            Page::Home,
            Page::Downloads,
            Page::Stash,
            Page::Controls,
            Page::Settings,
        ];
        let base = panel_h_for(Page::Home, false);
        for page in pages {
            for has_items in [false, true] {
                assert!(
                    (panel_h_for(page, has_items) - base).abs() < 0.001,
                    "{page:?}（stash_has_items={has_items}）展开高度应与其它 Tab 一致"
                );
            }
        }
        // 顶边吸附时面板顶固定在 0，高度一致 => 导航栏 y 不随切 Tab 改变
        let nav_ys: Vec<f32> = pages
            .iter()
            .map(|&page| {
                let mut ui = Ui::new(true);
                ui.edge = Edge::Top;
                ui.set_page(page);
                let (_, dy) = ui.content_offset();
                NAV_Y + dy
            })
            .collect();
        for y in &nav_ys {
            assert!(
                (*y - nav_ys[0]).abs() < 0.001,
                "顶边吸附切 Tab 时导航栏纵向位置不应跳动：{nav_ys:?}"
            );
        }
    }

    #[test]
    fn capture_settings_keep_tab_height_and_scroll_overflow_pages() {
        let mut ui = Ui::new(true);
        ui.edge = Edge::Top;
        ui.set_page(Page::Controls);
        ui.capture_settings_open = true;
        assert!(
            (ui.panel_h_target() - panel_h_for(Page::Home, false)).abs() < 0.001,
            "捕获设置展开高度应与其他 Tab 一致"
        );
        let (_, base_dy) = ui.content_offset();
        let nav_y_before = NAV_Y + base_dy;

        // 截图 tab：5 行 -> 2 页，滚轮/滚动条页码都夹紧到 1
        ui.set_capture_tab(0);
        assert_eq!(ui.capture_settings_max_page(), 1);
        ui.capture_scroll_to(9);
        assert_eq!(ui.capture_scroll, 1);
        ui.capture_scroll_to(0);
        ui.scroll_capture_settings(1);
        assert_eq!(ui.capture_scroll, 1);
        ui.scroll_capture_settings(5);
        assert_eq!(ui.capture_scroll, 1);

        // 滤镜 tab：6 行 -> 2 页；录制/输出 4 行 -> 单页
        ui.set_capture_tab(2);
        assert_eq!(ui.capture_settings_max_page(), 1);
        assert_eq!(ui.capture_scroll, 0, "切换设置子页时回到顶部");
        assert_eq!(capture_tab_row_count(2), 6);
        ui.set_capture_tab(1);
        assert_eq!(ui.capture_settings_max_page(), 0);
        ui.scroll_capture_settings(1);
        assert_eq!(ui.capture_scroll, 0);
        ui.set_capture_tab(3);
        assert_eq!(ui.capture_settings_max_page(), 0);

        let (_, dy) = ui.content_offset();
        assert!((NAV_Y + dy - nav_y_before).abs() < 0.001);
    }
    #[test]
    fn create_theme_scene_is_pure_pixel_geometry() {
        let assert_px_shapes = |shapes: &[ShapeInstance], label: &str| {
            for s in shapes {
                assert_eq!(s.params[0], 0.0, "{label} 像素色块不得有圆角: {s:?}");
                assert_eq!(s.params[3], 0.0, "{label} 像素色块不得旋转: {s:?}");
                for v in s.rect {
                    assert!(v.fract().abs() < 1e-4, "{label} 物理像素坐标须为整数: {}", v);
                }
            }
        };

        // 1) 基础像素原语几何合法性
        {
            let mut shapes = Vec::new();
            let mut images = Vec::new();
            let mut texts = Vec::new();
            let mut hits = Vec::new();
            let mut p = Painter {
                shapes: &mut shapes,
                images: &mut images,
                texts: &mut texts,
                hits: &mut hits,
                scale: 1.0,
                alpha: 1.0,
                ox: 0.5,
                oy: 0.25,
                hover: None,
                ink_lums: None,
                ink_global_lum: 0.3,
            };
            p.px_box(Rect::new(3.3, 5.7, 80.4, 30.2), CR_PAPER_LIGHT, CR_CREAM, CR_PARCH_SH, CR_OUTLINE);
            p.px_box(Rect::new(3.0, 40.0, 8.0, 8.0), CR_BRASS, CR_BRASS_HI, CR_BRASS_DARK, CR_OUTLINE);
            p.px_inset(Rect::new(100.2, 5.0, 120.0, 28.0), CR_PARCH_SH);
            p.px_meter_bar(Rect::new(100.0, 40.0, 120.0, 8.0), 0.43, CR_BRASS, CR_BRASS_DEEP);
            p.hatch(50.0, 60.0, 3, 5.0, 8.0, CR_BRASS_DEEP);
            p.button(Rect::new(240.0, 5.0, 64.0, 28.0), "测试", Action::CaptureSettings, true);
            p.button(Rect::new(240.0, 40.0, 64.0, 28.0), "悬停", Action::CaptureSettings, false);
            assert!(!shapes.is_empty());
            assert_px_shapes(&shapes, "px primitives");
        }

        // 2) 展开态 5 个 Tab + 捕获设置各子页 + 展开像素动效途中帧 + 收起紧凑态
        let mut ui = Ui::new(false);
        ui.edge = Edge::Top;
        ui.body_along = WIN_W * 0.5;
        ui.set_compact_view(CompactView::Clock);
        let media = MediaSnapshot::default();
        let controls = ControlsState::default();
        let t0 = Instant::now();
        // 固定展开并跑到稳态，确保下面检查的是真正展开后的各 Tab（天气图标移除后，收起空闲票面只剩文字，没有像素色块）
        ui.pinned = true;
        for i in 0..120 {
            ui.tick(0.016, t0 + Duration::from_millis(i * 16), None, &[], 0, &media, None, 0.0, &controls);
        }
        assert!(ui.expanded_target, "各 Tab 场景检查前应处于展开稳态");

        let check_scene = |ui: &mut Ui, label: &str| {
            let scene = ui.build_scene(
                crate::model::now_unix(),
                &[],
                &[],
                0.25,
                &[0.25; 24],
                1.0,
                &media,
                None,
                None,
                &controls,
            );
            assert_eq!(scene.glass.radii, [0.0, 0.0, 0.0, 0.0], "{label} 玻璃外圆角应为 0");
            assert_px_shapes(&scene.shapes, label);
            if label != "nav pixel anim frame" && label != "collapse pixel anim frame" {
                assert!(!scene.shapes.is_empty(), "{label} 稳态场景应有像素色块");
            }
            for im in &scene.images {
                assert_eq!(im.params[0], 0.0, "{label} 封面图片不得圆角");
                for v in im.rect {
                    assert!(v.fract().abs() < 1e-4, "{label} 封面物理坐标须整数");
                }
            }
        };

        for page in [Page::Home, Page::Downloads, Page::Stash, Page::Controls, Page::Settings] {
            ui.page = page;
            ui.capture_settings_open = false;
            ui.tick(0.016, t0 + Duration::from_secs(2), None, &[], 0, &media, None, 0.0, &controls);
            check_scene(&mut ui, "expanded tab");
            // 悬停热区后再画一帧（覆盖 hovered 卡片/按钮像素样式）
            let hover_pt = ui.hits.first().map(|(r, _)| (r.cx(), r.cy()));
            if let Some((hx, hy)) = hover_pt {
                ui.tick(0.016, t0 + Duration::from_secs(2) + Duration::from_millis(50), Some((hx, hy)), &[], 0, &media, None, 0.0, &controls);
                check_scene(&mut ui, "expanded tab hovered");
            }
        }

        ui.page = Page::Controls;
        ui.capture_settings_open = true;
        for sub in 0..3u8 {
            ui.capture_tab = sub;
            for page_idx in 0..3usize {
                ui.capture_scroll = page_idx;
                check_scene(&mut ui, "capture settings page");
            }
        }
        ui.capture_settings_open = false;

        // 展开/收起像素砖块动效全途中帧
        ui.page = Page::Home;
        ui.begin_expand(t0 + Duration::from_secs(10));
        for i in 1..=40 {
            ui.tick(0.05, t0 + Duration::from_secs(10) + Duration::from_millis(i * 50), None, &[], 0, &media, None, 0.0, &controls);
            check_scene(&mut ui, "nav pixel anim frame");
        }
        ui.begin_collapse();
        for i in 1..=40 {
            ui.tick(0.05, t0 + Duration::from_secs(12) + Duration::from_millis(i * 50), None, &[], 0, &media, None, 0.0, &controls);
            check_scene(&mut ui, "collapse pixel anim frame");
        }
    }
    #[test]
    fn create_texts_fit_max_width_without_wrapping() {
        // cosmic-text 的 max_w 是折行宽度：所有单行标签文字宽必须 <= max_w，避免折行叠到邻字
        let mut ui = Ui::new(false);
        ui.edge = Edge::Top;
        ui.body_along = WIN_W * 0.5;
        ui.pinned = true;
        ui.set_compact_view(CompactView::Clock);
        let media = MediaSnapshot::default();
        let mut controls = ControlsState::default();
        controls.clash_api = true;
        controls.clash_node = "2x专线-新加坡超级高速IEPL中继节点特殊优化线路A".to_string();
        controls.clash_delay = Some(128);
        let t0 = Instant::now();
        for i in 0..80 {
            ui.tick(0.03, t0 + Duration::from_millis(i * 30), Some((450.0, 200.0)), &[], 0, &media, None, 0.0, &controls);
        }
        let mut audit = |ui: &mut Ui, label: &str| {
            let scene = ui.build_scene(crate::model::now_unix(), &[], &[], 0.25, &[0.25; 24], 1.0, &media, None, None, &controls);
            assert!(scene.texts.len() > 5, "{label} texts must be non-empty");
            for t in &scene.texts {
                if t.font == 1 { continue; }
                let w = estimate_text_width(&t.text, t.size);
                assert!(w <= t.max_w + 2.0, "{label} 文本超宽会折行: {:?} est={:.1} max_w={:.1}", t.text, w, t.max_w);
            }
        };
        for page in [Page::Home, Page::Downloads, Page::Stash, Page::Controls, Page::Settings] {
            ui.page = page;
            ui.capture_settings_open = false;
            ui.tick(0.05, t0 + Duration::from_secs(5), Some((450.0, 200.0)), &[], 0, &media, None, 0.0, &controls);
            audit(&mut ui, "main tab");
        }
        ui.page = Page::Controls;
        ui.capture_settings_open = true;
        for sub in 0..4u8 {
            ui.capture_tab = sub;
            for pg in 0..3usize {
                ui.capture_scroll = pg;
                audit(&mut ui, "capture sub");
            }
        }

        // 内嵌节点选择面板：超长节点名也不允许折行超宽
        let mut long_controls = controls.clone();
        long_controls.clash_nodes = (0..20)
            .map(|i| format!("2x专线-超长海外中继节点名称测试-{i}-abcdefgh@香港精品延迟优化线路标签"))
            .collect();
        long_controls.clash_node = long_controls.clash_nodes[0].clone();
        ui.capture_settings_open = false;
        ui.node_menu_open = true;
        for sc in 0..3usize {
            ui.node_menu_scroll = sc;
            let scene = ui.build_scene(crate::model::now_unix(), &[], &[], 0.25, &[0.25; 24], 1.0, &media, None, None, &long_controls);
            for t in &scene.texts {
                if t.font == 1 { continue; }
                let w = estimate_text_width(&t.text, t.size);
                assert!(w <= t.max_w + 2.0, "节点菜单文本超宽会折行: {:?} est={:.1} max_w={:.1}", t.text, w, t.max_w);
            }
        }
    }

    #[test]
    fn node_menu_embedded_in_panel_and_keeps_hover_on_all_edges() {
        let media = MediaSnapshot::default();
        let mut controls = ControlsState::default();
        controls.clash_api = true;
        controls.clash_nodes = (0..18).map(|i| format!("测试节点-{i}")).collect();
        controls.clash_node = controls.clash_nodes[0].clone();

        for edge in [Edge::Top, Edge::Bottom, Edge::Left, Edge::Right] {
            for along in [80.0, 450.0, 820.0] {
                let mut ui = Ui::new(false);
                ui.edge = edge;
                ui.body_along = along;
                ui.pinned = true; // 先展开到目标态再关闭 pinned 测真实悬停留驻
                ui.set_page(Page::Controls);
                let t0 = Instant::now();
                let mut now = t0;
                ui.tick(0.03, now, Some((450.0, 150.0)), &[], 0, &media, None, 0.0, &controls);
                let panel_c = (ui.expanded_stamp_target_rect().cx(), ui.expanded_stamp_target_rect().cy());
                ui.pinned = false;
                for i in 0..80 {
                    now = t0 + Duration::from_millis(60 + i * 30);
                    ui.tick(0.03, now, Some(panel_c), &[], 0, &media, None, 0.0, &controls);
                }
                assert!(ui.expanded_target, "{edge:?} along={along} 未展开");

                ui.toggle_node_menu(18, Some(0));
                assert!(ui.node_menu_open);
                let _ = ui.build_scene(crate::model::now_unix(), &[], &[], 0.25, &[0.25; 24], 1.0, &media, None, None, &controls);

                let stamp = ui.expanded_stamp_target_rect();
                let ir = ui.interactive_rect();
                assert!(ir.contains(stamp.x, stamp.y) && ir.contains(stamp.x + stamp.w, stamp.y + stamp.h));

                // 菜单里所有可点击矩形必须完整落在展开面板内，且位于 interactive_rect（不穿透）内
                let menu_hits: Vec<(Rect, Action)> = ui
                    .hits
                    .iter()
                    .filter(|(_, a)| matches!(a, Action::ClashPickNode(_) | Action::ClashTestDelay | Action::ClashMenuClose))
                    .copied()
                    .collect();
                assert_eq!(
                    menu_hits.iter().filter(|(_, a)| matches!(a, Action::ClashPickNode(_))).count(),
                    5,
                    "{edge:?} along={along} 应显示 5 个节点行"
                );
                for (r, _) in &menu_hits {
                    assert!(
                        stamp.contains(r.x, r.y) && stamp.contains(r.x + r.w, r.y + r.h),
                        "{edge:?} along={along} 菜单命中区超出主面板: {:?} vs {:?}",
                        r,
                        stamp
                    );
                    assert!(
                        ir.contains(r.x, r.y) && ir.contains(r.x + r.w, r.y + r.h),
                        "{edge:?} along={along} 菜单命中区不在交互区（会被点击穿透）: {:?} vs {:?}",
                        r,
                        ir
                    );
                }

                // 鼠标停留在每个菜单项中心超过 1 秒也不收起、不关菜单、不累积 leave_since
                for (r, _) in &menu_hits {
                    for _ in 0..40 {
                        now += Duration::from_millis(30);
                        ui.tick(0.03, now, Some((r.cx(), r.cy())), &[], 0, &media, None, 0.0, &controls);
                        assert!(ui.expanded_target, "{edge:?} 鼠标移到菜单项上导致收起");
                        assert!(ui.node_menu_open, "{edge:?} 鼠标移到菜单项上导致菜单关闭");
                    }
                    assert!(ui.leave_since.is_none(), "{edge:?} 鼠标在菜单内仍在累计离开计时");
                }
            }
        }
    }
}
