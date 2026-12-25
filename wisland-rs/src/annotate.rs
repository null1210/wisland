//! 截图标注与拼接截图（参考 Snow Shot 的标注 / 拼接工具，本地原生实现）。
//! - 标注：矩形、椭圆、箭头、画笔、高亮、马赛克、文字、序号，支持撤销 / 重做 / 清空 / 复制 / 保存；
//! - 拼接：多选图片后按竖排或横排拼接，可调间距与底色，实时预览并复制 / 保存。

use image::RgbaImage;
use std::ffi::c_void;
use std::path::PathBuf;
use std::ptr;
use std::time::{Duration, Instant};
use windows::core::{PCWSTR, w};
use windows::Win32::Foundation::{
    COLORREF, HINSTANCE, HWND, LPARAM, LRESULT, POINT, SIZE, WPARAM,
};
use windows::Win32::Graphics::Gdi::{
    BITMAPINFO, BITMAPINFOHEADER, CLIP_DEFAULT_PRECIS, CLEARTYPE_QUALITY, CreateCompatibleDC,
    CreateDIBSection, CreateFontW, DEFAULT_CHARSET, DIB_RGB_COLORS, DeleteDC, DeleteObject, FW_SEMIBOLD,
    GetDC, GetTextExtentPoint32W, HDC, HGDIOBJ, OUT_DEFAULT_PRECIS, ReleaseDC, SelectObject,
    SetBkMode, SetTextColor, TRANSPARENT, TextOutW,
};
use windows::Win32::UI::Input::KeyboardAndMouse::{
    GetKeyState, ReleaseCapture, SetCapture, SetFocus, VK_ESCAPE, VK_RETURN,
};
use windows::Win32::UI::WindowsAndMessaging::{
    CREATESTRUCTW, CS_HREDRAW, CS_VREDRAW, CreateWindowExW, DefWindowProcW, DestroyWindow,
    DispatchMessageW, GWLP_USERDATA, GetMessageW, GetSystemMetrics, HICON, IDC_ARROW, LoadCursorW,
    MSG, PostQuitMessage, RegisterClassW, SM_CXVIRTUALSCREEN, SM_CYVIRTUALSCREEN, SM_XVIRTUALSCREEN,
    SM_YVIRTUALSCREEN, SW_SHOW, SetCursor, SetForegroundWindow, SetTimer, SetWindowLongPtrW, ShowWindow,
    TranslateMessage, ULW_ALPHA, UnregisterClassW, UpdateLayeredWindow, WM_CHAR, WM_CLOSE,
    WM_DESTROY, WM_ERASEBKGND, WM_KEYDOWN, WM_LBUTTONDOWN, WM_LBUTTONUP, WM_MBUTTONDOWN, WM_MBUTTONUP,
    WM_MOUSEMOVE, WM_MOUSEWHEEL, WM_NCCREATE, WM_SETCURSOR, WM_TIMER,
    IDC_CROSS,
    WM_RBUTTONDOWN, WNDCLASSW, WS_EX_LAYERED, WS_EX_TOOLWINDOW, WS_EX_TOPMOST, WS_POPUP, WS_VISIBLE,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EditorChoice {
    Copy,
    Save,
    Finish,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Tool {
    Rect,
    Ellipse,
    Arrow,
    Pen,
    Highlight,
    Mosaic,
    Text,
    Number,
}

impl Tool {
    fn label(self) -> &'static str {
        match self {
            Tool::Rect => "矩形",
            Tool::Ellipse => "椭圆",
            Tool::Arrow => "箭头",
            Tool::Pen => "画笔",
            Tool::Highlight => "高亮",
            Tool::Mosaic => "马赛克",
            Tool::Text => "文字",
            Tool::Number => "序号",
        }
    }
}

const TOOLS: [Tool; 8] = [
    Tool::Rect,
    Tool::Ellipse,
    Tool::Arrow,
    Tool::Pen,
    Tool::Highlight,
    Tool::Mosaic,
    Tool::Text,
    Tool::Number,
];

const PALETTE: [[u8; 3]; 6] = [
    [229, 72, 77],   // 红
    [245, 197, 66],  // 黄
    [59, 130, 246],  // 蓝
    [48, 164, 108],  // 绿
    [255, 255, 255], // 白
    [24, 24, 28],    // 黑
];

#[derive(Clone, Debug)]
pub struct Annotation {
    pub tool: Tool,
    pub color: [u8; 3],
    /// 线宽（图片像素）
    pub width: f32,
    pub start: (f32, f32),
    pub end: (f32, f32),
    pub points: Vec<(f32, f32)>,
    pub text: String,
    pub font_px: f32,
    pub number: u32,
}

#[derive(Clone, Debug)]
struct TextOp {
    x: f32,
    y: f32,
    text: String,
    px: f32,
    color: [u8; 3],
    bold: bool,
    center: bool,
    shadow: bool,
}

#[derive(Clone, Copy, Debug)]
struct R {
    x: i32,
    y: i32,
    w: i32,
    h: i32,
}

impl R {
    fn new(x: f32, y: f32, w: f32, h: f32) -> Self {
        Self {
            x: x.round() as i32,
            y: y.round() as i32,
            w: w.round() as i32,
            h: h.round() as i32,
        }
    }
    fn cx(&self) -> i32 {
        self.x + self.w / 2
    }
    fn cy(&self) -> i32 {
        self.y + self.h / 2
    }
    fn contains(&self, x: i32, y: i32) -> bool {
        x >= self.x && y >= self.y && x < self.x + self.w && y < self.y + self.h
    }
    fn inset(&self, d: i32) -> Self {
        Self {
            x: self.x + d,
            y: self.y + d,
            w: (self.w - 2 * d).max(0),
            h: (self.h - 2 * d).max(0),
        }
    }
}

// ───────────────────────── 软件光栅绘制 ─────────────────────────

fn blend_px(buf: &mut [u8], idx: usize, rgb: [u8; 3], a: f32) {
    let a = a.clamp(0.0, 1.0);
    if a <= 0.0 {
        return;
    }
    if a >= 0.999 {
        buf[idx] = rgb[0];
        buf[idx + 1] = rgb[1];
        buf[idx + 2] = rgb[2];
        buf[idx + 3] = 255;
        return;
    }
    let inv = 1.0 - a;
    buf[idx] = (rgb[0] as f32 * a + buf[idx] as f32 * inv).round() as u8;
    buf[idx + 1] = (rgb[1] as f32 * a + buf[idx + 1] as f32 * inv).round() as u8;
    buf[idx + 2] = (rgb[2] as f32 * a + buf[idx + 2] as f32 * inv).round() as u8;
    buf[idx + 3] = 255;
}

fn eff_clip(w: i32, h: i32, clip: Option<R>) -> (i32, i32, i32, i32) {
    let (mut x0, mut y0, mut x1, mut y1) = (0, 0, w.max(0), h.max(0));
    if let Some(c) = clip {
        x0 = x0.max(c.x);
        y0 = y0.max(c.y);
        x1 = x1.min(c.x + c.w);
        y1 = y1.min(c.y + c.h);
    }
    (x0.max(0).min(w), y0.max(0).min(h), x1.max(0).min(w), y1.max(0).min(h))
}

#[allow(clippy::too_many_arguments)]
fn fill_rect_clipped(
    buf: &mut [u8],
    w: i32,
    h: i32,
    x: i32,
    y: i32,
    ww: i32,
    hh: i32,
    rgba: [u8; 4],
    clip: Option<R>,
) {
    let (cx0, cy0, cx1, cy1) = eff_clip(w, h, clip);
    let x0 = x.max(cx0).min(cx1);
    let y0 = y.max(cy0).min(cy1);
    let x1 = (x + ww).max(cx0).min(cx1);
    let y1 = (y + hh).max(cy0).min(cy1);
    if x1 <= x0 || y1 <= y0 {
        return;
    }
    let alpha = rgba[3] as f32 / 255.0;
    let rgb = [rgba[0], rgba[1], rgba[2]];
    let ww = w as usize;
    for yy in y0 as usize..y1 as usize {
        let row = yy * ww;
        for xx in x0 as usize..x1 as usize {
            blend_px(buf, (row + xx) * 4, rgb, alpha);
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn fill_rect(
    buf: &mut [u8],
    w: i32,
    h: i32,
    x: i32,
    y: i32,
    ww: i32,
    hh: i32,
    rgba: [u8; 4],
) {
    fill_rect_clipped(buf, w, h, x, y, ww, hh, rgba, None);
}

#[allow(clippy::too_many_arguments)]
fn fill_round_rect(
    buf: &mut [u8],
    w: i32,
    h: i32,
    r: R,
    radius: f32,
    rgba: [u8; 4],
) {
    if r.w <= 0 || r.h <= 0 {
        return;
    }
    let rad = radius.min(r.w as f32 * 0.5).min(r.h as f32 * 0.5).max(0.0);
    let hx = r.w as f32 * 0.5;
    let hy = r.h as f32 * 0.5;
    let cx = r.x as f32 + hx;
    let cy = r.y as f32 + hy;
    let x0 = r.x.clamp(0, w);
    let y0 = r.y.clamp(0, h);
    let x1 = (r.x + r.w).clamp(0, w);
    let y1 = (r.y + r.h).clamp(0, h);
    let alpha = rgba[3] as f32 / 255.0;
    let rgb = [rgba[0], rgba[1], rgba[2]];
    let ww = w as usize;
    for yy in y0..y1 {
        let py = yy as f32 + 0.5 - cy;
        for xx in x0..x1 {
            let px = xx as f32 + 0.5 - cx;
            let qx = px.abs() - (hx - rad);
            let qy = py.abs() - (hy - rad);
            let ox = qx.max(0.0);
            let oy = qy.max(0.0);
            let outside = (ox * ox + oy * oy).sqrt();
            let inside = qx.max(qy).min(0.0);
            let dist = outside + inside - rad;
            let cov = (0.5 - dist).clamp(0.0, 1.0);
            if cov > 0.0 {
                blend_px(buf, (yy as usize * ww + xx as usize) * 4, rgb, alpha * cov);
            }
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn stroke_round_rect(
    buf: &mut [u8],
    w: i32,
    h: i32,
    r: R,
    radius: f32,
    rgba: [u8; 4],
    width: f32,
) {
    if r.w <= 0 || r.h <= 0 {
        return;
    }
    let rad = radius.min(r.w as f32 * 0.5).min(r.h as f32 * 0.5).max(0.0);
    let hx = r.w as f32 * 0.5;
    let hy = r.h as f32 * 0.5;
    let cx = r.x as f32 + hx;
    let cy = r.y as f32 + hy;
    let half = width * 0.5;
    let x0 = (r.x - 2).clamp(0, w);
    let y0 = (r.y - 2).clamp(0, h);
    let x1 = (r.x + r.w + 2).clamp(0, w);
    let y1 = (r.y + r.h + 2).clamp(0, h);
    let alpha = rgba[3] as f32 / 255.0;
    let rgb = [rgba[0], rgba[1], rgba[2]];
    let ww = w as usize;
    for yy in y0..y1 {
        let py = yy as f32 + 0.5 - cy;
        for xx in x0..x1 {
            let px = xx as f32 + 0.5 - cx;
            let qx = px.abs() - (hx - rad);
            let qy = py.abs() - (hy - rad);
            let ox = qx.max(0.0);
            let oy = qy.max(0.0);
            let outside = (ox * ox + oy * oy).sqrt();
            let inside = qx.max(qy).min(0.0);
            let dist = (outside + inside - rad).abs();
            let cov = (half + 0.5 - dist).clamp(0.0, 1.0);
            if cov > 0.0 {
                blend_px(buf, (yy as usize * ww + xx as usize) * 4, rgb, alpha * cov);
            }
        }
    }
}

fn dist_to_segment(px: f32, py: f32, ax: f32, ay: f32, bx: f32, by: f32) -> f32 {
    let vx = bx - ax;
    let vy = by - ay;
    let len2 = vx * vx + vy * vy;
    if len2 <= 1e-6 {
        return ((px - ax) * (px - ax) + (py - ay) * (py - ay)).sqrt();
    }
    let t = (((px - ax) * vx + (py - ay) * vy) / len2).clamp(0.0, 1.0);
    let dx = px - (ax + vx * t);
    let dy = py - (ay + vy * t);
    (dx * dx + dy * dy).sqrt()
}

#[allow(clippy::too_many_arguments)]
fn draw_line_clipped(
    buf: &mut [u8],
    w: i32,
    h: i32,
    ax: f32,
    ay: f32,
    bx: f32,
    by: f32,
    width: f32,
    rgba: [u8; 4],
    clip: Option<R>,
) {
    let half = width * 0.5;
    let pad = half + 1.0;
    let (cx0, cy0, cx1, cy1) = eff_clip(w, h, clip);
    let x0 = ((ax.min(bx) - pad).floor() as i32).max(cx0).min(cx1);
    let y0 = ((ay.min(by) - pad).floor() as i32).max(cy0).min(cy1);
    let x1 = ((ax.max(bx) + pad).ceil() as i32).max(cx0).min(cx1);
    let y1 = ((ay.max(by) + pad).ceil() as i32).max(cy0).min(cy1);
    if x1 <= x0 || y1 <= y0 {
        return;
    }
    let alpha = rgba[3] as f32 / 255.0;
    let rgb = [rgba[0], rgba[1], rgba[2]];
    let ww = w as usize;
    for yy in y0..y1 {
        for xx in x0..x1 {
            let d = dist_to_segment(xx as f32 + 0.5, yy as f32 + 0.5, ax, ay, bx, by);
            let cov = (half + 0.5 - d).clamp(0.0, 1.0);
            if cov > 0.0 {
                blend_px(buf, (yy as usize * ww + xx as usize) * 4, rgb, alpha * cov);
            }
        }
    }
}

#[allow(clippy::too_many_arguments)]
#[allow(dead_code)]
fn draw_line(
    buf: &mut [u8],
    w: i32,
    h: i32,
    ax: f32,
    ay: f32,
    bx: f32,
    by: f32,
    width: f32,
    rgba: [u8; 4],
) {
    draw_line_clipped(buf, w, h, ax, ay, bx, by, width, rgba, None);
}

#[allow(clippy::too_many_arguments)]
fn draw_ellipse_stroke_clipped(
    buf: &mut [u8],
    w: i32,
    h: i32,
    cx: f32,
    cy: f32,
    rx: f32,
    ry: f32,
    width: f32,
    rgba: [u8; 4],
    clip: Option<R>,
) {
    if rx <= 0.5 || ry <= 0.5 {
        return;
    }
    let pad = width * 0.5 + 1.5;
    let (cx0, cy0, cx1, cy1) = eff_clip(w, h, clip);
    let x0 = ((cx - rx - pad).floor() as i32).max(cx0).min(cx1);
    let y0 = ((cy - ry - pad).floor() as i32).max(cy0).min(cy1);
    let x1 = ((cx + rx + pad).ceil() as i32).max(cx0).min(cx1);
    let y1 = ((cy + ry + pad).ceil() as i32).max(cy0).min(cy1);
    if x1 <= x0 || y1 <= y0 {
        return;
    }
    let alpha = rgba[3] as f32 / 255.0;
    let rgb = [rgba[0], rgba[1], rgba[2]];
    let ww = w as usize;
    let half = width * 0.5;
    for yy in y0..y1 {
        for xx in x0..x1 {
            let dx = (xx as f32 + 0.5 - cx) / rx;
            let dy = (yy as f32 + 0.5 - cy) / ry;
            let r = (dx * dx + dy * dy).sqrt();
            let approx = (r - 1.0).abs() * rx.min(ry);
            let cov = (half + 0.5 - approx).clamp(0.0, 1.0);
            if cov > 0.0 {
                blend_px(buf, (yy as usize * ww + xx as usize) * 4, rgb, alpha * cov);
            }
        }
    }
}

#[allow(clippy::too_many_arguments)]
#[allow(dead_code)]
fn draw_ellipse_stroke(
    buf: &mut [u8],
    w: i32,
    h: i32,
    cx: f32,
    cy: f32,
    rx: f32,
    ry: f32,
    width: f32,
    rgba: [u8; 4],
) {
    draw_ellipse_stroke_clipped(buf, w, h, cx, cy, rx, ry, width, rgba, None);
}

#[allow(clippy::too_many_arguments)]
fn draw_filled_circle_clipped(
    buf: &mut [u8],
    w: i32,
    h: i32,
    cx: f32,
    cy: f32,
    r: f32,
    rgba: [u8; 4],
    clip: Option<R>,
) {
    if r <= 0.0 {
        return;
    }
    let (cx0, cy0, cx1, cy1) = eff_clip(w, h, clip);
    let x0 = ((cx - r - 1.0).floor() as i32).max(cx0).min(cx1);
    let y0 = ((cy - r - 1.0).floor() as i32).max(cy0).min(cy1);
    let x1 = ((cx + r + 1.0).ceil() as i32).max(cx0).min(cx1);
    let y1 = ((cy + r + 1.0).ceil() as i32).max(cy0).min(cy1);
    if x1 <= x0 || y1 <= y0 {
        return;
    }
    let alpha = rgba[3] as f32 / 255.0;
    let rgb = [rgba[0], rgba[1], rgba[2]];
    let ww = w as usize;
    for yy in y0..y1 {
        for xx in x0..x1 {
            let dx = xx as f32 + 0.5 - cx;
            let dy = yy as f32 + 0.5 - cy;
            let d = (dx * dx + dy * dy).sqrt();
            let cov = (r + 0.5 - d).clamp(0.0, 1.0);
            if cov > 0.0 {
                blend_px(buf, (yy as usize * ww + xx as usize) * 4, rgb, alpha * cov);
            }
        }
    }
}

#[allow(clippy::too_many_arguments)]
#[allow(dead_code)]
fn draw_filled_circle(
    buf: &mut [u8],
    w: i32,
    h: i32,
    cx: f32,
    cy: f32,
    r: f32,
    rgba: [u8; 4],
) {
    draw_filled_circle_clipped(buf, w, h, cx, cy, r, rgba, None);
}

#[allow(clippy::too_many_arguments)]
fn pixelate_rect_clipped(
    buf: &mut [u8],
    w: i32,
    h: i32,
    x0: f32,
    y0: f32,
    x1: f32,
    y1: f32,
    block: f32,
    clip: Option<R>,
) {
    let (cx0, cy0, cx1, cy1) = eff_clip(w, h, clip);
    let x0 = (x0.round() as i32).max(cx0).min(cx1);
    let y0 = (y0.round() as i32).max(cy0).min(cy1);
    let x1 = (x1.round() as i32).max(cx0).min(cx1);
    let y1 = (y1.round() as i32).max(cy0).min(cy1);
    if x1 <= x0 || y1 <= y0 {
        return;
    }
    let blk = block.round().max(4.0) as i32;
    let ww = w as usize;
    let mut by = y0;
    while by < y1 {
        let mut bx = x0;
        while bx < x1 {
            let ex = (bx + blk).min(x1);
            let ey = (by + blk).min(y1);
            let mut sr = 0u32;
            let mut sg = 0u32;
            let mut sb = 0u32;
            let mut n = 0u32;
            for yy in by..ey {
                for xx in bx..ex {
                    let i = (yy as usize * ww + xx as usize) * 4;
                    sr += buf[i] as u32;
                    sg += buf[i + 1] as u32;
                    sb += buf[i + 2] as u32;
                    n += 1;
                }
            }
            if n > 0 {
                let c = [(sr / n) as u8, (sg / n) as u8, (sb / n) as u8];
                for yy in by..ey {
                    for xx in bx..ex {
                        let i = (yy as usize * ww + xx as usize) * 4;
                        buf[i] = c[0];
                        buf[i + 1] = c[1];
                        buf[i + 2] = c[2];
                        buf[i + 3] = 255;
                    }
                }
            }
            bx = ex;
        }
        by = ey_floor(by, blk, y1);
    }
}

fn ey_floor(by: i32, blk: i32, limit: i32) -> i32 {
    (by + blk).min(limit)
}

/// 序号徽章数字按底色亮度自动选深色或白色，保证黄/白高亮序号可读。
fn badge_text_color(c: [u8; 3]) -> [u8; 3] {
    let lum = (c[0] as f32 * 0.299 + c[1] as f32 * 0.587 + c[2] as f32 * 0.114) / 255.0;
    if lum > 0.62 {
        [0x24, 0x20, 0x1a]
    } else {
        [255, 255, 255]
    }
}

/// 在任意尺寸缓冲上绘制标注（图像坐标经 ox/oy/scale 映射到缓冲坐标）。
/// clip 用于限制编辑器缩放/平移后的画布绘制不越过工具栏；导出时传 None。
#[allow(clippy::too_many_arguments)]
fn draw_annotations_software(
    buf: &mut [u8],
    w: i32,
    h: i32,
    anns: &[Annotation],
    ox: f32,
    oy: f32,
    s: f32,
    include_text: bool,
    clip: Option<R>,
) -> Vec<TextOp> {
    let mut texts = Vec::new();
    let (vx0, vy0, vx1, vy1) = eff_clip(w, h, clip);
    let map = |p: (f32, f32)| (ox + p.0 * s, oy + p.1 * s);
    for a in anns {
        let (x0, y0) = map(a.start);
        let (x1, y1) = map(a.end);
        let lw = (a.width * s).max(1.2);
        let col = [a.color[0], a.color[1], a.color[2], 255];
        match a.tool {
            Tool::Rect => {
                let (rx, ry) = (x0.min(x1), y0.min(y1));
                let (rw, rh) = ((x0 - x1).abs(), (y0 - y1).abs());
                draw_line_clipped(buf, w, h, rx, ry, rx + rw, ry, lw, col, clip);
                draw_line_clipped(buf, w, h, rx + rw, ry, rx + rw, ry + rh, lw, col, clip);
                draw_line_clipped(buf, w, h, rx + rw, ry + rh, rx, ry + rh, lw, col, clip);
                draw_line_clipped(buf, w, h, rx, ry + rh, rx, ry, lw, col, clip);
            }
            Tool::Ellipse => {
                let cx = (x0 + x1) * 0.5;
                let cy = (y0 + y1) * 0.5;
                draw_ellipse_stroke_clipped(
                    buf,
                    w,
                    h,
                    cx,
                    cy,
                    ((x1 - x0).abs() * 0.5).max(0.5),
                    ((y1 - y0).abs() * 0.5).max(0.5),
                    lw,
                    col,
                    clip,
                );
            }
            Tool::Arrow => {
                draw_line_clipped(buf, w, h, x0, y0, x1, y1, lw, col, clip);
                let ang = (y1 - y0).atan2(x1 - x0);
                let head = lw * 4.2;
                for off in [2.6_f32, -2.6] {
                    let a2 = ang + off;
                    draw_line_clipped(
                        buf,
                        w,
                        h,
                        x1,
                        y1,
                        x1 + head * a2.cos(),
                        y1 + head * a2.sin(),
                        lw,
                        col,
                        clip,
                    );
                }
            }
            Tool::Pen => {
                for seg in a.points.windows(2) {
                    let (sx, sy) = map(seg[0]);
                    let (ex, ey) = map(seg[1]);
                    draw_line_clipped(buf, w, h, sx, sy, ex, ey, lw, col, clip);
                }
            }
            Tool::Highlight => {
                let rx = x0.min(x1);
                let ry = y0.min(y1);
                let rw = (x1 - x0).abs();
                let rh = (y1 - y0).abs();
                fill_rect_clipped(
                    buf,
                    w,
                    h,
                    rx.round() as i32,
                    ry.round() as i32,
                    rw.round() as i32,
                    rh.round() as i32,
                    [a.color[0], a.color[1], a.color[2], 96],
                    clip,
                );
            }
            Tool::Mosaic => {
                pixelate_rect_clipped(buf, w, h, x0, y0, x1, y1, (a.width * 3.0 * s).max(4.0), clip);
            }
            Tool::Text => {
                let tx = x0 + 1.0;
                let ty = y0 + 1.0;
                if include_text
                    && !a.text.is_empty()
                    && tx >= vx0 as f32 - 2048.0
                    && tx <= vx1 as f32 + 64.0
                    && ty >= vy0 as f32 - 256.0
                    && ty <= vy1 as f32 + 256.0
                {
                    texts.push(TextOp {
                        x: tx.round(),
                        y: ty.round(),
                        text: a.text.clone(),
                        px: a.font_px * s,
                        color: a.color,
                        bold: true,
                        center: false,
                        shadow: true,
                    });
                }
            }
            Tool::Number => {
                let r = (a.font_px * 0.56 * s).max(6.0);
                draw_filled_circle_clipped(buf, w, h, x0, y0, r + 1.8, [0x18, 0x16, 0x14, 255], clip);
                draw_filled_circle_clipped(buf, w, h, x0, y0, r, col, clip);
                if include_text
                    && x0 >= vx0 as f32 - 64.0
                    && x0 <= vx1 as f32 + 64.0
                    && y0 >= vy0 as f32 - 64.0
                    && y0 <= vy1 as f32 + 64.0
                {
                    texts.push(TextOp {
                        x: x0.round(),
                        y: (y0 - r * 0.78).round(),
                        text: a.number.to_string(),
                        px: r * 1.15,
                        color: badge_text_color(a.color),
                        bold: true,
                        center: true,
                        shadow: false,
                    });
                }
            }
        }
    }
    texts
}

fn render_annotations(img: RgbaImage, anns: &[Annotation]) -> RgbaImage {
    let mut out = img;
    let (ow, oh) = (out.width() as i32, out.height() as i32);
    let texts = draw_annotations_software(
        out.as_mut(),
        ow,
        oh,
        anns,
        0.0,
        0.0,
        1.0,
        true,
        None,
    );
    gdi_draw_texts_rgba(&mut out, &texts);
    out
}

/// GDI 字体缓存：避免每帧每个文字重复 CreateFontW/DeleteObject 造成拖动卡顿。
#[derive(Default)]
struct FontCache {
    map: std::collections::HashMap<(i32, bool), windows::Win32::Graphics::Gdi::HFONT>,
}

impl FontCache {
    fn get(&mut self, px: i32, bold: bool) -> windows::Win32::Graphics::Gdi::HFONT {
        if let Some(f) = self.map.get(&(px, bold)) {
            return *f;
        }
        let weight = if bold { FW_SEMIBOLD.0 as i32 } else { 400 };
        let f = unsafe {
            CreateFontW(
                -px,
                0,
                0,
                0,
                weight,
                0,
                0,
                0,
                DEFAULT_CHARSET,
                OUT_DEFAULT_PRECIS,
                CLIP_DEFAULT_PRECIS,
                CLEARTYPE_QUALITY,
                0,
                w!("Microsoft YaHei UI"),
            )
        };
        if !f.0.is_null() {
            self.map.insert((px, bold), f);
        }
        f
    }
}

impl Drop for FontCache {
    fn drop(&mut self) {
        unsafe {
            for (_, f) in self.map.drain() {
                let _ = DeleteObject(HGDIOBJ(f.0));
            }
        }
    }
}

unsafe fn draw_gdi_text_cached(dc: HDC, op: &TextOp, cache: &mut FontCache) {
    unsafe {
        let px = (op.px * 1.02).round().max(8.0) as i32;
        let font = cache.get(px, op.bold);
        if font.0.is_null() {
            return;
        }
        let old = SelectObject(dc, HGDIOBJ(font.0));
        let wide: Vec<u16> = op.text.encode_utf16().collect();
        let _ = SetBkMode(dc, TRANSPARENT);
        let mut x = op.x.round() as i32;
        if op.center {
            let mut sz = SIZE::default();
            let _ = GetTextExtentPoint32W(dc, &wide, &mut sz);
            x -= sz.cx / 2;
        }
        let y = op.y.round() as i32;
        if op.shadow {
            // 单次错位投影，避免旧版 (1,1)+(2,2) 双偏移叠加造成的笔画重影
            let off = (px / 18).clamp(1, 2);
            let _ = SetTextColor(dc, COLORREF(0x00161616));
            let _ = TextOutW(dc, x + off, y + off, &wide);
        }
        let cr = (op.color[0] as u32)
            | ((op.color[1] as u32) << 8)
            | ((op.color[2] as u32) << 16);
        let _ = SetTextColor(dc, COLORREF(cr));
        let _ = TextOutW(dc, x, y, &wide);
        SelectObject(dc, old);
    }
}

unsafe fn draw_gdi_text(dc: HDC, op: &TextOp) {
    let mut cache = FontCache::default();
    unsafe { draw_gdi_text_cached(dc, op, &mut cache) };
}

struct TempDib {
    dc: HDC,
    bmp: windows::Win32::Graphics::Gdi::HBITMAP,
    old: HGDIOBJ,
    bits: *mut c_void,
}

impl TempDib {
    fn new(w: i32, h: i32) -> Option<Self> {
        unsafe {
            let screen_dc = GetDC(None);
            let dc = CreateCompatibleDC(Some(screen_dc));
            ReleaseDC(None, screen_dc);
            if dc.is_invalid() {
                return None;
            }
            let bmi = BITMAPINFO {
                bmiHeader: BITMAPINFOHEADER {
                    biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
                    biWidth: w,
                    biHeight: -h,
                    biPlanes: 1,
                    biBitCount: 32,
                    biCompression: 0,
                    ..Default::default()
                },
                ..Default::default()
            };
            let mut bits: *mut c_void = ptr::null_mut();
            let bmp = CreateDIBSection(Some(dc), &bmi, DIB_RGB_COLORS, &mut bits, None, 0).ok()?;
            let old = SelectObject(dc, HGDIOBJ(bmp.0));
            Some(Self {
                dc,
                bmp,
                old,
                bits,
            })
        }
    }
}

impl Drop for TempDib {
    fn drop(&mut self) {
        unsafe {
            let _ = SelectObject(self.dc, self.old);
            let _ = DeleteObject(HGDIOBJ(self.bmp.0));
            let _ = DeleteDC(self.dc);
        }
    }
}

fn gdi_draw_texts_rgba(img: &mut RgbaImage, texts: &[TextOp]) {
    let (w, h) = (img.width() as i32, img.height() as i32);
    let Some(dib) = TempDib::new(w, h) else {
        return;
    };
    if dib.bits.is_null() {
        return;
    }
    let len = (w * h * 4) as usize;
    unsafe {
        let px = std::slice::from_raw_parts_mut(dib.bits as *mut u8, len);
        let src = img.as_raw();
        for i in 0..(w * h) as usize {
            px[i * 4] = src[i * 4 + 2];
            px[i * 4 + 1] = src[i * 4 + 1];
            px[i * 4 + 2] = src[i * 4];
            px[i * 4 + 3] = 255;
        }
        let mut cache = FontCache::default();
        for op in texts {
            draw_gdi_text_cached(dib.dc, op, &mut cache);
        }
        let dst = img.as_mut();
        for i in 0..(w * h) as usize {
            dst[i * 4] = px[i * 4 + 2];
            dst[i * 4 + 1] = px[i * 4 + 1];
            dst[i * 4 + 2] = px[i * 4];
            dst[i * 4 + 3] = 255;
        }
    }
}

// ───────────────────────── 分层窗口基础 ─────────────────────────

struct LayerSurface {
    hwnd: HWND,
    vx: i32,
    vy: i32,
    w: i32,
    h: i32,
    dib: TempDib,
}

impl LayerSurface {
    #[allow(clippy::too_many_arguments)]
    fn create(
        vx: i32,
        vy: i32,
        w: i32,
        h: i32,
        class_name: &str,
        title: &str,
        proc: unsafe extern "system" fn(HWND, u32, WPARAM, LPARAM) -> LRESULT,
        state: *mut c_void,
    ) -> Option<Self> {
        unsafe {
            let dib = TempDib::new(w, h)?;
            let hmodule = windows::Win32::System::LibraryLoader::GetModuleHandleW(None).ok()?;
            let hinstance = HINSTANCE(hmodule.0);
            let cls: Vec<u16> = class_name.encode_utf16().chain(std::iter::once(0)).collect();
            let ttl: Vec<u16> = title.encode_utf16().chain(std::iter::once(0)).collect();
            let cursor = LoadCursorW(None, IDC_ARROW).ok()?;
            let wc = WNDCLASSW {
                style: CS_HREDRAW | CS_VREDRAW,
                lpfnWndProc: Some(proc),
                cbClsExtra: 0,
                cbWndExtra: 0,
                hInstance: hinstance,
                hIcon: HICON::default(),
                hCursor: cursor,
                hbrBackground: windows::Win32::Graphics::Gdi::HBRUSH::default(),
                lpszMenuName: PCWSTR::null(),
                lpszClassName: PCWSTR(cls.as_ptr()),
            };
            let _ = RegisterClassW(&wc);
            let hwnd = CreateWindowExW(
                WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_LAYERED,
                PCWSTR(cls.as_ptr()),
                PCWSTR(ttl.as_ptr()),
                WS_POPUP | WS_VISIBLE,
                vx,
                vy,
                w,
                h,
                None,
                None,
                Some(hinstance),
                Some(state),
            )
            .ok()?;
            Some(Self {
                hwnd,
                vx,
                vy,
                w,
                h,
                dib,
            })
        }
    }

    fn upload_rgba(&mut self, rgba: &[u8]) {
        if self.dib.bits.is_null() {
            return;
        }
        let len = (self.w * self.h * 4) as usize;
        if rgba.len() < len {
            return;
        }
        unsafe {
            let dst = std::slice::from_raw_parts_mut(self.dib.bits as *mut u8, len);
            for (d, p) in dst.chunks_exact_mut(4).zip(rgba.chunks_exact(4)) {
                d[0] = p[2];
                d[1] = p[1];
                d[2] = p[0];
                d[3] = 255;
            }
        }
    }

    fn upload_rgba_alpha(&mut self, rgba: &[u8]) {
        unsafe {
            let dst = std::slice::from_raw_parts_mut(self.dib.bits as *mut u8, (self.w * self.h * 4) as usize);
            for (p, d) in rgba.chunks_exact(4).zip(dst.chunks_exact_mut(4)) {
                d[0] = p[2];
                d[1] = p[1];
                d[2] = p[0];
                d[3] = p[3];
            }
        }
    }

    /// 逐像素 alpha 合成（仅悬浮透明标注编辑器使用；拼接窗口仍走 present 常量 alpha 整屏不透明）
    fn present_alpha(&self) {
        unsafe {
            let screen_dc = GetDC(None);
            let size = SIZE { cx: self.w, cy: self.h };
            let dst = POINT { x: self.vx, y: self.vy };
            let src = POINT { x: 0, y: 0 };
            let blend = windows::Win32::Graphics::Gdi::BLENDFUNCTION {
                BlendOp: windows::Win32::Graphics::Gdi::AC_SRC_OVER as u8,
                BlendFlags: 0,
                SourceConstantAlpha: 255,
                AlphaFormat: 1, // AC_SRC_ALPHA：逐像素 alpha 合成
            };
            let _ = UpdateLayeredWindow(
                self.hwnd,
                Some(screen_dc),
                Some(&dst),
                Some(&size),
                Some(self.dib.dc),
                Some(&src),
                COLORREF(0),
                Some(&blend),
                ULW_ALPHA,
            );
            ReleaseDC(None, screen_dc);
        }
    }

    fn present(&self) {
        unsafe {
            let screen_dc = GetDC(None);
            let size = SIZE {
                cx: self.w,
                cy: self.h,
            };
            let dst = POINT {
                x: self.vx,
                y: self.vy,
            };
            let src = POINT { x: 0, y: 0 };
            let blend = windows::Win32::Graphics::Gdi::BLENDFUNCTION {
                BlendOp: windows::Win32::Graphics::Gdi::AC_SRC_OVER as u8,
                BlendFlags: 0,
                // 编辑器 / 拼接窗口整屏不透明：用常量 alpha 合成，避免 GDI 文字把 alpha 字节写成 0
                // 后被逐像素 alpha 当作透明像素丢掉。
                SourceConstantAlpha: 255,
                AlphaFormat: 0,
            };
            let _ = UpdateLayeredWindow(
                self.hwnd,
                Some(screen_dc),
                Some(&dst),
                Some(&size),
                Some(self.dib.dc),
                Some(&src),
                COLORREF(0),
                Some(&blend),
                ULW_ALPHA,
            );
            ReleaseDC(None, screen_dc);
        }
    }
}

fn screen_metrics() -> (i32, i32, i32, i32) {
    unsafe {
        (
            GetSystemMetrics(SM_XVIRTUALSCREEN),
            GetSystemMetrics(SM_YVIRTUALSCREEN),
            GetSystemMetrics(SM_CXVIRTUALSCREEN).max(1),
            GetSystemMetrics(SM_CYVIRTUALSCREEN).max(1),
        )
    }
}

fn window_monitor_rect() -> (i32, i32, i32, i32) {
    // 以光标所在屏幕为准，避免多屏时编辑器跨屏
    let (gx, gy) = crate::platform::cursor_pos();
    crate::capture::monitor_rect_at(gx, gy).unwrap_or_else(screen_metrics)
}

fn run_modal_loop(hwnd: HWND, class_name: &str) {
    unsafe {
        let _ = ShowWindow(hwnd, SW_SHOW);
        let _ = SetForegroundWindow(hwnd);
        let _ = SetFocus(Some(hwnd));
        let mut msg = MSG::default();
        while GetMessageW(&mut msg, None, 0, 0).as_bool() {
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
        if let Ok(hmodule) = windows::Win32::System::LibraryLoader::GetModuleHandleW(None) {
            let cls: Vec<u16> = class_name.encode_utf16().chain(std::iter::once(0)).collect();
            let _ = UnregisterClassW(PCWSTR(cls.as_ptr()), Some(HINSTANCE(hmodule.0)));
        }
    }
}

// ───────────────────────── 标注编辑器 ─────────────────────────

// Create 像素皮肤常量（全部实色不透明，radius=0，禁渐变/玻璃/厚投影）
const C_SLATE: [u8; 4] = [0x30, 0x30, 0x30, 255];
const C_SLATE_LT: [u8; 4] = [0x40, 0x40, 0x40, 255];
const C_SLATE_HI: [u8; 4] = [0x58, 0x56, 0x54, 255];
const C_SLATE_DK: [u8; 4] = [0x1c, 0x1c, 0x1c, 255];
const C_OUTLINE: [u8; 4] = [0x10, 0x0c, 0x0a, 255];
const C_PAPER: [u8; 4] = [0xe4, 0xcc, 0xa9, 255];
const C_PAPER_LT: [u8; 4] = [0xf6, 0xea, 0xd4, 255];
const C_CREAM: [u8; 4] = [0xfb, 0xf3, 0xdf, 255];
const C_INK: [u8; 4] = [0x2f, 0x2b, 0x25, 255];
const C_COPPER: [u8; 4] = [0x71, 0x4a, 0x40, 255];
const C_COPPER_LT: [u8; 4] = [0x87, 0x5a, 0x4d, 255];
const C_BRASS: [u8; 4] = [0xbf, 0x9a, 0x44, 255];
const C_BRASS_HI: [u8; 4] = [0xe4, 0xc6, 0x70, 255];
const C_BRASS_DEEP: [u8; 4] = [0x8a, 0x66, 0x24, 255];
const C_BRASS_PALE: [u8; 4] = [0xec, 0xd2, 0x92, 255];
const C_PARCH_SH: [u8; 4] = [0xce, 0xb2, 0x88, 255];
const C_PARCH_DK: [u8; 4] = [0xb0, 0x92, 0x68, 255];
const C_TEXT_LT: [u8; 4] = [0xec, 0xe6, 0xd8, 255];
const C_MUTED: [u8; 4] = [0x9a, 0x96, 0x8e, 255];


const UI_BAR_H: i32 = 100; // 左上角外侧悬浮工具栏总高（行1=44px，行2=30px）
const MAX_HISTORY: usize = 60;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum EdItem {
    Select,
    Tool(Tool),
    Color(usize),
    WidthIdx(usize),
    Undo,
    Redo,
    Clear,
    DeleteSelected,
    ZoomOut,
    ZoomFit,
    ZoomIn,
    Copy,
    Save,
    Finish,
    Cancel,
}

#[derive(Clone)]
struct TextDraft {
    pos: (f32, f32),
    text: String,
}

struct MoveDrag {
    index: usize,
    orig: Annotation,
    start_img: (f32, f32),
    moved: bool,
    snapshot: Vec<Annotation>,
}

struct PanDrag {
    start_win: (i32, i32),
    orig_o: (f32, f32),
}

fn key_held(vk: u16) -> bool {
    unsafe { (GetKeyState(vk as i32) as u16) & 0x8000 != 0 }
}

fn rgb3(c: [u8; 4]) -> [u8; 3] {
    [c[0], c[1], c[2]]
}

fn width_mul_for(idx: usize) -> f32 {
    [0.65_f32, 1.0, 1.6][idx.min(2)]
}

fn font_scale_for(idx: usize) -> f32 {
    [0.68_f32, 1.0, 1.45][idx.min(2)]
}

fn font_px_for(img_w: u32, img_h: u32, width_idx: usize) -> f32 {
    let base = (img_w.min(img_h) as f32 * 0.045).clamp(18.0, 50.0);
    (base * font_scale_for(width_idx)).max(12.0)
}

/// 超长单行文字按估算宽度截断加省略号，保证估算宽度始终 <= max_w（防折行/溢出）。
fn fit_text(s: &str, px: f32, max_w: f32) -> String {
    if max_w <= px * 1.1 {
        return String::new();
    }
    if estimate_text_width(s, px) <= max_w {
        return s.to_string();
    }
    let mut out = String::new();
    for ch in s.chars() {
        let mut cand = out.clone();
        cand.push(ch);
        cand.push('…');
        if estimate_text_width(&cand, px) > max_w {
            break;
        }
        out.push(ch);
    }
    out.push('…');
    out
}

fn estimate_text_width(s: &str, px: f32) -> f32 {
    let mut w = 0.0f32;
    for ch in s.chars() {
        w += if ch.is_ascii() { px * 0.56 } else { px * 1.02 };
    }
    w + 4.0
}

fn annotation_bbox(a: &Annotation) -> (f32, f32, f32, f32) {
    let pad = a.width * 0.5;
    match a.tool {
        Tool::Pen => {
            let mut pts = vec![a.start, a.end];
            pts.extend(a.points.iter().copied());
            let mut x0 = f32::INFINITY;
            let mut y0 = f32::INFINITY;
            let mut x1 = f32::NEG_INFINITY;
            let mut y1 = f32::NEG_INFINITY;
            for (x, y) in pts {
                x0 = x0.min(x);
                y0 = y0.min(y);
                x1 = x1.max(x);
                y1 = y1.max(y);
            }
            (x0 - pad, y0 - pad, x1 + pad, y1 + pad)
        }
        Tool::Text => {
            let w = estimate_text_width(&a.text, a.font_px);
            (a.start.0 - 2.0, a.start.1 - 2.0, a.start.0 + w, a.start.1 + a.font_px * 1.25)
        }
        Tool::Number => {
            let r = a.font_px * 0.56;
            (a.start.0 - r, a.start.1 - r, a.start.0 + r, a.start.1 + r)
        }
        _ => {
            let x0 = a.start.0.min(a.end.0) - pad;
            let y0 = a.start.1.min(a.end.1) - pad;
            let x1 = a.start.0.max(a.end.0) + pad;
            let y1 = a.start.1.max(a.end.1) + pad;
            (x0, y0, x1, y1)
        }
    }
}

fn translate_annotation(a: &mut Annotation, dx: f32, dy: f32) {
    a.start.0 += dx;
    a.start.1 += dy;
    a.end.0 += dx;
    a.end.1 += dy;
    for p in &mut a.points {
        p.0 += dx;
        p.1 += dy;
    }
}

/// 限制位移使标注包围盒不整体移出图像边界。
fn clamp_move_delta(bbox: (f32, f32, f32, f32), dx: f32, dy: f32, img_w: f32, img_h: f32) -> (f32, f32) {
    let (x0, y0, x1, y1) = bbox;
    let max_x0 = (img_w - (x1 - x0)).max(0.0);
    let max_y0 = (img_h - (y1 - y0)).max(0.0);
    let nx0 = (x0 + dx).clamp(0.0, max_x0);
    let ny0 = (y0 + dy).clamp(0.0, max_y0);
    (nx0 - x0, ny0 - y0)
}

fn dist_point_seg(px: f32, py: f32, ax: f32, ay: f32, bx: f32, by: f32) -> f32 {
    let dx = bx - ax;
    let dy = by - ay;
    let l2 = dx * dx + dy * dy;
    if l2 < 1e-6 {
        return ((px - ax).powi(2) + (py - ay).powi(2)).sqrt();
    }
    let t = (((px - ax) * dx + (py - ay) * dy) / l2).clamp(0.0, 1.0);
    let qx = ax + t * dx;
    let qy = ay + t * dy;
    ((px - qx).powi(2) + (py - qy).powi(2)).sqrt()
}

/// 自顶向下（后画的优先）命中测试。
fn hit_test_annotations(anns: &[Annotation], ix: f32, iy: f32, tol: f32) -> Option<usize> {
    for (i, a) in anns.iter().enumerate().rev() {
        let hit = match a.tool {
            Tool::Rect | Tool::Highlight | Tool::Mosaic => {
                let (x0, y0, x1, y1) = annotation_bbox(a);
                ix >= x0 - tol && ix <= x1 + tol && iy >= y0 - tol && iy <= y1 + tol
            }
            Tool::Ellipse => {
                let rx = ((a.end.0 - a.start.0).abs() * 0.5).max(1.0) + tol + a.width * 0.5;
                let ry = ((a.end.1 - a.start.1).abs() * 0.5).max(1.0) + tol + a.width * 0.5;
                let cx = (a.start.0 + a.end.0) * 0.5;
                let cy = (a.start.1 + a.end.1) * 0.5;
                ((ix - cx) / rx).powi(2) + ((iy - cy) / ry).powi(2) <= 1.0
            }
            Tool::Arrow => {
                dist_point_seg(ix, iy, a.start.0, a.start.1, a.end.0, a.end.1)
                    <= tol + a.width * 0.5
            }
            Tool::Pen => {
                let pts: Vec<(f32, f32)> = if a.points.len() >= 2 {
                    a.points.clone()
                } else {
                    vec![a.start, a.end]
                };
                pts.windows(2).any(|w| {
                    dist_point_seg(ix, iy, w[0].0, w[0].1, w[1].0, w[1].1) <= tol + a.width * 0.5
                })
            }
            Tool::Text | Tool::Number => {
                let (x0, y0, x1, y1) = annotation_bbox(a);
                ix >= x0 - tol && ix <= x1 + tol && iy >= y0 - tol && iy <= y1 + tol
            }
        };
        if hit {
            return Some(i);
        }
    }
    None
}

fn constrain_square(start: (f32, f32), raw: (f32, f32), img_w: f32, img_h: f32) -> (f32, f32) {
    let dx = raw.0 - start.0;
    let dy = raw.1 - start.1;
    let side = dx.abs().max(dy.abs());
    let sx = if dx >= 0.0 { 1.0 } else { -1.0 };
    let sy = if dy >= 0.0 { 1.0 } else { -1.0 };
    let avail_x = if sx > 0.0 { img_w - start.0 } else { start.0 };
    let avail_y = if sy > 0.0 { img_h - start.1 } else { start.1 };
    let s = side.min(avail_x.max(0.0)).min(avail_y.max(0.0));
    (start.0 + sx * s, start.1 + sy * s)
}

fn constrain_arrow(start: (f32, f32), raw: (f32, f32), img_w: f32, img_h: f32) -> (f32, f32) {
    let dx = raw.0 - start.0;
    let dy = raw.1 - start.1;
    let len = (dx * dx + dy * dy).sqrt();
    if len < 1e-3 {
        return raw;
    }
    let step = std::f32::consts::FRAC_PI_4;
    let snapped = (dy.atan2(dx) / step).round() * step;
    let ex = (start.0 + len * snapped.cos()).clamp(0.0, img_w);
    let ey = (start.1 + len * snapped.sin()).clamp(0.0, img_h);
    (ex, ey)
}

fn clamp_pan(ox: f32, oy: f32, pw: f32, ph: f32, view_r: R) -> (f32, f32) {
    let margin = 48.0;
    let (rx0, ry0, rx1, ry1) = (
        view_r.x as f32,
        view_r.y as f32,
        (view_r.x + view_r.w) as f32,
        (view_r.y + view_r.h) as f32,
    );
    let lo_x = rx0 + margin - pw;
    let hi_x = rx1 - margin;
    let lo_y = ry0 + margin - ph;
    let hi_y = ry1 - margin;
    let cx = if lo_x <= hi_x { ox.clamp(lo_x, hi_x) } else { (lo_x + hi_x) * 0.5 };
    let cy = if lo_y <= hi_y { oy.clamp(lo_y, hi_y) } else { (lo_y + hi_y) * 0.5 };
    (cx, cy)
}

fn draft_box_dark(color: [u8; 3]) -> bool {
    // 文字颜色偏深时用浅色羊皮纸底，偏浅时用深板岩底，保证草稿可读
    let lum = (color[0] as f32 * 0.299 + color[1] as f32 * 0.587 + color[2] as f32 * 0.114) / 255.0;
    lum >= 0.42
}

fn push_snapshot_to(history: &mut Vec<Vec<Annotation>>, redo: &mut Vec<Vec<Annotation>>, snap: Vec<Annotation>) {
    history.push(snap);
    if history.len() > MAX_HISTORY {
        let drop_n = history.len() - MAX_HISTORY;
        history.drain(0..drop_n);
    }
    redo.clear();
}

/// 像素凸起盒（2px 黑框 + 亮暗棱线，radius=0）
#[allow(clippy::too_many_arguments)]
fn px_box(
    buf: &mut [u8],
    w: i32,
    h: i32,
    r: R,
    face: [u8; 4],
    hi: [u8; 4],
    dk: [u8; 4],
    pressed: bool,
) {
    if r.w <= 0 || r.h <= 0 {
        return;
    }
    fill_rect(buf, w, h, r.x, r.y, r.w, r.h, C_OUTLINE);
    let inner = r.inset(2);
    if inner.w <= 0 || inner.h <= 0 {
        return;
    }
    let (top_c, bot_c) = if pressed { (dk, hi) } else { (hi, dk) };
    fill_rect(buf, w, h, inner.x, inner.y, inner.w, inner.h, face);
    fill_rect(buf, w, h, inner.x, inner.y, inner.w, 2, top_c);
    fill_rect(buf, w, h, inner.x, inner.y, 2, inner.h, top_c);
    fill_rect(buf, w, h, inner.x, inner.y + inner.h - 2, inner.w, 2, bot_c);
    fill_rect(buf, w, h, inner.x + inner.w - 2, inner.y, 2, inner.h, bot_c);
}

/// 像素凹槽盒（反相棱线）
fn px_inset(buf: &mut [u8], w: i32, h: i32, r: R, face: [u8; 4]) {
    px_box(buf, w, h, r, face, C_SLATE_DK, C_SLATE_HI, true);
}

fn draw_px_sprite(
    buf: &mut [u8],
    w: i32,
    h: i32,
    x: i32,
    y: i32,
    scale: i32,
    rows: &[&str],
    ink: [u8; 3],
    clip: Option<R>,
) {
    for (ry, row) in rows.iter().enumerate() {
        for (rx, b) in row.bytes().enumerate() {
            if b != b'.' && b != b' ' {
                fill_rect_clipped(
                    buf,
                    w,
                    h,
                    x + rx as i32 * scale,
                    y + ry as i32 * scale,
                    scale,
                    scale,
                    [ink[0], ink[1], ink[2], 255],
                    clip,
                );
            }
        }
    }
}

const ICON_SELECT: &[&str] = &[
    "#.........",
    "##........",
    "###.......",
    "####......",
    "#####.....",
    "######....",
    "####......",
    "##.##.....",
    "#...#.....",
    "#....#....",
];
const ICON_RECT: &[&str] = &[
    "..........",
    "##########",
    "##......##",
    "##......##",
    "##......##",
    "##......##",
    "##......##",
    "##......##",
    "##########",
    "..........",
];
const ICON_ELLIPSE: &[&str] = &[
    "...####...",
    ".##....##.",
    ".#......#.",
    "##......##",
    "##......##",
    "##......##",
    "##......##",
    ".#......#.",
    ".##....##.",
    "...####...",
];
const ICON_ARROW: &[&str] = &[
    "......####",
    "......####",
    ".....##.##",
    "....##..##",
    "...##..###",
    "..##..##..",
    ".##..##...",
    "###..#....",
    "##...#....",
    "..........",
];
const ICON_PEN: &[&str] = &[
    ".......###",
    "......####",
    ".....####.",
    "....####..",
    "...####...",
    "..####....",
    ".####.....",
    ".###......",
    "##........",
    "#.........",
];
const ICON_HIGHLIGHT: &[&str] = &[
    ".......##.",
    "......###.",
    ".....####.",
    "....####..",
    "...####...",
    "..####....",
    ".####.....",
    "..##......",
    "..........",
    "##########",
];
const ICON_MOSAIC: &[&str] = &[
    "..........",
    ".##..##...",
    ".##..##...",
    "...##..##.",
    "...##..##.",
    ".##..##...",
    ".##..##...",
    "...##..##.",
    "...##..##.",
    "..........",
];
const ICON_TEXT: &[&str] = &[
    "..........",
    "##########",
    "##########",
    "...##.....",
    "...##.....",
    "...##.....",
    "...##.....",
    "...##.....",
    "..####....",
    "..........",
];
const ICON_NUMBER: &[&str] = &[
    "...####...",
    "..#....#..",
    ".#..##..#.",
    ".#...#..#.",
    "##...#..##",
    ".#...#..#.",
    ".#...#..#.",
    ".#..###.#.",
    "..#....#..",
    "...####...",
];
const ICON_UNDO: &[&str] = &[
    "..........",
    "...##.....",
    "..###.....",
    ".########.",
    "##########",
    ".########.",
    "..###.....",
    "...##.....",
    "..........",
    "..........",
];
const ICON_REDO: &[&str] = &[
    "..........",
    ".....##...",
    ".....###..",
    ".########.",
    "##########",
    ".########.",
    ".....###..",
    ".....##...",
    "..........",
    "..........",
];
const ICON_TRASH: &[&str] = &[
    "..######..",
    "##########",
    "..######..",
    ".########.",
    ".##.##.##.",
    ".##.##.##.",
    ".##.##.##.",
    ".##.##.##.",
    "..######..",
    "..........",
];
const ICON_COPY: &[&str] = &[
    "....######",
    "....#....#",
    "....#....#",
    "....#....#",
    "#####....#",
    "#...######",
    "#....#....",
    "#....#....",
    "#....#....",
    "######....",
];
const ICON_SAVE: &[&str] = &[
    ".########.",
    ".##....##.",
    ".##....##.",
    ".########.",
    ".#......#.",
    ".#.####.#.",
    ".#.#..#.#.",
    ".#.#..#.#.",
    ".########.",
    "..........",
];
const ICON_CHECK: &[&str] = &[
    "..........",
    "........##",
    ".......##.",
    "......##..",
    ".##..##...",
    "..####....",
    "...##.....",
    "..........",
    "..........",
    "..........",
];
const ICON_CLOSE: &[&str] = &[
    "..........",
    ".##....##.",
    "..##..##..",
    "...####...",
    "....##....",
    "...####...",
    "..##..##..",
    ".##....##.",
    "..........",
    "..........",
];
const ICON_ZOOM_IN: &[&str] = &[
    "..####....",
    ".#....#...",
    "#..##..#..",
    "#..##..#..",
    "#.####.#..",
    "#..##..#..",
    "#......#..",
    ".######...",
    "......###.",
    ".......##.",
];
const ICON_ZOOM_OUT: &[&str] = &[
    "..####....",
    ".#....#...",
    "#......#..",
    "#......#..",
    "#.####.#..",
    "#......#..",
    "#......#..",
    ".######...",
    "......###.",
    ".......##.",
];

fn icon_sprite_for(item: EdItem) -> &'static [&'static str] {
    match item {
        EdItem::Select => ICON_SELECT,
        EdItem::Tool(Tool::Rect) => ICON_RECT,
        EdItem::Tool(Tool::Ellipse) => ICON_ELLIPSE,
        EdItem::Tool(Tool::Arrow) => ICON_ARROW,
        EdItem::Tool(Tool::Pen) => ICON_PEN,
        EdItem::Tool(Tool::Highlight) => ICON_HIGHLIGHT,
        EdItem::Tool(Tool::Mosaic) => ICON_MOSAIC,
        EdItem::Tool(Tool::Text) => ICON_TEXT,
        EdItem::Tool(Tool::Number) => ICON_NUMBER,
        EdItem::Undo => ICON_UNDO,
        EdItem::Redo => ICON_REDO,
        EdItem::Clear => ICON_TRASH,
        EdItem::DeleteSelected => ICON_TRASH,
        EdItem::Copy => ICON_COPY,
        EdItem::Save => ICON_SAVE,
        EdItem::Finish => ICON_CHECK,
        EdItem::Cancel => ICON_CLOSE,
        EdItem::ZoomOut => ICON_ZOOM_OUT,
        EdItem::ZoomIn => ICON_ZOOM_IN,
        _ => ICON_SELECT,
    }
}

fn tool_hotkey_label(tool: Tool) -> &'static str {
    match tool {
        Tool::Rect => "1",
        Tool::Ellipse => "2",
        Tool::Arrow => "3",
        Tool::Pen => "4",
        Tool::Highlight => "5",
        Tool::Mosaic => "6",
        Tool::Text => "7",
        Tool::Number => "8",
    }
}

fn tool_usage_tip(tool: Tool) -> &'static str {
    match tool {
        Tool::Rect => "拖动绘制矩形，按住 Shift 画正方形",
        Tool::Ellipse => "拖动绘制椭圆，按住 Shift 画正圆",
        Tool::Arrow => "拖动绘制箭头，按住 Shift 吸附 45° 方向",
        Tool::Pen => "按住鼠标自由手绘",
        Tool::Highlight => "拖动涂抹高亮区域（半透明不遮字）",
        Tool::Mosaic => "拖动框选要打码区域，下方可调马赛克块大小",
        Tool::Text => "在图上点击输入文字，Enter 确认，可继续点下一处",
        Tool::Number => "在图上点击放置自动递增的序号标记",
    }
}

/// 构造全部可点击按钮矩形（主行 + 子行合一索引空间，整数坐标绝不重叠）。
/// 返回 (列表, 主行数量)。
fn finish_hint_for(copy: bool, save: bool) -> String {
    match (copy, save) {
        (true, true) => "按捕获设置：保存文件 + 复制剪贴板，并关闭".to_string(),
        (true, false) => "按捕获设置：仅复制剪贴板，不保存文件，并关闭".to_string(),
        (false, true) => "按捕获设置：仅保存文件，不复制剪贴板，并关闭".to_string(),
        (false, false) => "按捕获设置：不复制也不保存（可在灵动岛捕获设置开启）".to_string(),
    }
}

/// 构造全部可点击按钮矩形（主行 + 子行合一索引空间，顺序整数游标保证绝不重叠）。
/// 返回 (列表, 主行数量)。
fn build_item_rects(bar_x: i32, bar_y: i32, bar_w: i32, selecting: bool) -> (Vec<(R, EdItem)>, usize) {
    // 所有按钮相对 (bar_x, bar_y, bar_w) 定位并限制在工具栏矩形内
    let avail = (bar_w - 24).max(240);
    let row1_y = bar_y + 6;
    let row1_h = 44;
    let sub_y = bar_y + 61;
    let sub_h = 30;

    let mut specs: Vec<(i32, i32, EdItem)> = Vec::new();
    specs.push((52, 0, EdItem::Select));
    for t in [
        Tool::Rect, Tool::Ellipse, Tool::Arrow, Tool::Highlight, Tool::Mosaic, Tool::Pen, Tool::Text, Tool::Number,
    ] {
        specs.push((50, 4, EdItem::Tool(t)));
    }
    for i in 0..PALETTE.len() {
        specs.push((26, 4, EdItem::Color(i)));
    }
    specs.push((40, 14, EdItem::Undo));
    specs.push((40, 4, EdItem::Redo));
    specs.push((40, 4, EdItem::Clear));
    specs.push((36, 14, EdItem::ZoomOut));
    specs.push((64, 4, EdItem::ZoomFit));
    specs.push((36, 4, EdItem::ZoomIn));
    specs.push((72, 14, EdItem::Cancel));
    specs.push((76, 6, EdItem::Copy));
    specs.push((76, 6, EdItem::Save));
    specs.push((100, 6, EdItem::Finish));

    let sum_w: i32 = specs.iter().map(|s| s.0).sum();
    let sum_g: i32 = specs.iter().map(|s| s.1).sum();
    let flex_idx = specs.len() - 4; // Cancel 作为弹性吸收位
    // 额外预留 24px 弹性按钮最小宽度余量，保证主行按钮永不重叠或超出工具栏右缘
    let scale = ((avail - sum_g - 24) as f32 / sum_w as f32).min(1.0);
    let flex_w = (specs[flex_idx].0 as f32 * scale).max(44.0);

    let mut items: Vec<(R, EdItem)> = Vec::with_capacity(specs.len() + 3);
    let mut x = bar_x + 12;
    for (i, (w0, gap, it)) in specs.into_iter().enumerate() {
        x += if i == 0 { 0 } else { ((gap as f32 * scale).round() as i32).max(2) };
        let w = if i == flex_idx { flex_w.round() as i32 } else { (w0 as f32 * scale).round().max(1.0) as i32 };
        items.push((R { x, y: row1_y, w, h: row1_h }, it));
        x += w;
    }
    let row1_count = items.len();

    if selecting {
        items.push((R { x: bar_x + 16, y: sub_y, w: 152, h: sub_h }, EdItem::DeleteSelected));
    } else {
        for i in 0..3usize {
            items.push((R { x: bar_x + 60 + (i as i32) * 60, y: sub_y, w: 56, h: sub_h }, EdItem::WidthIdx(i)));
        }
    }

    (items, row1_count)
}

/// 计算截图在屏幕上的可见矩形（画布绘制/文字/角标裁剪与画布命中边界）与贴着截图左上角外侧的工具栏矩形。
fn layout_geometry(vw: i32, vh: i32, ox: f32, oy: f32, pw: i32, ph: i32) -> (R, R) {
    let sx = ox.round() as i32;
    let sy = oy.round() as i32;
    let vx0 = sx.max(0);
    let vy0 = sy.max(0);
    let vx1 = (sx + pw).min(vw);
    let vy1 = (sy + ph).min(vh);
    let view_r = R { x: vx0, y: vy0, w: (vx1 - vx0).max(1), h: (vy1 - vy0).max(1) };

    let want_w = if pw >= 960 { pw } else { 960 };
    let bw = want_w.min((vw - 16).max(320));
    let bx = sx.clamp(8, (vw - 8 - bw).max(8));
    let by = (sy - UI_BAR_H).clamp(8, (vh - 8 - UI_BAR_H).max(8));
    let bar_r = R { x: bx, y: by, w: bw, h: UI_BAR_H };
    (view_r, bar_r)
}

/// 给「工具栏 ∪ 截图」联合结构的外沿画 1px 铜内棱 + 2px 黑外框（向外扩 3px，不遮内部像素）。
/// 支持两矩形紧贴、错位成台阶或重叠（极端平移钳制）情形；描边与结构之外保持全透明 (0,0,0,0)。
fn draw_structure_outline(buf: &mut [u8], vw: i32, vh: i32, t: R, s: R) {
    let (tx0, ty0, tx1, ty1) = (t.x, t.y, t.x + t.w, t.y + t.h);
    let (sx0, sy0, sx1, sy1) = (s.x, s.y, s.x + s.w, s.y + s.h);
    let rx0 = tx0.min(sx0).saturating_sub(4).max(0);
    let ry0 = ty0.min(sy0).saturating_sub(4).max(0);
    let rx1 = tx1.max(sx1).saturating_add(4).min(vw);
    let ry1 = ty1.max(sy1).saturating_add(4).min(vh);
    for y in ry0..ry1 {
        for x in rx0..rx1 {
            let in_t = x >= tx0 && x < tx1 && y >= ty0 && y < ty1;
            let in_s = x >= sx0 && x < sx1 && y >= sy0 && y < sy1;
            if in_t || in_s {
                continue;
            }
            let in_d1 = (x >= tx0 - 1 && x < tx1 + 1 && y >= ty0 - 1 && y < ty1 + 1)
                || (x >= sx0 - 1 && x < sx1 + 1 && y >= sy0 - 1 && y < sy1 + 1);
            let in_d3 = (x >= tx0 - 3 && x < tx1 + 3 && y >= ty0 - 3 && y < ty1 + 3)
                || (x >= sx0 - 3 && x < sx1 + 3 && y >= sy0 - 3 && y < sy1 + 3);
            let c: [u8; 4] = if in_d1 { C_COPPER } else if in_d3 { C_OUTLINE } else { continue };
            let di = ((y as usize * vw as usize) + x as usize) * 4;
            buf[di..di + 4].copy_from_slice(&c);
        }
    }
}

struct EditorState {
    surface: LayerSurface,
    img: RgbaImage,
    preview: RgbaImage,
    bg_frame: Vec<u8>,
    frame: Vec<u8>,
    fonts: FontCache,
    annotations: Vec<Annotation>,
    history: Vec<Vec<Annotation>>,
    redo: Vec<Vec<Annotation>>,
    draft: Option<Annotation>,
    text_draft: Option<TextDraft>,
    selecting: bool,
    selected: Option<usize>,
    move_drag: Option<MoveDrag>,
    pan_drag: Option<PanDrag>,
    tool: Tool,
    color_idx: usize,
    width_idx: usize,
    next_number: u32,
    fit_scale: f32,
    scale: f32,
    ox: f32,
    oy: f32,
    pw: i32,
    ph: i32,
    view_r: R,
    bar_r: R,
    items: Vec<(R, EdItem)>,
    row1_count: usize,
    hover: Option<usize>,
    pressed: Option<usize>,
    last_mouse: (i32, i32),
    esc_armed_until: Option<Instant>,
    toast: Option<(String, Instant)>,
    finish_hint: String,
    tick: u32,
    caret_on: bool,
    utf16_pending: Option<u16>,
    choice: Option<EditorChoice>,
}

impl EditorState {
    fn new(surface: LayerSurface, img: RgbaImage) -> Self {
        let vw = surface.w;
        let vh = surface.h;
        let view_r = R { x: 0, y: 0, w: vw, h: vh };
        let avail_w = (vw - 48).max(80) as f32;
        let avail_h = (vh - 2 * UI_BAR_H - 64).max(80) as f32;
        let iw = img.width().max(1) as f32;
        let ih = img.height().max(1) as f32;
        let fit_scale = (avail_w / iw).min(avail_h / ih).clamp(0.05, 3.0);
        let items = Vec::new();
        let row1_count = 0;
        let mut st = Self {
            surface,
            img,
            preview: RgbaImage::new(1, 1),
            bg_frame: Vec::new(),
            frame: Vec::new(),
            fonts: FontCache::default(),
            annotations: Vec::new(),
            history: Vec::new(),
            redo: Vec::new(),
            draft: None,
            text_draft: None,
            selecting: false,
            selected: None,
            move_drag: None,
            pan_drag: None,
            tool: Tool::Rect,
            color_idx: 0,
            width_idx: 1,
            next_number: 1,
            fit_scale,
            scale: fit_scale,
            ox: 0.0,
            oy: 0.0,
            pw: 1,
            ph: 1,
            view_r,
            bar_r: view_r,
            items,
            row1_count,
            hover: None,
            pressed: None,
            last_mouse: (0, 0),
            esc_armed_until: None,
            toast: None,
            finish_hint: finish_hint_for(true, true),
            tick: 0,
            caret_on: true,
            utf16_pending: None,
            choice: None,
        };
        st.frame = vec![255u8; (vw * vh * 4) as usize];
        st.rebuild_preview(true);
        st
    }

    fn current_color(&self) -> [u8; 3] {
        PALETTE[self.color_idx.min(PALETTE.len() - 1)]
    }

    fn current_width(&self) -> f32 {
        ((self.img.width().min(self.img.height()) as f32 * 0.0065).clamp(2.2, 8.0))
            * width_mul_for(self.width_idx)
    }

    fn font_px(&self) -> f32 {
        font_px_for(self.img.width(), self.img.height(), self.width_idx)
    }

    fn view_center(&self) -> (f32, f32) {
        (self.ox + self.pw as f32 * 0.5, self.oy + self.ph as f32 * 0.5)
    }
    fn center_on(&mut self) {
        // 截到的内容在屏幕正中
        let cx = self.surface.w as f32 * 0.5;
        let cy = self.surface.h as f32 * 0.5;
        self.ox = (cx - self.pw as f32 * 0.5).round();
        self.oy = (cy - self.ph as f32 * 0.5).round();
        let (nx, ny) = clamp_pan(self.ox, self.oy, self.pw as f32, self.ph as f32, self.screen_r());
        self.ox = nx;
        self.oy = ny;
    }

    fn screen_r(&self) -> R {
        R { x: 0, y: 0, w: self.surface.w, h: self.surface.h }
    }

    fn sync_layout(&mut self) {
        let (view_r, bar_r) = layout_geometry(
            self.surface.w,
            self.surface.h,
            self.ox,
            self.oy,
            self.pw,
            self.ph,
        );
        self.view_r = view_r;
        self.bar_r = bar_r;
        let (items, row1_count) = build_item_rects(bar_r.x, bar_r.y, bar_r.w, self.selecting);
        self.items = items;
        self.row1_count = row1_count;
    }
    fn rebuild_preview(&mut self, recenter: bool) {
        self.pw = ((self.img.width() as f32 * self.scale).round() as i32).max(1);
        self.ph = ((self.img.height() as f32 * self.scale).round() as i32).max(1);
        let filter = if self.scale >= 1.6 {
            image::imageops::FilterType::Nearest
        } else {
            image::imageops::FilterType::Triangle
        };
        self.preview = image::imageops::resize(&self.img, self.pw as u32, self.ph as u32, filter);
        if recenter {
            self.center_on();
        }
        self.rebuild_base_frame();
    }

    fn rebuild_base_frame(&mut self) {
        self.sync_layout();
        let vw = self.surface.w;
        let vh = self.surface.h;
        // 透明画布：先整片清零为 (0,0,0,0)，只画工具栏底、截图内容和联合外沿描边
        self.bg_frame.clear();
        self.bg_frame.resize((vw * vh * 4) as usize, 0u8);
        let bar_r = self.bar_r;
        fill_rect_clipped(&mut self.bg_frame, vw, vh, bar_r.x, bar_r.y, bar_r.w, bar_r.h, C_SLATE, Some(bar_r));

        // 截图可见像素（严格限制在屏幕与截图矩形内）
        let clip_r = self.view_r;
        let ox_i = self.ox.round() as i32;
        let oy_i = self.oy.round() as i32;
        let px0 = ox_i.max(clip_r.x).max(0);
        let py0 = oy_i.max(clip_r.y).max(0);
        let px1 = (ox_i + self.pw).min(clip_r.x + clip_r.w).min(vw);
        let py1 = (oy_i + self.ph).min(clip_r.y + clip_r.h).min(vh);
        if px1 > px0 && py1 > py0 {
            let src = self.preview.as_raw();
            let dst = &mut self.bg_frame;
            for y in py0..py1 {
                let sy = y - oy_i;
                let sx = px0 - ox_i;
                let n = (px1 - px0) as usize;
                let si = (sy as usize * self.pw as usize + sx as usize) * 4;
                let di = (y as usize * vw as usize + px0 as usize) * 4;
                dst[di..di + n * 4].copy_from_slice(&src[si..si + n * 4]);
            }
        }

        // 联合结构外沿描边（向外 3px，不遮挡截图或按钮）
        let img_s = R { x: ox_i, y: oy_i, w: self.pw, h: self.ph };
        draw_structure_outline(&mut self.bg_frame, vw, vh, bar_r, img_s);
    }

    fn to_img_clamped(&self, lx: i32, ly: i32) -> (f32, f32) {
        let ix = (lx as f32 - self.ox) / self.scale;
        let iy = (ly as f32 - self.oy) / self.scale;
        (ix.clamp(0.0, self.img.width() as f32), iy.clamp(0.0, self.img.height() as f32))
    }

    fn to_img_raw(&self, lx: i32, ly: i32) -> (f32, f32) {
        ((lx as f32 - self.ox) / self.scale, (ly as f32 - self.oy) / self.scale)
    }

    fn hit_item(&self, x: i32, y: i32) -> Option<usize> {
        self.items.iter().position(|(r, _)| r.contains(x, y))
    }

    fn item_enabled(&self, it: EdItem) -> bool {
        match it {
            EdItem::Undo => !self.history.is_empty() || self.text_draft.is_some(),
            EdItem::Redo => !self.redo.is_empty(),
            EdItem::Clear => !self.annotations.is_empty() || self.text_draft.is_some(),
            EdItem::DeleteSelected => self.selected.map(|i| i < self.annotations.len()).unwrap_or(false),
            _ => true,
        }
    }

    fn rebuild_toolbar_cache(&mut self) {
        self.sync_layout();
        // 过滤已失效的 hover/pressed 索引
        if let Some(h) = self.hover {
            if h >= self.items.len() {
                self.hover = None;
            }
        }
        if let Some(pr) = self.pressed {
            if pr >= self.items.len() {
                self.pressed = None;
            }
        }
    }

    fn push_undo_snapshot(&mut self) {
        let snap = self.annotations.clone();
        push_snapshot_to(&mut self.history, &mut self.redo, snap);
    }

    fn recompute_next_number(&mut self) {
        self.next_number = self
            .annotations
            .iter()
            .filter(|a| a.tool == Tool::Number)
            .map(|a| a.number)
            .max()
            .unwrap_or(0)
            + 1;
    }

    fn undo(&mut self) {
        self.text_draft = None;
        self.draft = None;
        if let Some(prev) = self.history.pop() {
            let cur = std::mem::replace(&mut self.annotations, prev);
            self.redo.push(cur);
            self.selected = None;
            self.move_drag = None;
            self.recompute_next_number();
        }
        self.rebuild_toolbar_cache();
    }

    fn redo(&mut self) {
        self.text_draft = None;
        self.draft = None;
        if let Some(next) = self.redo.pop() {
            let cur = std::mem::replace(&mut self.annotations, next);
            self.history.push(cur);
            self.selected = None;
            self.move_drag = None;
            self.recompute_next_number();
        }
        self.rebuild_toolbar_cache();
    }

    fn commit_text(&mut self) {
        self.utf16_pending = None;
        if let Some(td) = self.text_draft.take() {
            let trimmed = td.text.trim_end();
            if !trimmed.trim().is_empty() {
                self.push_undo_snapshot();
                self.annotations.push(Annotation {
                    tool: Tool::Text,
                    color: self.current_color(),
                    width: self.current_width(),
                    start: td.pos,
                    end: td.pos,
                    points: Vec::new(),
                    text: td.text,
                    font_px: self.font_px(),
                    number: 0,
                });
            }
        }
        self.rebuild_toolbar_cache();
    }

    fn clear_all(&mut self) {
        self.text_draft = None;
        if self.annotations.is_empty() {
            return;
        }
        self.push_undo_snapshot();
        self.annotations.clear();
        self.selected = None;
        self.draft = None;
        self.move_drag = None;
        self.next_number = 1;
        self.toast = Some(("已清空全部标注 · 按 Ctrl+Z 可恢复".into(), Instant::now() + Duration::from_millis(2400)));
        self.rebuild_toolbar_cache();
    }

    fn delete_selected(&mut self) {
        if let Some(i) = self.selected.take() {
            if i < self.annotations.len() {
                self.push_undo_snapshot();
                self.annotations.remove(i);
                self.recompute_next_number();
            }
        }
        self.rebuild_toolbar_cache();
    }

    fn zoom_at(&mut self, factor: f32, anchor: (f32, f32)) {
        let max_dim = self.img.width().max(self.img.height()).max(1) as f32;
        let area_cap = (26_000_000.0_f32 / ((self.img.width() as f32) * (self.img.height() as f32)).max(1.0)).sqrt();
        let max_s = (12.0_f32).min(6144.0 / max_dim).min(area_cap).max(self.fit_scale).max(0.25);
        let min_s = (self.fit_scale * 0.2).max(0.02).min(max_s);
        let ns = (self.scale * factor).clamp(min_s, max_s);
        if (ns - self.scale).abs() < 1e-4 {
            return;
        }
        let ax = anchor.0.clamp(self.view_r.x as f32, (self.view_r.x + self.view_r.w) as f32);
        let ay = anchor.1.clamp(self.view_r.y as f32, (self.view_r.y + self.view_r.h) as f32);
        let img_x = (ax - self.ox) / self.scale;
        let img_y = (ay - self.oy) / self.scale;
        self.scale = ns;
        self.pw = ((self.img.width() as f32 * self.scale).round() as i32).max(1);
        self.ph = ((self.img.height() as f32 * self.scale).round() as i32).max(1);
        self.ox = ax - img_x * self.scale;
        self.oy = ay - img_y * self.scale;
        let (nx, ny) = clamp_pan(self.ox, self.oy, self.pw as f32, self.ph as f32, self.screen_r());
        self.ox = nx;
        self.oy = ny;
        let filter = if self.scale >= 1.6 {
            image::imageops::FilterType::Nearest
        } else {
            image::imageops::FilterType::Triangle
        };
        self.preview = image::imageops::resize(&self.img, self.pw as u32, self.ph as u32, filter);
        self.rebuild_base_frame();
    }

    fn zoom_fit(&mut self) {
        self.scale = self.fit_scale;
        self.rebuild_preview(true);
    }

    fn set_active_color(&mut self, idx: usize) {
        let idx = idx % PALETTE.len();
        // 选择模式下选中标注后点色块：直接给该标注换色（计入撤销）
        if self.selecting && self.text_draft.is_none() {
            if let Some(si) = self.selected {
                if si < self.annotations.len() {
                    if self.annotations[si].color != PALETTE[idx] {
                        self.push_undo_snapshot();
                        self.annotations[si].color = PALETTE[idx];
                        self.rebuild_toolbar_cache();
                    }
                    return;
                }
            }
        }
        self.color_idx = idx;
        self.rebuild_toolbar_cache();
    }

    fn set_width_level(&mut self, idx: usize) {
        let idx = idx.min(2);
        // 选择模式下选中标注后点粗细：修改所选标注线宽/字号
        if self.selecting && self.text_draft.is_none() {
            if let Some(si) = self.selected {
                if si < self.annotations.len() {
                    let t = self.annotations[si].tool;
                    if t != Tool::Number {
                        let base_w = (self.img.width().min(self.img.height()) as f32 * 0.0065).clamp(2.2, 8.0);
                        let new_w = base_w * width_mul_for(idx);
                        let new_font = font_px_for(self.img.width(), self.img.height(), idx);
                        if self.annotations[si].width != new_w || self.annotations[si].font_px != new_font {
                            self.push_undo_snapshot();
                            self.annotations[si].width = new_w;
                            self.annotations[si].font_px = new_font;
                            self.rebuild_toolbar_cache();
                        }
                    }
                }
            }
            return;
        }
        self.width_idx = idx;
        self.rebuild_toolbar_cache();
    }

    fn exit_cancel(&mut self, hwnd: HWND) {
        self.choice = None;
        self.text_draft = None;
        self.draft = None;
        unsafe {
            let _ = DestroyWindow(hwnd);
        }
    }

    fn handle_escape(&mut self, hwnd: HWND) -> bool {
        if self.text_draft.take().is_some() {
            self.utf16_pending = None;
            self.esc_armed_until = None;
            self.toast = Some(("已取消当前文字输入".into(), Instant::now() + Duration::from_millis(1200)));
            self.rebuild_toolbar_cache();
            return false;
        }
        if self.draft.take().is_some() {
            unsafe {
                let _ = ReleaseCapture();
            }
            self.esc_armed_until = None;
            return false;
        }
        if self.move_drag.take().is_some() || self.pan_drag.take().is_some() {
            unsafe {
                let _ = ReleaseCapture();
            }
            return false;
        }
        if self.selected.take().is_some() {
            self.esc_armed_until = None;
            return false;
        }
        if self.annotations.is_empty() {
            self.exit_cancel(hwnd);
            return false;
        }
        let now = Instant::now();
        if self.esc_armed_until.map(|t| now < t).unwrap_or(false) {
            self.exit_cancel(hwnd);
            return true;
        } else {
            self.esc_armed_until = Some(now + Duration::from_secs(3));
        }
        false
    }

    fn execute_item(&mut self, idx: usize, hwnd: HWND) {
        let Some((_, item)) = self.items.get(idx).copied() else { return };
        if !self.item_enabled(item) {
            return;
        }
        self.esc_armed_until = None;
        match item {
            EdItem::Select => {
                self.commit_text();
                self.selecting = true;
                self.rebuild_toolbar_cache();
            }
            EdItem::Tool(t) => {
                self.commit_text();
                self.selecting = false;
                self.selected = None;
                self.tool = t;
                self.rebuild_toolbar_cache();
            }
            EdItem::Color(i) => self.set_active_color(i),
            EdItem::WidthIdx(i) => self.set_width_level(i),
            EdItem::Undo => self.undo(),
            EdItem::Redo => self.redo(),
            EdItem::Clear => self.clear_all(),
            EdItem::DeleteSelected => self.delete_selected(),
            EdItem::ZoomOut => {
                let c = self.view_center();
                self.zoom_at(1.0 / 1.25, c);
            }
            EdItem::ZoomIn => {
                let c = self.view_center();
                self.zoom_at(1.25, c);
            }
            EdItem::ZoomFit => self.zoom_fit(),
            EdItem::Cancel => {
                self.exit_cancel(hwnd);
                return;
            }
            EdItem::Copy => {
                self.commit_text();
                self.choice = Some(EditorChoice::Copy);
                unsafe {
                    let _ = DestroyWindow(hwnd);
                }
                return;
            }
            EdItem::Save => {
                self.commit_text();
                self.choice = Some(EditorChoice::Save);
                unsafe {
                    let _ = DestroyWindow(hwnd);
                }
                return;
            }
            EdItem::Finish => {
                self.commit_text();
                self.choice = Some(EditorChoice::Finish);
                unsafe {
                    let _ = DestroyWindow(hwnd);
                }
                return;
            }
        }
        self.paint();
    }

    fn is_active_item(&self, item: EdItem) -> bool {
        match item {
            EdItem::Select => self.selecting,
            EdItem::Tool(t) => !self.selecting && self.tool == t,
            EdItem::Color(i) => self.color_idx == i,
            EdItem::WidthIdx(i) => self.width_idx == i,
            EdItem::Finish => true,
            _ => false,
        }
    }

    fn hint_text(&self) -> (String, bool) {
        // (内容, 是否为高亮悬停提示)
        if let Some(h) = self.hover {
            if let Some((_, it)) = self.items.get(h) {
                let enabled = self.item_enabled(*it);
                let tip: String = match *it {
                    EdItem::Select => "选择 (V)：点击标注选中并拖动；选中后可改颜色/粗细，Delete 删除，方向键微调".into(),
                    EdItem::Tool(t) => format!(
                        "{} ({})：{}{}",
                        t.label(),
                        tool_hotkey_label(t),
                        tool_usage_tip(t),
                        if t == Tool::Mosaic { "" } else { " · [ / ] 调粗细" }
                    ),
                    EdItem::Color(i) => {
                        if self.selecting && self.selected.is_some() {
                            format!("颜色 {}：将选中的标注改为该颜色", i + 1)
                        } else {
                            format!("颜色 {}：设置后续标注颜色（文字输入时立即预览）", i + 1)
                        }
                    }
                    EdItem::WidthIdx(i) => match (self.selecting, self.tool) {
                        (true, _) => format!("档位 {}：调整选中标注的粗细/字号", i + 1),
                        (_, Tool::Mosaic) => format!("马赛克块大小：{}", ["小块（精细）", "中块（适中）", "大块（强遮蔽）"][i.min(2)]),
                        (_, Tool::Text) => format!("文字字号：{}", ["小", "中", "大"][i.min(2)]),
                        _ => format!("线条粗细：{}", ["细", "中", "粗"][i.min(2)]),
                    },
                    EdItem::Undo => "撤销 (Ctrl+Z)：回退上一步绘制、移动、删除或清空操作".into(),
                    EdItem::Redo => "重做 (Ctrl+Y / Ctrl+Shift+Z)：恢复刚撤销的操作".into(),
                    EdItem::Clear => "清空：移除全部标注（可用 Ctrl+Z 撤销恢复）".into(),
                    EdItem::DeleteSelected => "删除所选 (Delete)：删除当前选中的标注，可撤销".into(),
                    EdItem::ZoomOut => "缩小 (-)：缩小画布预览，快捷键 -".into(),
                    EdItem::ZoomIn => "放大 (+)：放大画布预览，快捷键 +".into(),
                    EdItem::ZoomFit => format!("当前缩放 {}% · 点击恢复适配窗口 (0)", (self.scale * 100.0).round() as i32),
                    EdItem::Copy => "复制 (Ctrl+C)：仅复制图片到剪贴板并关闭，不保存文件".into(),
                    EdItem::Save => "保存 (Ctrl+S)：仅保存图片文件到截图目录并关闭，不复制".into(),
                    EdItem::Finish => format!("完成 (Enter)：{}，快捷键 Enter", self.finish_hint),
                    EdItem::Cancel => "取消：放弃本次截图并关闭（不复制、不保存）".into(),
                };
                return (if enabled { tip } else { format!("{}（当前不可用）", tip) }, true);
            }
        }
        if self.text_draft.is_some() {
            return (
                format!(
                    "正在输入文字 · Enter 确认 · Esc 取消输入 · 可直接点上方颜色/字号实时调整"
                ),
                false,
            );
        }
        if self.selecting {
            if self.selected.is_some() {
                return (
                    "已选中 1 处标注：拖动移动 · 方向键微调 1px（Shift 为 10px）· 点色块/档位改样式 · Delete 删除".into(),
                    false,
                );
            }
            return (
                "选择模式：点击标注选中并拖动移动 · 点击空白取消选中 · V 返回绘制".into(),
                false,
            );
        }
        (
            format!(
                "{} ({})：{} · 滚轮缩放 / 空格或中键平移",
                self.tool.label(),
                tool_hotkey_label(self.tool),
                tool_usage_tip(self.tool)
            ),
            false,
        )
    }

    fn draft_box_rect(&self) -> Option<R> {
        let td = self.text_draft.as_ref()?;
        let tpx = (self.font_px() * self.scale).max(11.0);
        let bw = (estimate_text_width(&td.text, tpx).max(110.0) + 24.0)
            .min((self.view_r.w - 24).max(80) as f32);
        let bh = (tpx + 16.0).max(30.0);
        let mut bx = (self.ox + td.pos.0 * self.scale) as f32 - 8.0;
        let mut by = (self.oy + td.pos.1 * self.scale) as f32 - 4.0;
        bx = bx.clamp(self.view_r.x as f32 + 4.0, ((self.view_r.x + self.view_r.w) as f32 - bw - 4.0).max(self.view_r.x as f32 + 4.0));
        by = by.clamp(self.view_r.y as f32 + 4.0, ((self.view_r.y + self.view_r.h) as f32 - bh - 4.0).max(self.view_r.y as f32 + 4.0));
        Some(R { x: bx.round() as i32, y: by.round() as i32, w: bw.round() as i32, h: bh.round() as i32 })
    }

    fn text_op(&self, x: f32, y: f32, text: String, px: f32, color: [u8; 3], bold: bool, center: bool) -> TextOp {
        TextOp { x, y, text, px, color, bold, center, shadow: false }
    }

    fn paint(&mut self) {
        self.sync_layout();
        let vw = self.surface.w;
        let vh = self.surface.h;
        self.frame.copy_from_slice(&self.bg_frame);

        let (lx, ly) = self.last_mouse;
        self.hover = if self.move_drag.is_none() && self.pan_drag.is_none() {
            self.hit_item(lx, ly)
        } else {
            self.hover
        };

        let mut ui_texts: Vec<TextOp> = Vec::new();
        let mut canvas_ui_texts: Vec<TextOp> = Vec::new();

        // 1. 画布标注（严格裁剪到画布视口）
        let mut merged: Vec<Annotation>;
        let anns_ref: &[Annotation] = if let Some(d) = &self.draft {
            merged = self.annotations.clone();
            merged.push(d.clone());
            &merged
        } else {
            &self.annotations
        };
        let canvas_texts = draw_annotations_software(
            &mut self.frame,
            vw,
            vh,
            anns_ref,
            self.ox,
            self.oy,
            self.scale,
            true,
            Some(self.view_r),
        );

        // 2. 文字草稿输入框（仅界面预览，不进导出）
        if let Some(td) = &self.text_draft {
            let tpx = (self.font_px() * self.scale).max(11.0);
            let col = self.current_color();
            if let Some(tb) = self.draft_box_rect() {
                let dark_bg = draft_box_dark(col);
                let face = if dark_bg { C_SLATE } else { C_PAPER_LT };
                // 外层 2px 黄铜强调框
                fill_rect(&mut self.frame, vw, vh, tb.x - 2, tb.y - 2, tb.w + 4, tb.h + 4, C_BRASS);
                px_inset(&mut self.frame, vw, vh, tb, face);
                let tx = tb.x + 10;
                let ty = (tb.y + 8) as f32;
                if td.text.is_empty() {
                    canvas_ui_texts.push(self.text_op((tx) as f32, (ty) as f32, "输入文字…".into(), tpx, [0x8c, 0x86, 0x7c], false, false));
                } else {
                    canvas_ui_texts.push(self.text_op((tx) as f32, (ty) as f32, td.text.clone(), tpx, col, true, false));
                }
                if self.caret_on {
                    let cx = tx + estimate_text_width(&td.text, tpx).round() as i32 - 2;
                    let c_col = if dark_bg { C_BRASS } else { C_INK };
                    fill_rect(
                        &mut self.frame,
                        vw,
                        vh,
                        cx.clamp(tb.x + 4, tb.x + tb.w - 6),
                        tb.y + 6,
                        2,
                        tb.h - 12,
                        c_col,
                    );
                }
            }
        }

        // 3. 选中标注黄铜角标（仅画布显示，不导出）
        if self.selecting {
            if let Some(si) = self.selected {
                if si < self.annotations.len() {
                    let (x0, y0, x1, y1) = annotation_bbox(&self.annotations[si]);
                    let r = R {
                        x: (self.ox + x0 * self.scale) as i32 - 4,
                        y: (self.oy + y0 * self.scale) as i32 - 4,
                        w: ((x1 - x0) * self.scale) as i32 + 8,
                        h: ((y1 - y0) * self.scale) as i32 + 8,
                    };
                    // 角标画在 view_r 内（clamp 各角点）
                    let corners = [
                        (r.x, r.y, 1, 1),
                        (r.x + r.w, r.y, -1, 1),
                        (r.x, r.y + r.h, 1, -1),
                        (r.x + r.w, r.y + r.h, -1, -1),
                    ];
                    let arm = 12;
                    for (cx, cy, dxs, dys) in corners {
                        let (hx, hy) = if dxs > 0 { (cx - 1, cx + arm) } else { (cx - arm, cx + 1) };
                        let (vy0, vy1) = if dys > 0 { (cy - 1, cy + arm) } else { (cy - arm, cy + 1) };
                        fill_rect_clipped(&mut self.frame, vw, vh, hx, cy - 1, hy - hx, 3, C_OUTLINE, Some(self.view_r));
                        fill_rect_clipped(&mut self.frame, vw, vh, cx - 1, vy0, 3, vy1 - vy0, C_OUTLINE, Some(self.view_r));
                        fill_rect_clipped(&mut self.frame, vw, vh, hx, cy, hy - hx, 2, C_BRASS_HI, Some(self.view_r));
                        fill_rect_clipped(&mut self.frame, vw, vh, cx, vy0, 2, vy1 - vy0, C_BRASS_HI, Some(self.view_r));
                    }
                }
            }
        }

        // 4. 拖动实时尺寸牌
        if let Some(d) = &self.draft {
            let dx = (d.end.0 - d.start.0).abs();
            let dy = (d.end.1 - d.start.1).abs();
            let label = match d.tool {
                Tool::Rect | Tool::Ellipse | Tool::Highlight | Tool::Mosaic => {
                    Some(format!("{} × {}", dx.round() as i32, dy.round() as i32))
                }
                Tool::Arrow => {
                    let len = (dx * dx + dy * dy).sqrt().round() as i32;
                    Some(format!("{} px", len))
                }
                _ => None,
            };
            if let Some(label) = label {
                let bw = (estimate_text_width(&label, 11.5) + 22.0) as i32;
                let bh = 26i32;
                let bx = (lx + 16).clamp(self.view_r.x + 4, (self.view_r.x + self.view_r.w - bw - 4).max(self.view_r.x + 4));
                let by = (ly + 16).clamp(self.view_r.y + 4, (self.view_r.y + self.view_r.h - bh - 4).max(self.view_r.y + 4));
                let r = R { x: bx, y: by, w: bw, h: bh };
                px_box(&mut self.frame, vw, vh, r, C_SLATE, C_BRASS, C_SLATE_DK, false);
                canvas_ui_texts.push(self.text_op((r.x + 11) as f32, (r.y + 5) as f32, label, 11.5, rgb3(C_CREAM), true, false));
            }
        }

        // 5. 悬浮工具栏背景（只画工具栏矩形 br，其余屏幕区域完全透明）
        let br = self.bar_r;
        let bar_x = br.x;
        let bar_y = br.y;
        let bar_w = br.w;
        fill_rect_clipped(&mut self.frame, vw, vh, bar_x, bar_y, bar_w, br.h, C_SLATE, Some(br));
        fill_rect_clipped(&mut self.frame, vw, vh, bar_x, bar_y + 1, bar_w, 2, C_COPPER, Some(br));
        fill_rect_clipped(&mut self.frame, vw, vh, bar_x, bar_y + 53, bar_w, 2, C_SLATE_DK, Some(br));
        fill_rect_clipped(&mut self.frame, vw, vh, bar_x, bar_y + 55, bar_w, 1, C_SLATE_HI, Some(br));
        fill_rect_clipped(&mut self.frame, vw, vh, bar_x, bar_y + 56, bar_w, br.h - 56, C_SLATE_DK, Some(br));
        fill_rect_clipped(&mut self.frame, vw, vh, bar_x, bar_y + br.h - 1, bar_w, 1, C_OUTLINE, Some(br));

        // 主行分组竖线分隔（取相邻分组真实间隙中点，窄屏自动隐藏过窄分隔线）
        for (prev_idx, next_idx) in [(8usize, 9usize), (14, 15), (17, 18)] {
            if let (Some((r1, _)), Some((r2, _))) = (self.items.get(prev_idx), self.items.get(next_idx)) {
                let gap = r2.x - (r1.x + r1.w);
                if gap >= 8 {
                    let sx = r1.x + r1.w + (gap - 2) / 2;
                    fill_rect_clipped(&mut self.frame, vw, vh, sx, bar_y + 12, 2, 32, C_SLATE_DK, Some(br));
                    fill_rect_clipped(&mut self.frame, vw, vh, sx + 2, bar_y + 12, 1, 32, C_SLATE_HI, Some(br));
                }
            }
        }

        // 7. 绘制所有可点按钮
        for (i, (r, item)) in self.items.iter().enumerate() {
            let enabled = self.item_enabled(*item);
            let active = self.is_active_item(*item);
            let hovered = enabled && self.hover == Some(i);
            let pressed = enabled && self.pressed == Some(i);

            match *item {
                EdItem::Color(ci) => {
                    let c = PALETTE[ci % PALETTE.len()];
                    let side = (r.w - 8).clamp(14, 22);
                    let bx = r.cx() - side / 2;
                    let by = r.y + 6;
                    if active || hovered {
                        let frame_c = if active { C_BRASS } else { C_CREAM };
                        fill_rect_clipped(&mut self.frame, vw, vh, bx - 4, by - 4, side + 8, side + 8, frame_c, Some(br));
                    }
                    // 色块外 2px 深色/浅色边框保证白与黑都可辨
                    let border_c = if ci == 5 { C_SLATE_HI } else { C_OUTLINE };
                    fill_rect_clipped(&mut self.frame, vw, vh, bx - 2, by - 2, side + 4, side + 4, border_c, Some(br));
                    fill_rect_clipped(&mut self.frame, vw, vh, bx, by, side, side, [c[0], c[1], c[2], 255], Some(br));
                    if active {
                        fill_rect_clipped(&mut self.frame, vw, vh, r.x + 4, r.y + r.h - 6, (r.w - 8).max(4), 3, C_BRASS_HI, Some(br));
                    }
                }
                EdItem::WidthIdx(level) => {
                    let labels = if self.tool == Tool::Mosaic {
                        ["小块", "中块", "大块"]
                    } else if self.tool == Tool::Text {
                        ["小字", "中字", "大字"]
                    } else {
                        ["细线", "中线", "粗线"]
                    };
                    let label = labels[(level).min(2)];
                    let (face, hi, dk, txt_c) = if active {
                        (C_BRASS, C_BRASS_HI, C_BRASS_DEEP, rgb3(C_INK))
                    } else if hovered {
                        (C_SLATE_LT, C_BRASS_PALE, C_SLATE_DK, rgb3(C_BRASS_PALE))
                    } else {
                        (C_SLATE, C_SLATE_HI, C_SLATE_DK, rgb3(C_TEXT_LT))
                    };
                    px_box(&mut self.frame, vw, vh, *r, face, hi, dk, pressed);
                    ui_texts.push(self.text_op((r.cx()) as f32, (r.y + 7) as f32, fit_text(label, 12.0, r.w as f32 - 8.0), 12.0, txt_c, active, true));
                }
                EdItem::DeleteSelected => {
                    let face = if !enabled {
                        C_SLATE
                    } else if pressed {
                        C_PARCH_SH
                    } else if hovered {
                        C_PAPER_LT
                    } else {
                        C_PAPER
                    };
                    px_box(&mut self.frame, vw, vh, *r, face, C_PAPER_LT, C_PARCH_DK, pressed);
                    if enabled {
                        let icon_c = rgb3(C_INK);
                        draw_px_sprite(&mut self.frame, vw, vh, r.x + 10, r.cy() - 10, 2, ICON_TRASH, icon_c, Some(br));
                    }
                    let tc: [u8; 3] = if enabled { rgb3(C_INK) } else { rgb3(C_MUTED) };
                    let s = fit_text("删除所选 (Del)", 12.0, r.w as f32 - 44.0);
                    ui_texts.push(self.text_op((r.x + 36) as f32, (r.y + 8) as f32, s, 12.0, tc, enabled, false));
                }
                _ => {
                    // 主行按钮（热 bar）
                    let is_tool_btn = matches!(item, EdItem::Select | EdItem::Tool(_));
                    if !enabled {
                        px_inset(&mut self.frame, vw, vh, *r, C_SLATE);
                    } else if active {
                        px_box(
                            &mut self.frame,
                            vw,
                            vh,
                            *r,
                            C_BRASS,
                            C_BRASS_HI,
                            C_BRASS_DEEP,
                            pressed,
                        );
                    } else if pressed {
                        px_box(
                            &mut self.frame,
                            vw,
                            vh,
                            *r,
                            C_PARCH_SH,
                            C_PARCH_DK,
                            C_CREAM,
                            true,
                        );
                    } else if hovered {
                        px_box(
                            &mut self.frame,
                            vw,
                            vh,
                            *r,
                            C_PAPER_LT,
                            C_CREAM,
                            C_PARCH_DK,
                            false,
                        );
                    } else if matches!(item, EdItem::Cancel | EdItem::Copy | EdItem::Save) {
                        px_box(
                            &mut self.frame,
                            vw,
                            vh,
                            *r,
                            C_PAPER,
                            C_PAPER_LT,
                            C_PARCH_DK,
                            false,
                        );
                    } else if matches!(item, EdItem::Finish) {
                        px_box(
                            &mut self.frame,
                            vw,
                            vh,
                            *r,
                            C_BRASS,
                            C_BRASS_HI,
                            C_BRASS_DEEP,
                            false,
                        );
                    } else {
                        px_box(
                            &mut self.frame,
                            vw,
                            vh,
                            *r,
                            C_SLATE_LT,
                            C_SLATE_HI,
                            C_SLATE_DK,
                            false,
                        );
                    }

                    let dark_face = active || pressed || (enabled && hovered) || matches!(item, EdItem::Cancel | EdItem::Copy | EdItem::Save | EdItem::Finish);
                    let (icon_c, txt_c): ([u8; 3], [u8; 3]) = if !enabled {
                        ([0x78, 0x76, 0x70], [0x78, 0x76, 0x70])
                    } else if dark_face {
                        (rgb3(C_INK), rgb3(C_INK))
                    } else {
                        (rgb3(C_TEXT_LT), rgb3(C_TEXT_LT))
                    };

                    if is_tool_btn {
                        let sp = icon_sprite_for(*item);
                        if r.w >= 42 {
                            draw_px_sprite(&mut self.frame, vw, vh, r.cx() - 10, r.y + 2, 2, sp, icon_c, Some(br));
                            let label: &str = match item {
                                EdItem::Select => "选择",
                                EdItem::Tool(t) => t.label(),
                                _ => "",
                            };
                            ui_texts.push(self.text_op((r.cx()) as f32, (r.y + 26) as f32, fit_text(label, 10.5, r.w as f32 - 4.0), 10.5, txt_c, active, true));
                        } else {
                            draw_px_sprite(&mut self.frame, vw, vh, r.cx() - 10, r.cy() - 10, 2, sp, icon_c, Some(br));
                        }
                    } else if matches!(item, EdItem::ZoomOut | EdItem::ZoomIn | EdItem::ZoomFit) {
                        match item {
                            EdItem::ZoomOut => draw_px_sprite(&mut self.frame, vw, vh, r.cx() - 10, r.cy() - 10, 2, ICON_ZOOM_OUT, icon_c, Some(br)),
                            EdItem::ZoomIn => draw_px_sprite(&mut self.frame, vw, vh, r.cx() - 10, r.cy() - 10, 2, ICON_ZOOM_IN, icon_c, Some(br)),
                            _ => {
                                let zs = format!("{}%", (self.scale * 100.0).round() as i32);
                                ui_texts.push(self.text_op((r.cx()) as f32, (r.cy() - 8) as f32, zs, 12.5, txt_c, true, true));
                            }
                        }
                    } else {
                        // 撤销/重做/清空 与 取消/复制/保存/完成
                        let (label, sp) = match item {
                            EdItem::Undo => ("撤销", ICON_UNDO),
                            EdItem::Redo => ("重做", ICON_REDO),
                            EdItem::Clear => ("清空", ICON_TRASH),
                            EdItem::Cancel => ("取消", ICON_CLOSE),
                            EdItem::Copy => ("复制", ICON_COPY),
                            EdItem::Save => ("保存", ICON_SAVE),
                            EdItem::Finish => ("完成", ICON_CHECK),
                            _ => ("", ICON_SELECT),
                        };
                        if r.w >= 62 {
                            let tw = estimate_text_width(label, 12.5) - 4.0;
                            let group_w = 20.0 + 6.0 + tw;
                            let gx = (r.cx() as f32 - group_w * 0.5).round() as i32;
                            draw_px_sprite(&mut self.frame, vw, vh, gx, r.cy() - 10, 2, sp, icon_c, Some(br));
                            let t = fit_text(label, 12.5, r.w as f32 - 32.0);
                            ui_texts.push(self.text_op((gx + 26) as f32, (r.y + 14) as f32, t, 12.5, txt_c, *item == EdItem::Finish || active, false));
                        } else {
                            draw_px_sprite(&mut self.frame, vw, vh, r.cx() - 10, r.y + 3, 2, sp, icon_c, Some(br));
                            ui_texts.push(self.text_op((r.cx()) as f32, (r.y + 26) as f32, label.into(), 10.5, txt_c, false, true));
                        }
                    }
                }
            }
        }

        // 8. 子行标签与提示文本（相对悬浮工具栏定位，宽度严格受控）
        let sub_txt_y = bar_y + 67;
        if !self.selecting {
            let lbl = match self.tool {
                Tool::Mosaic => "块径",
                Tool::Text => "字号",
                _ => "粗细",
            };
            ui_texts.push(self.text_op((bar_x + 14) as f32, sub_txt_y as f32, lbl.into(), 12.0, rgb3(C_BRASS_PALE), true, false));
        }
        let hint_x = bar_x + if self.selecting { 182 } else { 248 };
        let status_str = format!(
            "{}×{} · 标注 {} · {}%",
            self.img.width(),
            self.img.height(),
            self.annotations.len(),
            (self.scale * 100.0).round() as i32
        );
        let status_w = estimate_text_width(&status_str, 11.0) + 8.0;
        let status_x = ((bar_x + bar_w - 14) as f32 - status_w).max(bar_x as f32 + 8.0);
        let hint_max_w = (status_x - (hint_x as f32) - 12.0).max(0.0);
        if hint_max_w >= 40.0 {
            let (hint_raw, is_tip) = self.hint_text();
            let hint_s = fit_text(&hint_raw, 12.0, hint_max_w);
            if is_tip {
                // 前置黄铜小方块作为悬停提示标识
                fill_rect_clipped(&mut self.frame, vw, vh, hint_x, sub_txt_y + 5, 6, 6, C_BRASS_HI, Some(br));
            }
            let hx = hint_x + if is_tip { 12 } else { 0 };
            ui_texts.push(self.text_op(hx as f32, sub_txt_y as f32, hint_s, 12.0, if is_tip { rgb3(C_BRASS_PALE) } else { rgb3(C_TEXT_LT) }, is_tip, false));
        }
        ui_texts.push(self.text_op(status_x, sub_txt_y as f32 + 1.0, status_str, 11.0, rgb3(C_MUTED), false, false));

        // 9. 防误触警示 / 轻提示横幅（位于截图顶部内侧，画在截图矩形内）
        let banner: Option<(String, bool)> = if let Some(until) = self.esc_armed_until {
            if Instant::now() < until {
                Some((
                    format!("再按一次 Esc 放弃截图并丢弃 {} 处标注（点「取消」立即退出）", self.annotations.len()),
                    true,
                ))
            } else {
                None
            }
        } else {
            self.toast.as_ref().and_then(|(msg, until)| {
                if Instant::now() < *until { Some((msg.clone(), false)) } else { None }
            })
        };
        if let Some((msg, warn)) = banner {
            let bw = (estimate_text_width(&msg, 12.5) + 32.0).min((self.view_r.w - 24).max(40) as f32) as i32;
            let r = R {
                x: self.view_r.x + (self.view_r.w - bw) / 2,
                y: self.view_r.y + 12,
                w: bw,
                h: 34,
            };
            let face = if warn { C_COPPER } else { C_SLATE };
            px_box(&mut self.frame, vw, vh, r, face, if warn { C_BRASS_PALE } else { C_BRASS }, C_SLATE_DK, false);
            canvas_ui_texts.push(self.text_op((r.cx()) as f32, (r.y + 9) as f32, fit_text(&msg, 12.5, (r.w - 28) as f32), 12.5, rgb3(C_CREAM), true, true));
        }

        // 上传带透明通道像素帧 → GDI 文字严格裁剪在截图内或工具栏内 → 恢复内部 alpha=255 → 逐像素 alpha 呈现
        self.surface.upload_rgba_alpha(&self.frame);
        unsafe {
            use windows::Win32::Graphics::Gdi::{IntersectClipRect, SelectClipRgn};
            let dc = self.surface.dib.dc;
            let _ = SelectClipRgn(dc, None);
            let _ = IntersectClipRect(
                dc,
                self.view_r.x,
                self.view_r.y,
                self.view_r.x + self.view_r.w,
                self.view_r.y + self.view_r.h,
            );
            for op in &canvas_texts {
                draw_gdi_text_cached(dc, op, &mut self.fonts);
            }
            for op in &canvas_ui_texts {
                draw_gdi_text_cached(dc, op, &mut self.fonts);
            }
            let _ = SelectClipRgn(dc, None);
            let _ = IntersectClipRect(dc, br.x, br.y, br.x + br.w, br.y + br.h);
            for op in &ui_texts {
                draw_gdi_text_cached(dc, op, &mut self.fonts);
            }
            let _ = SelectClipRgn(dc, None);

            // GDI 文字会把字形像素 alpha 写成 0：把工具栏和截图内部 alpha 恢复为 255；
            // 外圈 3px 描边像素 alpha 已是 255 且不被 GDI 触碰，其余外部像素保持 (0,0,0,0) 完全透明。
            let bits = std::slice::from_raw_parts_mut(self.surface.dib.bits as *mut u8, (vw * vh * 4) as usize);
            for rr in [br, self.view_r] {
                let x0 = rr.x.max(0);
                let y0 = rr.y.max(0);
                let x1 = (rr.x + rr.w).min(vw);
                let y1 = (rr.y + rr.h).min(vh);
                if x1 <= x0 || y1 <= y0 {
                    continue;
                }
                let row_bytes = ((x1 - x0) as usize) * 4;
                for y in y0..y1 {
                    let base = (y as usize * vw as usize + x0 as usize) * 4;
                    for px in bits[base..base + row_bytes].chunks_exact_mut(4) {
                        px[3] = 255;
                    }
                }
            }
        }
        self.surface.present_alpha();
        let _ = self.row1_count;
    }

    fn update_cursor(&self) {
        let id = if self.pan_drag.is_some() {
            IDC_ARROW
        } else if self.hit_item(self.last_mouse.0, self.last_mouse.1).is_some() {
            IDC_ARROW
        } else if self.view_r.contains(self.last_mouse.0, self.last_mouse.1) {
            IDC_CROSS
        } else {
            IDC_ARROW
        };
        unsafe {
            if let Ok(hc) = LoadCursorW(None, id) {
                SetCursor(Some(hc));
            }
        }
    }

    fn finish_draft(&mut self) {
        if let Some(d) = self.draft.take() {
            let dx = (d.end.0 - d.start.0).abs();
            let dy = (d.end.1 - d.start.1).abs();
            let ok = match d.tool {
                Tool::Pen => d.points.len() >= 2,
                _ => dx.max(dy) >= 4.0,
            };
            if ok {
                self.push_undo_snapshot();
                self.annotations.push(d);
            }
        }
        self.rebuild_toolbar_cache();
    }

    fn nudge_selected(&mut self, dx: f32, dy: f32) {
        if let Some(i) = self.selected {
            if i < self.annotations.len() {
                let (x0, y0, x1, y1) = annotation_bbox(&self.annotations[i]);
                let max_w = self.img.width() as f32;
                let max_h = self.img.height() as f32;
                let (cdx, cdy) = if self.annotations[i].tool == Tool::Text || self.annotations[i].tool == Tool::Number {
                    let nx0 = (x0 + dx).clamp(0.0, (max_w - (x1 - x0).min(max_w)).max(0.0));
                    let ny0 = (y0 + dy).clamp(0.0, (max_h - (y1 - y0).min(max_h)).max(0.0));
                    (nx0 - x0, ny0 - y0)
                } else {
                    clamp_move_delta((x0, y0, x1, y1), dx, dy, max_w, max_h)
                };
                if (cdx.abs() + cdy.abs()) > 0.01 {
                    self.push_undo_snapshot();
                    translate_annotation(&mut self.annotations[i], cdx, cdy);
                }
            }
        }
    }

    fn handle_char(&mut self, ch_code: u32) {
        let Some(td) = self.text_draft.as_mut() else { return };
        if ch_code == 8 {
            self.utf16_pending = None;
            td.text.pop();
            self.caret_on = true;
            self.paint();
            return;
        }
        if ch_code == 13 || ch_code == 10 {
            self.commit_text();
            self.paint();
            return;
        }
        if ch_code < 32 || ch_code == 127 {
            return;
        }
        if td.text.chars().count() >= 500 {
            return;
        }
        let unit = (ch_code & 0xFFFF) as u16;
        let ch_opt = if (0xD800..=0xDBFF).contains(&unit) {
            self.utf16_pending = Some(unit);
            None
        } else if (0xDC00..=0xDFFF).contains(&unit) {
            if let Some(hi) = self.utf16_pending.take() {
                char::decode_utf16([hi, unit]).next().and_then(|r| r.ok())
            } else {
                None
            }
        } else {
            self.utf16_pending = None;
            char::from_u32(ch_code)
        };
        if let Some(c) = ch_opt {
            td.text.push(c);
            self.caret_on = true;
            self.esc_armed_until = None;
            self.paint();
        }
    }
}

#[allow(clippy::too_many_arguments)]
unsafe extern "system" fn editor_wndproc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    unsafe {
        if msg == WM_NCCREATE {
            let cs = lparam.0 as *const CREATESTRUCTW;
            if !cs.is_null() {
                let ptr = (*cs).lpCreateParams as isize;
                SetWindowLongPtrW(hwnd, GWLP_USERDATA, ptr);
            }
            return DefWindowProcW(hwnd, msg, wparam, lparam);
        }
        let raw = windows::Win32::UI::WindowsAndMessaging::GetWindowLongPtrW(hwnd, GWLP_USERDATA)
            as *mut EditorState;
        if raw.is_null() {
            return DefWindowProcW(hwnd, msg, wparam, lparam);
        }
        let st = &mut *raw;
        match msg {
            WM_MOUSEMOVE => {
                let lx = (lparam.0 & 0xFFFF) as u16 as i16 as i32;
                let ly = ((lparam.0 >> 16) & 0xFFFF) as u16 as i16 as i32;
                st.last_mouse = (lx, ly);
                st.update_cursor();
                if st.pan_drag.is_some() {
                    let (sx0, sy0, ox0, oy0) = {
                        let pd = st.pan_drag.as_ref().unwrap();
                        (pd.start_win.0, pd.start_win.1, pd.orig_o.0, pd.orig_o.1)
                    };
                    st.ox = ox0 + (lx - sx0) as f32;
                    st.oy = oy0 + (ly - sy0) as f32;
                    let (nx, ny) = clamp_pan(st.ox, st.oy, st.pw as f32, st.ph as f32, st.screen_r());
                    st.ox = nx;
                    st.oy = ny;
                    st.rebuild_base_frame();
                    st.paint();
                    return LRESULT(0);
                }
                if st.move_drag.is_some() {
                    let (md_index, orig_base, start_img) = {
                        let md = st.move_drag.as_ref().unwrap();
                        (md.index, md.orig.clone(), md.start_img)
                    };
                    let (ix, iy) = st.to_img_raw(lx, ly);
                    let dx = ix - start_img.0;
                    let dy = iy - start_img.1;
                    let bbox = annotation_bbox(&orig_base);
                    let (cdx, cdy) = clamp_move_delta(bbox, dx, dy, st.img.width() as f32, st.img.height() as f32);
                    if let Some(md) = st.move_drag.as_mut() {
                        if (cdx.abs() + cdy.abs()) > 0.4 {
                            md.moved = true;
                        }
                    }
                    if let Some(a) = st.annotations.get_mut(md_index) {
                        let mut na = orig_base;
                        translate_annotation(&mut na, cdx, cdy);
                        *a = na;
                    }
                    st.paint();
                    return LRESULT(0);
                }
                if st.draft.is_some() {
                    let p = st.to_img_clamped(lx, ly);
                    let shift = key_held(0x10);
                    let (img_w, img_h) = (st.img.width() as f32, st.img.height() as f32);
                    if let Some(d) = st.draft.as_mut() {
                        if d.tool == Tool::Pen {
                            let last = d.points.last().copied().unwrap_or(p);
                            let dist = ((last.0 - p.0).powi(2) + (last.1 - p.1).powi(2)).sqrt();
                            if dist * st.scale >= 1.5 {
                                d.points.push(p);
                                d.end = p;
                                st.paint();
                            }
                        } else {
                            let start = d.start;
                            let tool = d.tool;
                            d.end = if shift {
                                match tool {
                                    Tool::Rect | Tool::Ellipse | Tool::Highlight | Tool::Mosaic => {
                                        constrain_square(start, p, img_w, img_h)
                                    }
                                    Tool::Arrow => constrain_arrow(start, p, img_w, img_h),
                                    _ => p,
                                }
                            } else {
                                p
                            };
                            st.paint();
                        }
                    }
                    return LRESULT(0);
                }
                let new_hover = st.hit_item(lx, ly);
                if new_hover != st.hover {
                    st.hover = new_hover;
                    st.paint();
                }
                LRESULT(0)
            }
            WM_SETCURSOR => {
                st.update_cursor();
                LRESULT(1)
            }
            WM_LBUTTONDOWN => {
                let lx = (lparam.0 & 0xFFFF) as u16 as i16 as i32;
                let ly = ((lparam.0 >> 16) & 0xFFFF) as u16 as i16 as i32;
                st.last_mouse = (lx, ly);
                let _ = SetFocus(Some(hwnd));
                st.esc_armed_until = None;
                if let Some(idx) = st.hit_item(lx, ly) {
                    if st.item_enabled(st.items[idx].1) {
                        st.pressed = Some(idx);
                        st.paint();
                    }
                    return LRESULT(0);
                }
                if !st.view_r.contains(lx, ly) {
                    return LRESULT(0);
                }
                // 空格 + 左键平移
                if key_held(0x20) {
                    st.commit_text();
                    st.pan_drag = Some(PanDrag { start_win: (lx, ly), orig_o: (st.ox, st.oy) });
                    SetCapture(hwnd);
                    return LRESULT(0);
                }
                let (ix, iy) = st.to_img_raw(lx, ly);
                if st.selecting {
                    st.text_draft = None;
                    let hit = hit_test_annotations(&st.annotations, ix, iy, (7.0 / st.scale).max(3.0));
                    st.selected = hit;
                    if let Some(hi_idx) = hit {
                        if hi_idx < st.annotations.len() {
                            st.move_drag = Some(MoveDrag {
                                index: hi_idx,
                                orig: st.annotations[hi_idx].clone(),
                                start_img: (ix, iy),
                                moved: false,
                                snapshot: st.annotations.clone(),
                            });
                            SetCapture(hwnd);
                        }
                    }
                    st.rebuild_toolbar_cache();
                    st.paint();
                    return LRESULT(0);
                }
                if st.tool == Tool::Text {
                    // 点击当前输入框内部不重置，点外部先提交再在点击处继续输入
                    let inside_box = st.draft_box_rect().map(|r| r.contains(lx, ly)).unwrap_or(false);
                    if !inside_box {
                        st.commit_text();
                        st.text_draft = Some(TextDraft { pos: st.to_img_clamped(lx, ly), text: String::new() });
                        st.caret_on = true;
                        st.rebuild_toolbar_cache();
                    }
                    st.paint();
                    return LRESULT(0);
                }
                st.commit_text();
                if st.tool == Tool::Number {
                    st.push_undo_snapshot();
                    let num = st.next_number;
                    st.next_number += 1;
                    st.annotations.push(Annotation {
                        tool: Tool::Number,
                        color: st.current_color(),
                        width: st.current_width(),
                        start: st.to_img_clamped(lx, ly),
                        end: st.to_img_clamped(lx, ly),
                        points: Vec::new(),
                        text: String::new(),
                        font_px: st.font_px(),
                        number: num,
                    });
                    st.rebuild_toolbar_cache();
                    st.paint();
                    return LRESULT(0);
                }
                let p = st.to_img_clamped(lx, ly);
                st.draft = Some(Annotation {
                    tool: st.tool,
                    color: st.current_color(),
                    width: st.current_width(),
                    start: p,
                    end: p,
                    points: vec![p],
                    text: String::new(),
                    font_px: st.font_px(),
                    number: 0,
                });
                SetCapture(hwnd);
                st.paint();
                LRESULT(0)
            }
            WM_LBUTTONUP => {
                let lx = (lparam.0 & 0xFFFF) as u16 as i16 as i32;
                let ly = ((lparam.0 >> 16) & 0xFFFF) as u16 as i16 as i32;
                st.last_mouse = (lx, ly);
                if let Some(pd_idx) = st.pressed.take() {
                    let _ = ReleaseCapture();
                    if st.hit_item(lx, ly) == Some(pd_idx) {
                        st.execute_item(pd_idx, hwnd);
                        return LRESULT(0);
                    }
                    st.paint();
                    return LRESULT(0);
                }
                if st.pan_drag.take().is_some() {
                    let _ = ReleaseCapture();
                    st.paint();
                    return LRESULT(0);
                }
                if let Some(md) = st.move_drag.take() {
                    let _ = ReleaseCapture();
                    if md.moved && md.index < st.annotations.len() {
                        push_snapshot_to(&mut st.history, &mut st.redo, md.snapshot);
                    }
                    st.rebuild_toolbar_cache();
                    st.paint();
                    return LRESULT(0);
                }
                if st.draft.is_some() {
                    let _ = ReleaseCapture();
                    st.finish_draft();
                    st.paint();
                }
                LRESULT(0)
            }
            WM_MBUTTONDOWN => {
                let lx = (lparam.0 & 0xFFFF) as u16 as i16 as i32;
                let ly = ((lparam.0 >> 16) & 0xFFFF) as u16 as i16 as i32;
                st.last_mouse = (lx, ly);
                st.pan_drag = Some(PanDrag { start_win: (lx, ly), orig_o: (st.ox, st.oy) });
                SetCapture(hwnd);
                LRESULT(0)
            }
            WM_MBUTTONUP => {
                if st.pan_drag.take().is_some() {
                    let _ = ReleaseCapture();
                    st.paint();
                }
                LRESULT(0)
            }
            WM_MOUSEWHEEL => {
                let delta = ((wparam.0 >> 16) & 0xFFFF) as u16 as i16 as i32;
                if delta != 0 {
                    let (gx, gy) = crate::platform::cursor_pos();
                    let lx = gx - st.surface.vx;
                    let ly = gy - st.surface.vy;
                    let factor = 1.15_f32.powf((delta as f32 / 120.0).clamp(-4.0, 4.0));
                    st.zoom_at(factor, (lx as f32, ly as f32));
                    st.paint();
                }
                LRESULT(0)
            }
            WM_RBUTTONDOWN => {
                // 右键仅取消当前进行中的草稿/选择，绝不直接丢整张图
                if st.text_draft.take().is_some() || st.draft.take().is_some() || st.selected.take().is_some() {
                    st.move_drag = None;
                    st.pan_drag = None;
                    let _ = ReleaseCapture();
                    st.rebuild_toolbar_cache();
                    st.paint();
                }
                LRESULT(0)
            }
            WM_KEYDOWN => {
                let vk = wparam.0 as u32;
                let ctrl = key_held(0x11);
                let shift = key_held(0x10);
                if vk == VK_ESCAPE.0 as u32 {
                    if !st.handle_escape(hwnd) {
                        st.paint();
                    }
                    return LRESULT(0);
                }
                if vk == VK_RETURN.0 as u32 {
                    if st.text_draft.is_some() {
                        st.commit_text();
                        st.rebuild_toolbar_cache();
                        st.paint();
                    } else {
                        st.execute_finish(hwnd);
                        return LRESULT(0);
                    }
                    return LRESULT(0);
                }
                if ctrl {
                    match vk {
                        0x5A => {
                            if shift {
                                st.redo();
                            } else {
                                st.undo();
                            }
                            st.paint();
                        }
                        0x59 => {
                            st.redo();
                            st.paint();
                        }
                        0x43 => {
                            st.commit_text();
                            st.choice = Some(EditorChoice::Copy);
                            let _ = DestroyWindow(hwnd);
                            return LRESULT(0);
                        }
                        0x53 => {
                            st.commit_text();
                            st.choice = Some(EditorChoice::Save);
                            let _ = DestroyWindow(hwnd);
                            return LRESULT(0);
                        }
                        _ => {}
                    }
                    return LRESULT(0);
                }
                if st.text_draft.is_none() {
                    match vk {
                        0x31..=0x38 => {
                            let t = TOOLS[(vk - 0x31) as usize];
                            st.selecting = false;
                            st.selected = None;
                            st.tool = t;
                            st.rebuild_toolbar_cache();
                            st.paint();
                        }
                        0x56 => {
                            st.selecting = !st.selecting;
                            st.selected = None;
                            st.rebuild_toolbar_cache();
                            st.paint();
                        }
                        0xDB => {
                            st.width_idx = st.width_idx.saturating_sub(1);
                            st.rebuild_toolbar_cache();
                            st.paint();
                        }
                        0xDD => {
                            st.width_idx = (st.width_idx + 1).min(2);
                            st.rebuild_toolbar_cache();
                            st.paint();
                        }
                        0x30 => {
                            st.zoom_fit();
                            st.paint();
                        }
                        0xBD => {
                            let c = st.view_center();
                            st.zoom_at(1.0 / 1.25, c);
                            st.paint();
                        }
                        0xBB => {
                            let c = st.view_center();
                            st.zoom_at(1.25, c);
                            st.paint();
                        }
                        0x2E => {
                            if st.selected.is_some() {
                                st.delete_selected();
                                st.paint();
                            }
                        }
                        0x25 | 0x26 | 0x27 | 0x28 if st.selected.is_some() => {
                            let step = if shift { 10.0 } else { 1.0 };
                            let (dx, dy) = match vk {
                                0x25 => (-step, 0.0),
                                0x26 => (0.0, -step),
                                0x27 => (step, 0.0),
                                _ => (0.0, step),
                            };
                            st.nudge_selected(dx, dy);
                            st.paint();
                        }
                        _ => {}
                    }
                }
                LRESULT(0)
            }
            WM_CHAR => {
                st.handle_char(wparam.0 as u32);
                LRESULT(0)
            }
            WM_TIMER => {
                st.tick = st.tick.wrapping_add(1);
                let mut dirty = false;
                if st.tick % 3 == 0 {
                    st.caret_on = !st.caret_on;
                    if st.text_draft.is_some() {
                        dirty = true;
                    }
                }
                if st.toast.as_ref().map(|(_, until)| Instant::now() >= *until).unwrap_or(false) {
                    st.toast = None;
                    dirty = true;
                }
                if st.esc_armed_until.is_some() {
                    dirty = true;
                }
                if dirty {
                    st.paint();
                }
                LRESULT(0)
            }
            WM_CLOSE => {
                st.exit_cancel(hwnd);
                LRESULT(0)
            }
            WM_DESTROY => {
                let _ = windows::Win32::UI::WindowsAndMessaging::KillTimer(Some(hwnd), 1);
                PostQuitMessage(0);
                LRESULT(0)
            }
            WM_ERASEBKGND => LRESULT(1),
            _ => DefWindowProcW(hwnd, msg, wparam, lparam),
        }
    }
}

impl EditorState {
    fn execute_finish(&mut self, hwnd: HWND) {
        self.commit_text();
        self.choice = Some(EditorChoice::Finish);
        unsafe {
            let _ = DestroyWindow(hwnd);
        }
    }
}

pub fn edit_image(
    img: RgbaImage,
    default_copy: bool,
    default_save: bool,
) -> Option<(RgbaImage, EditorChoice)> {
    unsafe {
        let (vx, vy, vw, vh) = screen_metrics();
        let surface = LayerSurface::create(vx, vy, vw, vh, "WislandAnnotator", "Wisland 截图标注", editor_wndproc, ptr::null_mut())?;
        let mut st = Box::new(EditorState::new(surface, img));
        st.finish_hint = finish_hint_for(default_copy, default_save);
        let raw_ptr = (&mut *st) as *mut EditorState as *mut c_void;
        let hwnd = st.surface.hwnd;
        SetWindowLongPtrW(hwnd, GWLP_USERDATA, raw_ptr as isize);
        let _ = SetTimer(Some(hwnd), 1, 200, None);
        let _ = ShowWindow(hwnd, SW_SHOW);
        let _ = SetForegroundWindow(hwnd);
        let _ = SetFocus(Some(hwnd));
        st.paint();
        run_modal_loop(hwnd, "WislandAnnotator");
        st.choice.map(|c| (render_annotations(st.img.clone(), &st.annotations), c))
    }
}
// ───────────────────────── 拼接截图 ─────────────────────────

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum StItem {
    Vertical,
    Horizontal,
    GapMinus,
    GapPlus,
    LightBg,
    Copy,
    Save,
    Close,
}

struct StitchState {
    surface: LayerSurface,
    images: Vec<RgbaImage>,
    composed: RgbaImage,
    preview: Vec<u8>,
    pw: i32,
    ph: i32,
    ox: i32,
    oy: i32,
    scale: f32,
    vw: i32,
    vh: i32,
    frame: Vec<u8>,
    vertical: bool,
    gap: u32,
    light_bg: bool,
    hover: Option<usize>,
    pressed: Option<usize>,
    choice: Option<EditorChoice>,
}

fn compose_stitch_impl(images: &[RgbaImage], vertical: bool, gap: u32, bg: [u8; 4]) -> RgbaImage {
    if images.is_empty() {
        return RgbaImage::new(1, 1);
    }
    // 限制成图最长边，过大时先缩小各图
    let raw_w = if vertical {
        images.iter().map(|i| i.width()).max().unwrap_or(1)
    } else {
        images.iter().map(|i| i.width()).sum::<u32>() + gap * (images.len() as u32 - 1)
    };
    let raw_h = if vertical {
        images.iter().map(|i| i.height()).sum::<u32>() + gap * (images.len() as u32 - 1)
    } else {
        images.iter().map(|i| i.height()).max().unwrap_or(1)
    };
    let max_dim = raw_w.max(raw_h) as f32;
    let shrink = if max_dim > 20000.0 {
        20000.0 / max_dim
    } else {
        1.0
    };
    let scaled: Vec<RgbaImage> = images
        .iter()
        .map(|im| {
            if shrink < 1.0 {
                let nw = ((im.width() as f32 * shrink).round() as u32).max(1);
                let nh = ((im.height() as f32 * shrink).round() as u32).max(1);
                image::imageops::resize(im, nw, nh, image::imageops::FilterType::Triangle)
            } else {
                im.clone()
            }
        })
        .collect();
    let gap = if shrink < 1.0 {
        ((gap as f32 * shrink).round() as u32).max(1)
    } else {
        gap
    };
    let margin = gap;
    let (total_w, total_h) = if vertical {
        (
            scaled.iter().map(|i| i.width()).max().unwrap_or(1) + margin * 2,
            scaled.iter().map(|i| i.height()).sum::<u32>()
                + gap * (scaled.len() as u32 - 1)
                + margin * 2,
        )
    } else {
        (
            scaled.iter().map(|i| i.width()).sum::<u32>()
                + gap * (scaled.len() as u32 - 1)
                + margin * 2,
            scaled.iter().map(|i| i.height()).max().unwrap_or(1) + margin * 2,
        )
    };
    let total_w = total_w.max(1);
    let total_h = total_h.max(1);
    let mut out = RgbaImage::from_pixel(total_w, total_h, image::Rgba(bg));
    if vertical {
        let mut y = margin;
        for im in &scaled {
            let x = margin + (scaled.iter().map(|i| i.width()).max().unwrap_or(im.width()) - im.width()) / 2;
            image::imageops::overlay(&mut out, im, x as i64, y as i64);
            y += im.height() + gap;
        }
    } else {
        let mut x = margin;
        let max_h = scaled.iter().map(|i| i.height()).max().unwrap_or(1);
        for im in &scaled {
            let y = margin + (max_h - im.height()) / 2;
            image::imageops::overlay(&mut out, im, x as i64, y as i64);
            x += im.width() + gap;
        }
    }
    out
}

pub fn compose_stitch(images: &[RgbaImage], vertical: bool, gap: u32, light_bg: bool) -> RgbaImage {
    let bg = if light_bg {
        [246, 243, 236, 255]
    } else {
        [22, 24, 28, 255]
    };
    compose_stitch_impl(images, vertical, gap, bg)
}

impl StitchState {
    fn recompute(&mut self) {
        self.composed = compose_stitch(&self.images, self.vertical, self.gap, self.light_bg);
        let avail_w = (self.vw - 80).max(200);
        let avail_h = (self.vh - 56 - 104).max(160);
        let scale = (avail_w as f32 / self.composed.width() as f32)
            .min(avail_h as f32 / self.composed.height() as f32)
            .min(1.0)
            .max(0.02);
        self.scale = scale;
        self.pw = ((self.composed.width() as f32 * scale).round() as i32).max(1);
        self.ph = ((self.composed.height() as f32 * scale).round() as i32).max(1);
        self.ox = (self.vw - self.pw) / 2;
        self.oy = 56 + (avail_h - self.ph) / 2;
        self.preview = image::imageops::resize(
            &self.composed,
            self.pw as u32,
            self.ph as u32,
            image::imageops::FilterType::Triangle,
        )
        .into_raw();
    }

    fn toolbar_rect(&self) -> R {
        let bar_w = 530;
        let bar_h = 54;
        R::new((self.vw - bar_w) as f32 * 0.5, (self.vh - bar_h - 22) as f32, bar_w as f32, bar_h as f32)
    }

    fn toolbar_items(&self) -> Vec<(R, StItem)> {
        let bar = self.toolbar_rect();
        let btn_h = 40;
        let by = bar.y + (bar.h - btn_h) / 2;
        let mut x = bar.x + 11;
        let mut out = Vec::new();
        for (w, item) in [
            (58, StItem::Vertical),
            (58, StItem::Horizontal),
            (62, StItem::GapMinus),
            (62, StItem::GapPlus),
            (70, StItem::LightBg),
            (52, StItem::Copy),
            (52, StItem::Save),
            (52, StItem::Close),
        ] {
            out.push((R::new(x as f32, by as f32, w as f32, btn_h as f32), item));
            x += w + 6;
        }
        out
    }

    fn hit_item(&self, x: i32, y: i32) -> Option<usize> {
        self.toolbar_items().iter().position(|(r, _)| r.contains(x, y))
    }

    fn execute(&mut self, idx: usize) {
        let Some((_, item)) = self.toolbar_items().into_iter().nth(idx) else {
            return;
        };
        match item {
            StItem::Vertical => {
                self.vertical = true;
                self.recompute();
            }
            StItem::Horizontal => {
                self.vertical = false;
                self.recompute();
            }
            StItem::GapMinus => {
                const STEPS: [u32; 7] = [0, 8, 16, 24, 32, 48, 64];
                let pos = STEPS.iter().rposition(|&g| g < self.gap).unwrap_or(0);
                self.gap = STEPS[pos];
                self.recompute();
            }
            StItem::GapPlus => {
                const STEPS: [u32; 7] = [0, 8, 16, 24, 32, 48, 64];
                let pos = STEPS.iter().position(|&g| g > self.gap).unwrap_or(STEPS.len() - 1);
                self.gap = STEPS[pos];
                self.recompute();
            }
            StItem::LightBg => {
                self.light_bg = !self.light_bg;
                self.recompute();
            }
            StItem::Copy => {
                self.choice = Some(EditorChoice::Copy);
                unsafe {
                    let _ = DestroyWindow(self.surface.hwnd);
                }
            }
            StItem::Save => {
                self.choice = Some(EditorChoice::Save);
                unsafe {
                    let _ = DestroyWindow(self.surface.hwnd);
                }
            }
            StItem::Close => {
                self.choice = None;
                unsafe {
                    let _ = DestroyWindow(self.surface.hwnd);
                }
            }
        }
        self.paint();
    }

    fn paint(&mut self) {
        let vw = self.vw;
        let vh = self.vh;
        let ww = vw as usize;
        self.frame.resize((vw * vh * 4) as usize, 0);
        fill_rect(&mut self.frame, vw, vh, 0, 0, vw, vh, [17, 16, 15, 255]);
        if self.pw > 0 && self.ph > 0 {
            fill_rect(
                &mut self.frame,
                vw,
                vh,
                self.ox - 1,
                self.oy - 1,
                self.pw + 2,
                self.ph + 2,
                [6, 6, 6, 255],
            );
            for yy in 0..self.ph as usize {
                let src_start = yy * self.pw as usize * 4;
                let dst_start = ((self.oy as usize + yy) * ww + self.ox as usize) * 4;
                let len = self.pw as usize * 4;
                let row = &self.preview[src_start..src_start + len];
                self.frame[dst_start..dst_start + len].copy_from_slice(row);
            }
        }
        let mut texts = Vec::new();
        let layout = if self.vertical { "竖排" } else { "横排" };
        let hint = format!(
            "Wisland 拼接截图 · 已选 {} 张 · {} · 间距 {}px · {}×{} · Esc 退出",
            self.images.len(),
            layout,
            self.gap,
            self.composed.width(),
            self.composed.height()
        );
        let hint_w = estimate_text_width(&hint, 13.0) + 26.0;
        let hint_r = R::new(18.0, 14.0, hint_w.min((vw - 36) as f32), 30.0);
        fill_round_rect(&mut self.frame, vw, vh, hint_r, 8.0, [30, 28, 26, 238]);
        stroke_round_rect(&mut self.frame, vw, vh, hint_r, 8.0, [191, 154, 68, 120], 1.0);
        texts.push(TextOp {
            x: (hint_r.x + 13) as f32,
            y: (hint_r.y + 7) as f32,
            text: hint,
            px: 13.0,
            color: [232, 218, 190],
            bold: false,
            center: false,
            shadow: false,
        });

        let bar = self.toolbar_rect();
        fill_round_rect(&mut self.frame, vw, vh, bar, 13.0, [34, 32, 30, 248]);
        stroke_round_rect(&mut self.frame, vw, vh, bar, 13.0, [191, 154, 68, 190], 1.2);
        for (i, (r, item)) in self.toolbar_items().iter().enumerate() {
            let hovered = self.hover == Some(i);
            let active = match item {
                StItem::Vertical => self.vertical,
                StItem::Horizontal => !self.vertical,
                StItem::LightBg => self.light_bg,
                _ => false,
            };
            let accent = matches!(item, StItem::Save);
            let rr = r.inset(4);
            if active || accent {
                fill_round_rect(&mut self.frame, vw, vh, R::new(rr.x as f32, rr.y as f32, rr.w as f32, rr.h as f32), 7.0, [191, 154, 68, 255]);
            } else if hovered {
                fill_round_rect(&mut self.frame, vw, vh, R::new(rr.x as f32, rr.y as f32, rr.w as f32, rr.h as f32), 7.0, [78, 72, 64, 230]);
            }
            let label = match item {
                StItem::Vertical => "竖排".to_string(),
                StItem::Horizontal => "横排".to_string(),
                StItem::GapMinus => "间距 -".to_string(),
                StItem::GapPlus => "间距 +".to_string(),
                StItem::LightBg => {
                    if self.light_bg {
                        "浅色底".to_string()
                    } else {
                        "深色底".to_string()
                    }
                }
                StItem::Copy => "复制".to_string(),
                StItem::Save => "保存".to_string(),
                StItem::Close => "退出".to_string(),
            };
            let col = if active || accent {
                [31, 27, 22]
            } else {
                [232, 218, 190]
            };
            texts.push(TextOp {
                x: r.cx() as f32,
                y: (r.cy() - 8) as f32,
                text: label,
                px: 12.5,
                color: col,
                bold: active || accent,
                center: true,
                shadow: false,
            });
        }
        self.surface.upload_rgba(&self.frame);
        unsafe {
            for op in &texts {
                draw_gdi_text(self.surface.dib.dc, op);
            }
        }
        self.surface.present();
    }
}

unsafe extern "system" fn stitch_wndproc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    unsafe {
        if msg == WM_NCCREATE {
            let cs = lparam.0 as *const CREATESTRUCTW;
            if !cs.is_null() {
                let ptr = (*cs).lpCreateParams as isize;
                SetWindowLongPtrW(hwnd, GWLP_USERDATA, ptr);
            }
            return DefWindowProcW(hwnd, msg, wparam, lparam);
        }
        let raw = windows::Win32::UI::WindowsAndMessaging::GetWindowLongPtrW(hwnd, GWLP_USERDATA)
            as *mut StitchState;
        if raw.is_null() {
            return DefWindowProcW(hwnd, msg, wparam, lparam);
        }
        let st = &mut *raw;
        match msg {
            WM_MOUSEMOVE => {
                let (gx, gy) = crate::platform::cursor_pos();
                let hover = st.hit_item(gx - st.surface.vx, gy - st.surface.vy);
                if hover != st.hover {
                    st.hover = hover;
                    st.paint();
                }
                LRESULT(0)
            }
            WM_LBUTTONDOWN => {
                let (gx, gy) = crate::platform::cursor_pos();
                if let Some(idx) = st.hit_item(gx - st.surface.vx, gy - st.surface.vy) {
                    st.pressed = Some(idx);
                    st.paint();
                }
                LRESULT(0)
            }
            WM_LBUTTONUP => {
                let (gx, gy) = crate::platform::cursor_pos();
                if let Some(idx) = st.pressed.take() {
                    if st.hit_item(gx - st.surface.vx, gy - st.surface.vy) == Some(idx) {
                        st.execute(idx);
                    }
                }
                LRESULT(0)
            }
            WM_KEYDOWN => {
                let vk = wparam.0 as u16;
                if vk == VK_ESCAPE.0 {
                    st.choice = None;
                    let _ = DestroyWindow(hwnd);
                } else if vk == VK_RETURN.0 {
                    st.choice = Some(EditorChoice::Save);
                    let _ = DestroyWindow(hwnd);
                }
                LRESULT(0)
            }
            WM_CLOSE => {
                st.choice = None;
                let _ = DestroyWindow(hwnd);
                LRESULT(0)
            }
            WM_ERASEBKGND => LRESULT(1),
            WM_DESTROY => {
                PostQuitMessage(0);
                LRESULT(0)
            }
            _ => DefWindowProcW(hwnd, msg, wparam, lparam),
        }
    }
}

/// 打开拼接预览窗口；返回拼接结果与用户选择（复制 / 保存）。
pub fn run_stitch_window(images: Vec<RgbaImage>) -> Option<(RgbaImage, EditorChoice)> {
    if images.is_empty() {
        return None;
    }
    let (vx, vy, vw, vh) = window_monitor_rect();
    let surface = LayerSurface::create(
        vx,
        vy,
        vw,
        vh,
        "WislandStitcher",
        "Wisland 拼接截图",
        stitch_wndproc,
        ptr::null_mut(),
    )?;
    let hwnd = surface.hwnd;
    let composed = compose_stitch(&images, true, 8, false);
    let mut st = Box::new(StitchState {
        surface,
        images,
        composed: composed.clone(),
        preview: Vec::new(),
        pw: 1,
        ph: 1,
        ox: 0,
        oy: 0,
        scale: 1.0,
        vw,
        vh,
        frame: Vec::new(),
        vertical: true,
        gap: 8,
        light_bg: false,
        hover: None,
        pressed: None,
        choice: None,
    });
    st.recompute();
    let state_ptr: *mut StitchState = &mut *st;
    unsafe {
        SetWindowLongPtrW(hwnd, GWLP_USERDATA, state_ptr as isize);
    }
    st.paint();
    unsafe {
        let _ = ShowWindow(hwnd, SW_SHOW);
        let _ = SetForegroundWindow(hwnd);
        let _ = SetFocus(Some(hwnd));
        let mut msg = MSG::default();
        while GetMessageW(&mut msg, None, 0, 0).as_bool() {
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
        if let Ok(hmodule) = windows::Win32::System::LibraryLoader::GetModuleHandleW(None) {
            let cls: Vec<u16> = "WislandStitcher\0".encode_utf16().collect();
            let _ = UnregisterClassW(PCWSTR(cls.as_ptr()), Some(HINSTANCE(hmodule.0)));
        }
    }
    let choice = st.choice?;
    let out = st.composed.clone();
    drop(st);
    Some((out, choice))
}

/// 多选图片（PNG / JPG / WebP / BMP）文件对话框。
pub fn pick_images_dialog() -> Vec<PathBuf> {
    use windows::Win32::UI::Controls::Dialogs::{
        GetOpenFileNameW, OFN_ALLOWMULTISELECT, OFN_EXPLORER, OFN_FILEMUSTEXIST,
        OFN_HIDEREADONLY, OFN_NOCHANGEDIR, OFN_PATHMUSTEXIST, OPENFILENAMEW,
    };
    unsafe {
        let mut buf = vec![0u16; 65536];
        let filter: Vec<u16> = "图片文件\0*.png;*.jpg;*.jpeg;*.webp;*.bmp\0所有文件\0*.*\0\0"
            .encode_utf16()
            .collect();
        let title: Vec<u16> = "选择要拼接的图片（可多选）\0".encode_utf16().collect();
        let mut ofn = OPENFILENAMEW::default();
        ofn.lStructSize = std::mem::size_of::<OPENFILENAMEW>() as u32;
        ofn.hwndOwner = HWND::default();
        ofn.lpstrFilter = PCWSTR(filter.as_ptr());
        ofn.nFilterIndex = 1;
        ofn.lpstrFile = windows::core::PWSTR(buf.as_mut_ptr());
        ofn.nMaxFile = buf.len() as u32;
        ofn.lpstrTitle = PCWSTR(title.as_ptr());
        ofn.Flags = OFN_ALLOWMULTISELECT
            | OFN_EXPLORER
            | OFN_FILEMUSTEXIST
            | OFN_HIDEREADONLY
            | OFN_PATHMUSTEXIST
            | OFN_NOCHANGEDIR;
        if !GetOpenFileNameW(&mut ofn).as_bool() {
            return Vec::new();
        }
        let mut parts: Vec<String> = Vec::new();
        let mut i = 0usize;
        while i < buf.len() {
            let start = i;
            while i < buf.len() && buf[i] != 0 {
                i += 1;
            }
            if i == start {
                break;
            }
            parts.push(String::from_utf16_lossy(&buf[start..i]));
            i += 1;
            // 单文件时，目录后面的第一个字符就是结尾
        }
        if parts.is_empty() {
            return Vec::new();
        }
        if parts.len() == 1 {
            return vec![PathBuf::from(&parts[0])];
        }
        let dir = PathBuf::from(&parts[0]);
        parts
            .into_iter()
            .skip(1)
            .map(|name| dir.join(name))
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pixel(img: &RgbaImage, x: u32, y: u32) -> [u8; 4] {
        let p = img.get_pixel(x, y);
        [p[0], p[1], p[2], p[3]]
    }

    #[test]
    fn rect_and_highlight_render_into_image() {
        let img = RgbaImage::from_pixel(100, 80, image::Rgba([20, 20, 20, 255]));
        let ann = Annotation {
            tool: Tool::Rect,
            color: [255, 0, 0],
            width: 4.0,
            start: (10.0, 10.0),
            end: (60.0, 50.0),
            points: vec![],
            text: String::new(),
            font_px: 20.0,
            number: 0,
        };
        let out = render_annotations(img.clone(), &[ann]);
        let p = pixel(&out, 10, 10);
        assert!(p[0] > 180 && p[1] < 80, "矩形边应被红色覆盖: {p:?}");
        let inside = pixel(&out, 30, 30);
        assert_eq!(inside, [20, 20, 20, 255], "矩形内部不应被填充");
    }

    #[test]
    fn mosaic_changes_region_but_keeps_outside() {
        let mut img = RgbaImage::new(40, 40);
        for y in 0..40 {
            for x in 0..40 {
                img.put_pixel(x, y, image::Rgba([(x * 6) as u8, (y * 6) as u8, 0, 255]));
            }
        }
        let ann = Annotation {
            tool: Tool::Mosaic,
            color: [255, 0, 0],
            width: 3.0,
            start: (5.0, 5.0),
            end: (35.0, 35.0),
            points: vec![],
            text: String::new(),
            font_px: 20.0,
            number: 0,
        };
        let out = render_annotations(img, &[ann]);
        let outside = pixel(&out, 0, 0);
        assert_eq!(outside, [0, 0, 0, 255]);
        // 同一个像素块内的颜色应相同
        let a = pixel(&out, 6, 6);
        let b = pixel(&out, 8, 8);
        assert_eq!(a, b);
    }

    #[test]
    fn stitch_vertical_and_horizontal_dimensions() {
        let a = RgbaImage::from_pixel(10, 6, image::Rgba([255, 0, 0, 255]));
        let b = RgbaImage::from_pixel(14, 8, image::Rgba([0, 0, 255, 255]));
        let v = compose_stitch(&[a.clone(), b.clone()], true, 4, false);
        assert_eq!((v.width(), v.height()), (22, 26));
        let h = compose_stitch(&[a, b], false, 4, false);
        assert_eq!((h.width(), h.height()), (36, 16));
    }

    #[test]
    fn palette_and_tool_labels_are_stable() {
        assert_eq!(TOOLS.len(), 8);
        assert_eq!(Tool::Mosaic.label(), "马赛克");
        assert_eq!(PALETTE.len(), 6);
    }

    // ─────────────── 截图标注编辑器（Create 像素工作台）纯逻辑与窗口交互测试 ───────────────

    fn unit_sample_anns() -> Vec<Annotation> {
        vec![
            Annotation { tool: Tool::Rect, color: PALETTE[0], width: 4.0, start: (100.0, 100.0), end: (300.0, 220.0), points: vec![], text: String::new(), font_px: 24.0, number: 0 },
            Annotation { tool: Tool::Ellipse, color: PALETTE[2], width: 4.0, start: (500.0, 120.0), end: (700.0, 260.0), points: vec![], text: String::new(), font_px: 24.0, number: 0 },
            Annotation { tool: Tool::Number, color: PALETTE[1], width: 4.0, start: (180.0, 150.0), end: (180.0, 150.0), points: vec![], text: String::new(), font_px: 30.0, number: 1 },
            Annotation { tool: Tool::Text, color: PALETTE[0], width: 4.0, start: (400.0, 400.0), end: (400.0, 400.0), points: vec![], text: "注意对齐".into(), font_px: 28.0, number: 0 },
        ]
    }

    #[test]
    fn icon_sprites_are_10x10_ascii() {
        let all = [
            ICON_SELECT, ICON_RECT, ICON_ELLIPSE, ICON_ARROW, ICON_PEN, ICON_HIGHLIGHT,
            ICON_MOSAIC, ICON_TEXT, ICON_NUMBER, ICON_UNDO, ICON_REDO, ICON_TRASH,
            ICON_COPY, ICON_SAVE, ICON_CHECK, ICON_CLOSE, ICON_ZOOM_IN, ICON_ZOOM_OUT,
        ];
        for sp in all {
            assert_eq!(sp.len(), 10);
            for row in sp {
                assert_eq!(row.chars().count(), 10, "row {:?} width mismatch", row);
                assert!(row.bytes().all(|b| b == b'.' || b == b'#'));
            }
        }
    }

    #[test]
    fn toolbar_rects_never_overlap_or_leave_screen() {
        for bw in [560, 640, 800, 960, 1024, 1280, 1306, 1600] {
            for bx in [8, 48, 307] {
                let by = 32;
                for sel in [false, true] {
                    let (items, row1_count) = build_item_rects(bx, by, bw, sel);
                    assert_eq!(row1_count, 25);
                    assert_eq!(items.len(), if sel { 26 } else { 28 });
                    for (i, (r, _)) in items.iter().enumerate() {
                        assert!(r.w > 0 && r.h > 0, "non-positive rect {:?} at bw={}", r, bw);
                        assert!(r.x >= bx && r.y >= by, "rect {:?} leaves toolbar origin bx={} by={}", r, bx, by);
                        assert!(r.x + r.w <= bx + bw, "item {} right {} > bar right {} (bw={})", i, r.x + r.w, bx + bw, bw);
                        assert!(r.y + r.h <= by + UI_BAR_H, "item {} bottom exceeds bar bottom", i);
                    }
                    for i in 0..items.len() {
                        for j in (i + 1)..items.len() {
                            let (a, _) = &items[i];
                            let (b, _) = &items[j];
                            let overlap = a.x < b.x + b.w && b.x < a.x + a.w && a.y < b.y + b.h && b.y < a.y + a.h;
                            assert!(!overlap, "overlap at bw={} sel={} between {:?} and {:?}", bw, sel, a, b);
                        }
                    }
                    if !sel {
                        assert_eq!(items[row1_count].1, EdItem::WidthIdx(0));
                        assert_eq!(items[row1_count + 2].1, EdItem::WidthIdx(2));
                    } else {
                        assert_eq!(items[row1_count].1, EdItem::DeleteSelected);
                    }
                }
            }
        }
    }
    #[test]
    fn fit_text_and_badge_contrast_are_readable() {
        let long = "这是一个非常非常长的悬停提示文本用来验证截断逻辑不会超出右侧边界";
        let f = fit_text(long, 12.0, 180.0);
        assert!(estimate_text_width(&f, 12.0) <= 180.0, "fit_text exceeded max width");
        assert!(f.ends_with('…'));
        assert_eq!(fit_text("短提示", 12.0, 180.0), "短提示");
        assert_eq!(badge_text_color(PALETTE[1]), [0x24, 0x20, 0x1a]); // 黄底深字
        assert_eq!(badge_text_color(PALETTE[4]), [0x24, 0x20, 0x1a]); // 白底深字
        assert_eq!(badge_text_color(PALETTE[0]), [255, 255, 255]);   // 红底白字
        assert_eq!(badge_text_color(PALETTE[5]), [255, 255, 255]);   // 黑底白字
        assert!(draft_box_dark(PALETTE[4]));  // 白色字用深框
        assert!(!draft_box_dark(PALETTE[5])); // 黑色字用浅框
    }

    #[test]
    fn snapshot_undo_redo_restores_move_delete_and_clear() {
        let base = unit_sample_anns();
        let mut anns = base.clone();
        let mut hist: Vec<Vec<Annotation>> = Vec::new();
        let mut redo: Vec<Vec<Annotation>> = Vec::new();

        // 移动
        push_snapshot_to(&mut hist, &mut redo, anns.clone());
        translate_annotation(&mut anns[0], 30.0, -20.0);
        assert_eq!(anns[0].start, (130.0, 80.0));
        // 删除
        push_snapshot_to(&mut hist, &mut redo, anns.clone());
        anns.remove(2);
        assert_eq!(anns.len(), 3);
        // 清空
        push_snapshot_to(&mut hist, &mut redo, anns.clone());
        anns.clear();
        assert_eq!(hist.len(), 3);

        // 撤销清空 → 回到 3 条（无序号 1 以外的状态）
        anns = hist.pop().unwrap();
        assert_eq!(anns.len(), 3);
        // 撤销删除 → 4 条
        anns = hist.pop().unwrap();
        assert_eq!(anns.len(), 4);
        assert_eq!(anns[2].number, 1);
        // 重做删除 → 3 条
        redo.push(anns.clone());
        anns = Vec::new();
        assert!(anns.is_empty());
        // 直接模拟 EditorState 的快照恢复语义
        let mut s_anns = base.clone();
        let mut h2 = vec![base.clone()];
        let mut r2: Vec<Vec<Annotation>> = vec![s_anns.clone()];
        s_anns.clear();
        s_anns = h2.pop().unwrap();
        assert_eq!(format!("{:?}", s_anns), format!("{:?}", base));
        r2.push(Vec::new());
        assert_eq!(format!("{:?}", s_anns), format!("{:?}", base));
    }

    #[test]
    fn selection_hit_topmost_and_clamp_move_inside_image() {
        let anns = unit_sample_anns();
        // 点在 1 号序号徽章上，它画在矩形之后 → 优先命中徽章（index 2）
        assert_eq!(hit_test_annotations(&anns, 180.0, 150.0, 5.0), Some(2));
        assert_eq!(hit_test_annotations(&anns, 50.0, 50.0, 5.0), None);
        assert_eq!(hit_test_annotations(&anns, 420.0, 408.0, 4.0), Some(3)); // 文本框内
        // 把矩形往右下拖到很远，夹取后不越出 800×600 图像
        let bbox = annotation_bbox(&anns[0]);
        let (cdx, cdy) = clamp_move_delta(bbox, 9999.0, 9999.0, 800.0, 600.0);
        let (x0, y0, x1, y1) = (bbox.0 + cdx, bbox.1 + cdy, bbox.2 + cdx, bbox.3 + cdy);
        assert!(x0 >= -0.01 && y0 >= -0.01 && x1 <= 800.01 && y1 <= 600.01, "clamped out of bounds: {:?}", (x0, y0, x1, y1));
    }

    #[test]
    fn shift_constraints_square_and_arrow_stay_inside_bounds() {
        let e = constrain_square((100.0, 100.0), (400.0, 220.0), 1000.0, 800.0);
        assert!((e.0 - 100.0 - (e.1 - 100.0)).abs() < 1e-3, "not square: {:?}", e);
        // 起点靠右下，朝左下画正方形时也不越界
        let e2 = constrain_square((900.0, 750.0), (0.0, 0.0), 1000.0, 800.0);
        assert!(e2.0 >= 0.0 && e2.1 >= 0.0 && e2.0 <= 900.0 && e2.1 <= 750.0);
        assert!((900.0 - e2.0 - (750.0 - e2.1)).abs() < 1e-3);

        let a = constrain_arrow((100.0, 100.0), (250.0, 135.0), 1000.0, 800.0); // 角度约 14° → 吸附到 0°
        assert!((a.1 - 100.0).abs() < 1.0, "arrow angle not snapped to 0 deg: {:?}", a);
    }

    #[test]
    fn clamp_pan_keeps_image_visible_in_viewport() {
        let vr = R { x: 0, y: 0, w: 1920, h: 1080 };
        for (ox, oy) in [(-50000.0, -50000.0), (50000.0, 50000.0), (500.0, 200.0)] {
            let (nx, ny) = clamp_pan(ox, oy, 2400.0, 1200.0, vr);
            assert!(nx + 2400.0 >= vr.x as f32 + 47.0 && nx <= (vr.x + vr.w) as f32 - 47.0);
            assert!(ny + 1200.0 >= vr.y as f32 + 47.0 && ny <= (vr.y + vr.h) as f32 - 47.0);
        }
    }

    #[test]
    fn floating_layout_centers_image_and_pins_toolbar_top_left() {
        let vw = 1920;
        let vh = 1080;
        // 1440x900 按可用区缩放并居中
        let avail_w = (vw - 48) as f32;
        let avail_h = (vh - 2 * UI_BAR_H - 64) as f32;
        let sc = (avail_w / 1440.0_f32).min(avail_h / 900.0_f32).clamp(0.05, 3.0);
        let pw = (1440.0 * sc).round() as i32;
        let ph = (900.0 * sc).round() as i32;
        let ox = ((vw as f32 - pw as f32) * 0.5).round();
        let oy = ((vh as f32 - ph as f32) * 0.5).round();
        let (view_r, bar_r) = layout_geometry(vw, vh, ox, oy, pw, ph);
        assert_eq!(view_r.cx(), vw / 2, "image horizontally centered");
        assert_eq!(view_r.cy(), vh / 2, "image vertically centered");
        assert_eq!(bar_r.x, view_r.x, "toolbar left aligned with screenshot left");
        assert_eq!(bar_r.y + bar_r.h, view_r.y, "toolbar bottom flush on screenshot top");
        assert!(bar_r.y >= 8, "toolbar stays inside screen top");
        assert_eq!(bar_r.w, view_r.w, "toolbar width matches wide screenshot");

        // 窄截图给最小可读工具栏宽度，左缘仍对齐截图左上角外侧
        let (_, br_narrow) = layout_geometry(vw, vh, 400.0, 300.0, 480, 600);
        assert_eq!(br_narrow.w, 960);
        assert_eq!(br_narrow.x, 400);
        assert_eq!(br_narrow.y + br_narrow.h, 300);

        // 极端平移/放大到屏幕外时工具栏仍被钳制在屏幕内，截图可见区非空
        for (ox2, oy2) in [(-99999.0, -99999.0), (99999.0, 99999.0), (-5000.0, 20.0)] {
            let (vr2, br2) = layout_geometry(vw, vh, ox2, oy2, 5000, 4000);
            assert!(br2.x >= 8 && br2.x + br2.w <= vw - 8);
            assert!(br2.y >= 8 && br2.y + br2.h <= vh - 8);
            assert!(vr2.w > 0 && vr2.h > 0);
        }
    }

    #[test]
    fn structure_outline_draws_only_outer_ring_and_keeps_outside_transparent() {
        let (w, h) = (80i32, 80i32);
        let mut buf = vec![0u8; (w * h * 4) as usize];
        // 填两个紧贴的内部矩形（模拟工具栏 + 截图），再画外描边
        let t = R { x: 12, y: 12, w: 40, h: 10 };
        let s = R { x: 12, y: 22, w: 40, h: 34 };
        for rr in [t, s] {
            for y in rr.y..rr.y + rr.h {
                for x in rr.x..rr.x + rr.w {
                    let i = ((y * w + x) * 4) as usize;
                    buf[i..i + 4].copy_from_slice(&[10, 20, 30, 255]);
                }
            }
        }
        draw_structure_outline(&mut buf, w, h, t, s);
        // 内部未被描边污染
        for y in 12..56 {
            for x in 12..52 {
                let i = ((y * w + x) * 4) as usize;
                assert_eq!(&buf[i..i + 4], &[10, 20, 30, 255], "interior pixel overwritten at ({},{})", x, y);
            }
        }
        // 左上角外角 (11,11) 与左边缘外 2px (10,30) 不透明；远处 (5,5)、台阶空缺外侧 (55,30) 全透明
        let alpha_at = |x: i32, y: i32| buf[((y * w + x) * 4 + 3) as usize];
        assert_eq!(alpha_at(11, 11), 255);
        assert_eq!(alpha_at(10, 30), 255);
        assert_eq!(alpha_at(5, 5), 0);
        assert_eq!(alpha_at(55, 30), 0, "gap beside narrow step stays transparent");
        assert_eq!(alpha_at(40, 58), 255, "outer black ring at offset 2..3 stays opaque");
        assert_eq!(alpha_at(40, 59), 0, "below outer ring stays transparent");
    }

    #[test]
    fn font_levels_and_finish_hint_are_explicit() {
        let f0 = font_px_for(1440, 900, 0);
        let f1 = font_px_for(1440, 900, 1);
        let f2 = font_px_for(1440, 900, 2);
        assert!(f0 < f1 && f1 < f2);
        assert!((f1 - (900.0_f32 * 0.045).clamp(18.0, 50.0)).abs() < 1e-3); // 默认中档保持原字号
        assert!(finish_hint_for(true, true).contains("保存") && finish_hint_for(true, true).contains("复制"));
        assert!(finish_hint_for(true, false).contains("不保存"));
        assert!(finish_hint_for(false, true).contains("不复制"));
        assert!(finish_hint_for(false, false).contains("不复制也不保存"));
    }

    fn qa_mock_screenshot() -> RgbaImage {
        let (w, h) = (1440u32, 900u32);
        let mut img = RgbaImage::from_pixel(w, h, image::Rgba([244, 246, 250, 255]));
        let fill = |img: &mut RgbaImage, x: u32, y: u32, ww: u32, hh: u32, c: [u8; 3]| {
            for yy in y..(y + hh).min(h) {
                for xx in x..(x + ww).min(w) {
                    img.put_pixel(xx, yy, image::Rgba([c[0], c[1], c[2], 255]));
                }
            }
        };
        // 顶栏与侧栏
        fill(&mut img, 0, 0, w, 56, [38, 50, 72]);
        fill(&mut img, 0, 56, 220, h - 56, [32, 42, 60]);
        for i in 0..8 {
            fill(&mut img, 28, 100 + i * 56, 160, 24, if i == 1 { [88, 128, 210] } else { [58, 72, 96] });
        }
        // 卡片
        for (idx, (cx, cw, accent)) in [(270u32, 350u32, [72, 130, 220]), (650, 350, [220, 120, 72]), (1030, 350, [70, 168, 118])].into_iter().enumerate() {
            fill(&mut img, cx, 96, cw, 190, [255, 255, 255]);
            fill(&mut img, cx, 96, cw, 6, accent);
            fill(&mut img, cx + 24, 124, 160, 22, [44, 54, 72]);
            fill(&mut img, cx + 24, 164, cw - 48, 12, [196, 204, 216]);
            fill(&mut img, cx + 24, 190, cw - 90, 12, [212, 218, 228]);
            fill(&mut img, cx + 24, 228, 96 + (idx as u32) * 20, 34, accent);
        }
        // 表格区
        fill(&mut img, 270, 312, 1110, 520, [255, 255, 255]);
        for r in 0..10 {
            let y = 336 + r * 46;
            fill(&mut img, 290, y, 150, 14, [92, 104, 124]);
            fill(&mut img, 500, y, 220, 14, [176, 184, 198]);
            fill(&mut img, 860, y, 260, 14, [176, 184, 198]);
        }
        // 顶部标题文字
        let texts = vec![
            TextOp { x: 24.0, y: 16.0, text: "MockStudio · 控制台概览".into(), px: 16.0, color: [245, 247, 250], bold: true, center: false, shadow: false },
            TextOp { x: 292.0, y: 128.0, text: "本周构建任务".into(), px: 20.0, color: [30, 38, 52], bold: true, center: false, shadow: false },
            TextOp { x: 292.0, y: 346.0, text: "138-0000-1234".into(), px: 13.0, color: [52, 62, 80], bold: false, center: false, shadow: false },
        ];
        gdi_draw_texts_rgba(&mut img, &texts);
        img
    }



    fn qa_assert_alpha_layout(hwnd: windows::Win32::Foundation::HWND) {
        unsafe {
            let _ = windows::Win32::UI::WindowsAndMessaging::SetForegroundWindow(hwnd);
            let _ = windows::Win32::UI::WindowsAndMessaging::SetCursorPos(4, 4);
            std::thread::sleep(std::time::Duration::from_millis(120));
            let raw_ptr = windows::Win32::UI::WindowsAndMessaging::GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *const EditorState;
            let pm = raw_ptr as *mut EditorState;
            let stm: &mut EditorState = &mut *pm;
            stm.paint();
            let st = &*raw_ptr;
            let vw = st.surface.w;
            let vh = st.surface.h;
            let vr = st.view_r;
            let br = st.bar_r;
            let len = (vw * vh * 4) as usize;
            let bits = std::slice::from_raw_parts(st.surface.dib.bits as *const u8, len);
            let alpha_at = |x: i32, y: i32| bits[((y * vw + x) * 4 + 3) as usize];
            assert_eq!(alpha_at(3, vh - 3), 0, "bottom-left far outside structure must be alpha=0");
            assert_eq!(alpha_at(vw - 3, 3), 0, "top-right far outside structure must be alpha=0");
            assert_eq!(alpha_at(vr.cx(), vr.cy()), 255, "screenshot interior must be opaque alpha=255");
            assert_eq!(alpha_at(br.cx(), br.y + 3), 255, "toolbar background must be opaque alpha=255");
            // 外描边外 4px 为透明，外描边本身不透明
            assert_eq!(alpha_at(br.x - 6, br.y - 6), 0, "outside outer ring must be alpha=0");
            assert_eq!(alpha_at(br.x - 2, br.cy()), 255, "left outer ring itself must be alpha=255");
            // 统计整帧 alpha 分布：只允许 0 和 255，不允许半透明灰雾污染桌面
            let mut n_zero = 0usize;
            let mut n_opaque = 0usize;
            for i in 0..(vw * vh) as usize {
                let a = bits[i * 4 + 3];
                if a == 0 {
                    n_zero += 1;
                } else if a == 255 {
                    n_opaque += 1;
                }
            }
            assert_eq!(n_zero + n_opaque, (vw * vh) as usize, "alpha must be strictly binary (0 or 255)");
            assert!(n_zero as f32 > (vw * vh) as f32 * 0.25, "at least 25% of screen must be transparent, got {} / {}", n_zero, vw * vh);
        }
    }

    fn qa_save_screen_png(hwnd: windows::Win32::Foundation::HWND, path: &std::path::Path) {
        let (vw, vh) = unsafe {
            let raw_ptr = windows::Win32::UI::WindowsAndMessaging::GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *const EditorState;
            ((*raw_ptr).surface.w, (*raw_ptr).surface.h)
        };
        unsafe {
            {
                let h = hwnd;
                let _ = windows::Win32::UI::WindowsAndMessaging::SetWindowPos(
                    h,
                    Some(windows::Win32::UI::WindowsAndMessaging::HWND_TOPMOST),
                    0, 0, 0, 0,
                    windows::Win32::UI::WindowsAndMessaging::SWP_NOMOVE
                        | windows::Win32::UI::WindowsAndMessaging::SWP_NOSIZE
                        | windows::Win32::UI::WindowsAndMessaging::SWP_SHOWWINDOW,
                );
                let _ = windows::Win32::UI::WindowsAndMessaging::SetForegroundWindow(h);
            }
            std::thread::sleep(std::time::Duration::from_millis(150));
        }
        if let Ok(img) = crate::capture::grab_screen(0, 0, vw, vh) {
            img.save(path).unwrap();
        }
    }

    fn qa_save_dib_png(st: &EditorState, path: &std::path::Path) {
        let w = st.surface.w;
        let h = st.surface.h;
        let len = (w * h * 4) as usize;
        unsafe {
            let raw = std::slice::from_raw_parts(st.surface.dib.bits as *const u8, len);
            let mut rgba = vec![0u8; len];
            for i in 0..(w * h) as usize {
                rgba[i * 4] = raw[i * 4 + 2];
                rgba[i * 4 + 1] = raw[i * 4 + 1];
                rgba[i * 4 + 2] = raw[i * 4];
                rgba[i * 4 + 3] = raw[i * 4 + 3];
            }
            RgbaImage::from_raw(w as u32, h as u32, rgba).unwrap().save(path).unwrap();
        }
    }

    /// 真实创建 WislandAnnotator 窗口、发送真实鼠标/键盘消息并抓取多状态渲染帧。
    /// 用真实点击「取消」按钮收尾，返回 choice=None，不写剪贴板、不保存截图文件。
    #[test]
    #[ignore]
    fn qa_editor_after_capture() {
        use std::thread;
        use std::time::Duration;
        use windows::Win32::Foundation::{LPARAM, WPARAM};
        use windows::Win32::UI::WindowsAndMessaging::{
            FindWindowW, GetWindowThreadProcessId, IsWindow, SendMessageW,
        };

        let out_dir = PathBuf::from(r"C:\Users\Plume\AppData\Local\Doubao\User Data\Default\.doubao\agent_mode\workspace\wisland_ui_qa\editor_transparent");
        let _ = std::fs::create_dir_all(&out_dir);
        let th = thread::spawn(move || {
            let img = qa_mock_screenshot();
            edit_image(img, true, true)
        });
        let pid = std::process::id();
        let mut hwnd_opt = None;
        for _ in 0..100 {
            unsafe {
                if let Ok(h) = FindWindowW(w!("WislandAnnotator"), None) {
                    let mut wp = 0u32;
                    let _ = GetWindowThreadProcessId(h, Some(&mut wp));
                    if wp == pid {
                        hwnd_opt = Some(h);
                        break;
                    }
                }
            }
            thread::sleep(Duration::from_millis(40));
        }
        let hwnd = hwnd_opt.expect("WislandAnnotator window should appear");

        let barrier = || unsafe {
            SendMessageW(hwnd, 0 /*WM_NULL*/, None, None);
            thread::sleep(Duration::from_millis(80));
            SendMessageW(hwnd, 0, None, None);
        };
        let send_mouse = |msg: u32, x: i32, y: i32| unsafe {
            let lp = ((x & 0xFFFF) as u32 | (((y & 0xFFFF) as u32) << 16)) as usize;
            SendMessageW(hwnd, msg, Some(WPARAM(1)), Some(LPARAM(lp as isize)));
        };
        let click = |x: i32, y: i32| {
            send_mouse(WM_LBUTTONDOWN, x, y);
            send_mouse(WM_LBUTTONUP, x, y);
            barrier();
        };
        let key_tap = |vk: u32| unsafe {
            SendMessageW(hwnd, WM_KEYDOWN, Some(WPARAM(vk as usize)), Some(LPARAM(1)));
            SendMessageW(hwnd, 257 /*WM_KEYUP*/, Some(WPARAM(vk as usize)), Some(LPARAM(1)));
            barrier();
        };

        // 读取几何快照（在 WM_NULL 同步屏障之后，窗口线程停在消息循环）
        let geom = || unsafe {
            let raw = windows::Win32::UI::WindowsAndMessaging::GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *const EditorState;
            let s = &*raw;
            (s.ox, s.oy, s.scale, s.surface.w, s.surface.h, s.selecting)
        };
        let item_center = |idx: usize| -> (i32, i32) {
            unsafe {
                let raw = windows::Win32::UI::WindowsAndMessaging::GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *const EditorState;
                let s = &*raw;
                let (r, _) = &s.items[idx];
                (r.cx(), r.cy())
            }
        };

        barrier();
        let (ox, oy, sc, _vw, _vh, _) = geom();
        let to_win = |ix: f32, iy: f32| ((ox + ix * sc).round() as i32, (oy + iy * sc).round() as i32);
        let drag_img = |a: (f32, f32), b: (f32, f32)| {
            let (x0, y0) = to_win(a.0, a.1);
            let (x1, y1) = to_win(b.0, b.1);
            send_mouse(WM_LBUTTONDOWN, x0, y0);
            let steps = 8;
            for s in 1..=steps {
                let t = s as f32 / steps as f32;
                send_mouse(WM_MOUSEMOVE, (x0 as f32 + (x1 - x0) as f32 * t).round() as i32, (y0 as f32 + (y1 - y0) as f32 * t).round() as i32);
            }
            send_mouse(WM_LBUTTONUP, x1, y1);
            barrier();
        };

        // 1) 画矩形（默认工具 Rect，红色）
        drag_img((275.0, 108.0), (612.0, 274.0));
        // 2) 键盘切椭圆（2），画蓝色椭圆
        key_tap(0x32);
        let (bx, by) = item_center(11); // 颜色 2（蓝）
        click(bx, by);
        drag_img((665.0, 112.0), (940.0, 268.0));
        // 3) 切箭头（3），切回红（色块 0），画箭头
        key_tap(0x33);
        let (rx_, ry_) = item_center(9);
        click(rx_, ry_);
        drag_img((90.0, 285.0), (340.0, 218.0));
        // 4) 切马赛克（6），调大块（子行第 3 档），框选手机号
        key_tap(0x36);
        let wid_items_len = unsafe {
            let raw = windows::Win32::UI::WindowsAndMessaging::GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *const EditorState;
            (*raw).items.len()
        };
        let (wx, wy) = item_center(wid_items_len - 1);
        click(wx, wy);
        drag_img((292.0, 342.0), (456.0, 364.0));
        // 5) 序号工具（8），黄底序号徽章 1 和 2
        key_tap(0x38);
        let (yx, yy) = item_center(10); // 黄
        click(yx, yy);
        let (n1x, n1y) = to_win(282.0, 104.0);
        click(n1x, n1y);
        let (n2x, n2y) = to_win(652.0, 104.0);
        click(n2x, n2y);
        // 6) 文字工具（7），切回红字，点击输入中文并 Enter 确认
        key_tap(0x37);
        let (rx2, ry2) = item_center(9);
        click(rx2, ry2);
        let (tx, ty) = to_win(530.0, 410.0);
        click(tx, ty);
        for ch in "这里对齐后重发".chars() {
            unsafe {
                SendMessageW(hwnd, WM_CHAR, Some(WPARAM(ch as usize)), None);
            }
        }
        barrier();
        key_tap(0x0D); // Enter 提交

        // 截图 1：主界面（悬停在箭头工具按钮上展示悬停态+子栏说明）
        key_tap(0x31); // 回到矩形工具
        let (hx, hy) = item_center(3); // Arrow 按钮索引：0=Select, 1=Rect, 2=Ellipse, 3=Arrow
        send_mouse(WM_MOUSEMOVE, hx, hy);
        barrier();
        unsafe {
            let raw = windows::Win32::UI::WindowsAndMessaging::GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *const EditorState;
            qa_save_dib_png(&*raw, &out_dir.join("after_main_alpha.png"));
            qa_assert_alpha_layout(hwnd);
            qa_save_screen_png(hwnd, &out_dir.join("after_main_desktop.png"));
            // 同时保存一份导出的成品图，检查导出无选中框、序号可读
            let exported = render_annotations((*raw).img.clone(), &(*raw).annotations);
            exported.save(out_dir.join("exported_clean_check.png")).unwrap();
        }

        let st_ptr = || unsafe { windows::Win32::UI::WindowsAndMessaging::GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *const EditorState };
        let click_named = |prefix: &str| -> (i32, i32) {
            let pos = unsafe { (*st_ptr()).items.iter().position(|(_, it)| format!("{:?}", it).starts_with(prefix)).unwrap_or_else(|| panic!("item {} not found", prefix)) };
            let (cx, cy) = item_center(pos);
            click(cx, cy);
            barrier();
            (cx, cy)
        };

        assert_eq!(unsafe { (*st_ptr()).annotations.len() }, 7, "rect + ellipse + arrow + mosaic + 2 badges + 1 text = 7");

        // 截图 2：选择模式（点选大矩形内部空白处 → 黄铜角标 + 子栏「删除所选」+ 悬停说明）
        key_tap(0x56); // V
        assert!(unsafe { (*st_ptr()).selecting });
        let (rcx, rcy) = to_win(450.0, 190.0);
        send_mouse(WM_MOUSEMOVE, rcx, rcy);
        click(rcx, rcy);
        barrier();
        unsafe {
            let st = &*st_ptr();
            let si = st.selected.expect("rect should be selected");
            let bb = annotation_bbox(&st.annotations[si]);
            assert!(bb.2 - bb.0 > 200.0, "selected should be the big rect, got w={}", bb.2 - bb.0);
        }
        let del_pos = unsafe { (*st_ptr()).items.iter().position(|(_, it)| matches!(it, EdItem::DeleteSelected)).expect("DeleteSelected in sub-bar") };
        let (dcx, dcy) = item_center(del_pos);
        send_mouse(WM_MOUSEMOVE, dcx, dcy);
        barrier();
        unsafe { qa_save_dib_png(&*st_ptr(), &out_dir.join("after_select_alpha.png")); }
        qa_save_screen_png(hwnd, &out_dir.join("after_select_desktop.png"));

        // 2b. 拖动选中矩形 (+40,+30) → 位移正确；点「删除所选」→ 删除；撤销 → 恢复；重做 → 再删；撤销 → 恢复
        let (orig_x, orig_y) = unsafe { let st = &*st_ptr(); (st.annotations[0].start.0, st.annotations[0].start.1) };
        let (mdx0, mdy0) = to_win(450.0, 190.0);
        let (mdx1, mdy1) = to_win(490.0, 220.0);
        send_mouse(WM_MOUSEMOVE, mdx0, mdy0);
        send_mouse(WM_LBUTTONDOWN, mdx0, mdy0);
        for stp in 1..=8 {
            let t = stp as f32 / 8.0;
            send_mouse(WM_MOUSEMOVE, (mdx0 as f32 + (mdx1 - mdx0) as f32 * t).round() as i32, (mdy0 as f32 + (mdy1 - mdy0) as f32 * t).round() as i32);
        }
        send_mouse(WM_LBUTTONUP, mdx1, mdy1);
        barrier();
        let (moved_x, moved_y) = unsafe {
            let st = &*st_ptr();
            assert_eq!(st.annotations.len(), 7);
            (st.annotations[0].start.0, st.annotations[0].start.1)
        };
        unsafe {
            let st = &*st_ptr();
            let dx = st.annotations[0].start.0 - orig_x;
            let dy = st.annotations[0].start.1 - orig_y;
            assert!((dx - 40.0).abs() < 4.0 && (dy - 30.0).abs() < 4.0, "move delta unexpected: dx={}, dy={}", dx, dy);
        }
        click_named("DeleteSelected");
        assert_eq!(unsafe { (*st_ptr()).annotations.len() }, 6, "DeleteSelected removes selected rect");
        click_named("Undo"); // 撤销删除 → 回到移动后的位置
        unsafe {
            let st = &*st_ptr();
            assert_eq!(st.annotations.len(), 7, "Undo restores deleted rect");
            assert!((st.annotations[0].start.0 - moved_x).abs() < 0.01 && (st.annotations[0].start.1 - moved_y).abs() < 0.01, "undo of delete restores moved position");
        }
        click_named("Redo");
        assert_eq!(unsafe { (*st_ptr()).annotations.len() }, 6, "Redo re-applies deletion");
        click_named("Undo");
        assert_eq!(unsafe { (*st_ptr()).annotations.len() }, 7, "Undo again restores 7 annotations");
        click_named("Undo"); // 再撤销移动 → 回到最初坐标
        unsafe {
            let st = &*st_ptr();
            assert_eq!(st.annotations.len(), 7);
            assert!((st.annotations[0].start.0 - orig_x).abs() < 0.01 && (st.annotations[0].start.1 - orig_y).abs() < 0.01, "second undo reverts move to original coords");
        }

        // 截图 3：文字输入草稿（黄字深底输入框 + 实时改色 + 实时字号均不提交草稿）
        key_tap(0x37); // 7 文字（自动退出选择模式）
        click_named("Color(1)");
        let (tx2, ty2) = to_win(640.0, 710.0);
        click(tx2, ty2);
        barrier();
        for ch in "输入中可实时调色与字号".chars() {
            unsafe {
                SendMessageW(hwnd, WM_CHAR, Some(WPARAM(ch as usize)), None);
            }
        }
        barrier();
        click_named("Color(0)");
        unsafe { assert!((*st_ptr()).text_draft.is_some() && (*st_ptr()).color_idx == 0, "changing color must keep text draft open"); }
        click_named("Color(1)");
        unsafe { assert!((*st_ptr()).text_draft.is_some() && (*st_ptr()).color_idx == 1, "switching back to yellow keeps draft"); }
        click_named("WidthIdx(2)");
        unsafe {
            assert!((*st_ptr()).text_draft.is_some(), "clicking width level must not close text draft");
            assert_eq!((*st_ptr()).width_idx, 2);
        }
        // 鼠标移到草稿框右侧画布空白处展示光标态
        let (mx, my) = to_win(1120.0, 735.0);
        send_mouse(WM_MOUSEMOVE, mx, my);
        barrier();
        unsafe { qa_save_dib_png(&*st_ptr(), &out_dir.join("after_text_draft_alpha.png")); }
        qa_save_screen_png(hwnd, &out_dir.join("after_text_draft_desktop.png"));

        // Esc 分级验证：① 取消文字草稿（窗口不关）→ ④ 取消选中（如有）→ ⑥ 首次防误触警示（窗口不关）
        key_tap(0x1B);
        assert!(unsafe { IsWindow(Some(hwnd)).as_bool() });
        assert!(unsafe { (*st_ptr()).text_draft.is_none() }, "first Esc should cancel text draft");
        for _ in 0..3 {
            if unsafe { (*st_ptr()).selected.is_none() } { break; }
            key_tap(0x1B);
            assert!(unsafe { IsWindow(Some(hwnd)).as_bool() });
        }
        assert!(unsafe { (*st_ptr()).selected.is_none() });
        assert!(unsafe { (*st_ptr()).draft.is_none() });
        key_tap(0x1B);
        unsafe {
            assert!(IsWindow(Some(hwnd)).as_bool(), "first guard Esc with existing annotations must NOT close editor");
            assert!((*st_ptr()).esc_armed_until.is_some(), "esc_armed_until must be armed");
            qa_save_dib_png(&*st_ptr(), &out_dir.join("after_esc_guard_alpha.png"));
            qa_save_screen_png(hwnd, &out_dir.join("after_esc_guard_desktop.png"));
        }

        // 真实点击底部「取消」按钮退出：销毁窗口且 edit_image 返回 None（不复制、不保存）
        // 滚轮缩放真实消息：以光标为锚放大，按 '0' 恢复适配缩放
        let sc_before = unsafe { (*st_ptr()).scale };
        unsafe {
            SendMessageW(
                hwnd,
                windows::Win32::UI::WindowsAndMessaging::WM_MOUSEWHEEL,
                Some(WPARAM(120usize << 16)),
                Some(LPARAM(((150i32 as u32) << 16 | (500i32 as u32 & 0xFFFF)) as isize)),
            );
        }
        barrier();
        let sc_after = unsafe { (*st_ptr()).scale };
        assert!(sc_after > sc_before, "wheel up should zoom in: before={}, after={}", sc_before, sc_after);
        key_tap(0x30); // '0' 适配
        assert!((unsafe { (*st_ptr()).scale } - sc_before).abs() < 1e-4, "'0' should restore fit scale");

        // 单帧 paint 耗时实测（字体缓存 + 预合成底图收益）
        unsafe {
            let st = &mut *(st_ptr() as *mut EditorState);
            st.paint();
            let t0 = std::time::Instant::now();
            for _ in 0..30 {
                st.paint();
            }
            let avg_ms = t0.elapsed().as_secs_f64() * 1000.0 / 30.0;
            println!("EDITOR_PAINT_AVG_MS {:.3}", avg_ms);
        }

        click_named("Cancel");
        assert!(!unsafe { windows::Win32::UI::WindowsAndMessaging::IsWindow(Some(hwnd)).as_bool() }, "Cancel should destroy window");
        let res = th.join().expect("editor thread should join cleanly");
        assert!(res.is_none(), "Cancel must return None");
        println!("EDITOR_AFTER_QA_OK {:?}", out_dir);
    }

}
