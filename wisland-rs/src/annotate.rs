//! 截图标注与拼接截图（参考 Snow Shot 的标注 / 拼接工具，本地原生实现）。
//! - 标注：矩形、椭圆、箭头、画笔、高亮、马赛克、文字、序号，支持撤销 / 重做 / 清空 / 复制 / 保存；
//! - 拼接：多选图片后按竖排或横排拼接，可调间距与底色，实时预览并复制 / 保存。

use image::RgbaImage;
use std::ffi::c_void;
use std::path::PathBuf;
use std::ptr;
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
    ReleaseCapture, SetCapture, SetFocus, VK_BACK, VK_ESCAPE, VK_RETURN,
};
use windows::Win32::UI::WindowsAndMessaging::{
    CREATESTRUCTW, CS_HREDRAW, CS_VREDRAW, CreateWindowExW, DefWindowProcW, DestroyWindow,
    DispatchMessageW, GWLP_USERDATA, GetMessageW, GetSystemMetrics, HICON, IDC_ARROW, LoadCursorW,
    MSG, PostQuitMessage, RegisterClassW, SM_CXVIRTUALSCREEN, SM_CYVIRTUALSCREEN, SM_XVIRTUALSCREEN,
    SM_YVIRTUALSCREEN, SW_SHOW, SetCursorPos, SetForegroundWindow, SetWindowLongPtrW, ShowWindow,
    TranslateMessage, ULW_ALPHA, UnregisterClassW, UpdateLayeredWindow, WM_CHAR, WM_CLOSE,
    WM_DESTROY, WM_ERASEBKGND, WM_KEYDOWN, WM_LBUTTONDOWN, WM_LBUTTONUP, WM_MOUSEMOVE, WM_NCCREATE,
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
    let x0 = x.clamp(0, w);
    let y0 = y.clamp(0, h);
    let x1 = (x + ww).clamp(0, w);
    let y1 = (y + hh).clamp(0, h);
    if x1 <= x0 || y1 <= y0 {
        return;
    }
    let alpha = rgba[3] as f32 / 255.0;
    let rgb = [rgba[0], rgba[1], rgba[2]];
    let ww = w as usize;
    for yy in y0 as usize..y1 as usize {
        for xx in x0 as usize..x1 as usize {
            blend_px(buf, (yy * ww + xx) * 4, rgb, alpha);
        }
    }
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
    let half = width * 0.5;
    let pad = half + 1.0;
    let x0 = ((ax.min(bx) - pad).floor() as i32).clamp(0, w);
    let y0 = ((ay.min(by) - pad).floor() as i32).clamp(0, h);
    let x1 = ((ax.max(bx) + pad).ceil() as i32).clamp(0, w);
    let y1 = ((ay.max(by) + pad).ceil() as i32).clamp(0, h);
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
    if rx <= 0.5 || ry <= 0.5 {
        return;
    }
    let pad = width * 0.5 + 1.5;
    let x0 = ((cx - rx - pad).floor() as i32).clamp(0, w);
    let y0 = ((cy - ry - pad).floor() as i32).clamp(0, h);
    let x1 = ((cx + rx + pad).ceil() as i32).clamp(0, w);
    let y1 = ((cy + ry + pad).ceil() as i32).clamp(0, h);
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
fn draw_filled_circle(
    buf: &mut [u8],
    w: i32,
    h: i32,
    cx: f32,
    cy: f32,
    r: f32,
    rgba: [u8; 4],
) {
    if r <= 0.0 {
        return;
    }
    let x0 = ((cx - r - 1.0).floor() as i32).clamp(0, w);
    let y0 = ((cy - r - 1.0).floor() as i32).clamp(0, h);
    let x1 = ((cx + r + 1.0).ceil() as i32).clamp(0, w);
    let y1 = ((cy + r + 1.0).ceil() as i32).clamp(0, h);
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
fn pixelate_rect(
    buf: &mut [u8],
    w: i32,
    h: i32,
    x0: f32,
    y0: f32,
    x1: f32,
    y1: f32,
    block: f32,
) {
    let x0 = (x0.round() as i32).clamp(0, w);
    let y0 = (y0.round() as i32).clamp(0, h);
    let x1 = (x1.round() as i32).clamp(0, w);
    let y1 = (y1.round() as i32).clamp(0, h);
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
) -> Vec<TextOp> {
    let mut texts = Vec::new();
    let map = |p: (f32, f32)| -> (f32, f32) { (ox + p.0 * s, oy + p.1 * s) };
    for a in anns {
        let col = [a.color[0], a.color[1], a.color[2], 255];
        let shadow = [0u8, 0, 0, 130];
        let width = (a.width * s).max(1.2);
        let (x0, y0) = map(a.start);
        let (x1, y1) = map(a.end);
        match a.tool {
            Tool::Rect => {
                let rx = x0.min(x1);
                let ry = y0.min(y1);
                let rw = (x1 - x0).abs();
                let rh = (y1 - y0).abs();
                if rw < 1.0 || rh < 1.0 {
                    continue;
                }
                draw_line(buf, w, h, rx, ry, rx + rw, ry, width + 2.0, shadow);
                draw_line(buf, w, h, rx, ry + rh, rx + rw, ry + rh, width + 2.0, shadow);
                draw_line(buf, w, h, rx, ry, rx, ry + rh, width + 2.0, shadow);
                draw_line(buf, w, h, rx + rw, ry, rx + rw, ry + rh, width + 2.0, shadow);
                draw_line(buf, w, h, rx, ry, rx + rw, ry, width, col);
                draw_line(buf, w, h, rx, ry + rh, rx + rw, ry + rh, width, col);
                draw_line(buf, w, h, rx, ry, rx, ry + rh, width, col);
                draw_line(buf, w, h, rx + rw, ry, rx + rw, ry + rh, width, col);
            }
            Tool::Ellipse => {
                let cx = (x0 + x1) * 0.5;
                let cy = (y0 + y1) * 0.5;
                let rx = ((x1 - x0).abs()) * 0.5;
                let ry = ((y1 - y0).abs()) * 0.5;
                draw_ellipse_stroke(buf, w, h, cx, cy, rx, ry, width + 2.0, shadow);
                draw_ellipse_stroke(buf, w, h, cx, cy, rx, ry, width, col);
            }
            Tool::Arrow => {
                let dx = x1 - x0;
                let dy = y1 - y0;
                let len = (dx * dx + dy * dy).sqrt();
                if len < 2.0 {
                    continue;
                }
                let ux = dx / len;
                let uy = dy / len;
                let head = (width * 4.2 + 8.0 * s).clamp(10.0, 44.0);
                let ang = 0.48f32;
                let (c, sn) = (ang.cos(), ang.sin());
                let hx1 = x1 - ux * head * c + (-uy) * head * sn;
                let hy1 = y1 - uy * head * c + ux * head * sn;
                let hx2 = x1 - ux * head * c - (-uy) * head * sn;
                let hy2 = y1 - uy * head * c - ux * head * sn;
                draw_line(buf, w, h, x0, y0, x1, y1, width + 2.5, shadow);
                draw_line(buf, w, h, hx1, hy1, x1, y1, width + 2.5, shadow);
                draw_line(buf, w, h, hx2, hy2, x1, y1, width + 2.5, shadow);
                draw_line(buf, w, h, x0, y0, x1, y1, width, col);
                draw_line(buf, w, h, hx1, hy1, x1, y1, width, col);
                draw_line(buf, w, h, hx2, hy2, x1, y1, width, col);
            }
            Tool::Pen => {
                let pts: Vec<(f32, f32)> = if a.points.len() >= 2 {
                    a.points.iter().map(|&p| map(p)).collect()
                } else {
                    vec![(x0, y0), (x1, y1)]
                };
                for seg in pts.windows(2) {
                    draw_line(buf, w, h, seg[0].0, seg[0].1, seg[1].0, seg[1].1, width + 2.0, shadow);
                }
                for seg in pts.windows(2) {
                    draw_line(buf, w, h, seg[0].0, seg[0].1, seg[1].0, seg[1].1, width, col);
                }
            }
            Tool::Highlight => {
                let rx = x0.min(x1);
                let ry = y0.min(y1);
                let rw = (x1 - x0).abs();
                let rh = (y1 - y0).abs();
                if rw >= 1.0 && rh >= 1.0 {
                    fill_rect(
                        buf,
                        w,
                        h,
                        rx as i32,
                        ry as i32,
                        rw as i32,
                        rh as i32,
                        [a.color[0], a.color[1], a.color[2], 96],
                    );
                }
            }
            Tool::Mosaic => {
                let rx = x0.min(x1) as i32;
                let ry = y0.min(y1) as i32;
                let rw = (x1 - x0).abs() as i32;
                let rh = (y1 - y0).abs() as i32;
                if rw > 1 && rh > 1 {
                    let block = (a.width * 3.0 * s).max(4.0);
                    pixelate_rect(buf, w, h, rx as f32, ry as f32, (rx + rw) as f32, (ry + rh) as f32, block);
                }
            }
            Tool::Text => {
                if include_text && !a.text.is_empty() {
                    texts.push(TextOp {
                        x: x0 + 1.0,
                        y: y0 + 1.0,
                        text: a.text.clone(),
                        px: (a.font_px * s).max(9.0),
                        color: a.color,
                        bold: true,
                        center: false,
                        shadow: true,
                    });
                }
            }
            Tool::Number => {
                let r = (a.font_px * 0.56 * s).max(8.0);
                draw_filled_circle(buf, w, h, x0, y0, r + 1.5, [0, 0, 0, 150]);
                draw_filled_circle(buf, w, h, x0, y0, r, col);
                if include_text {
                    texts.push(TextOp {
                        x: x0,
                        y: y0 - r * 0.72,
                        text: a.number.to_string(),
                        px: (r * 1.25).max(10.0),
                        color: [255, 255, 255],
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

/// 把标注渲染进原图（导出 / 复制时调用）。
pub fn render_annotations(mut img: RgbaImage, anns: &[Annotation]) -> RgbaImage {
    if anns.is_empty() {
        return img;
    }
    let (w, h) = (img.width() as i32, img.height() as i32);
    let texts = draw_annotations_software(img.as_mut(), w, h, anns, 0.0, 0.0, 1.0, true);
    if !texts.is_empty() {
        gdi_draw_texts_rgba(&mut img, &texts);
    }
    img
}

// ───────────────────────── GDI 文字 ─────────────────────────

unsafe fn draw_gdi_text(dc: HDC, op: &TextOp) {
    let px = (op.px * 1.02).round().max(8.0) as i32;
    let weight = if op.bold {
        FW_SEMIBOLD.0 as i32
    } else {
        400
    };
    let font = unsafe {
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
    if font.0.is_null() {
        return;
    }
    unsafe {
        let old = SelectObject(dc, HGDIOBJ(font.0));
        let _ = SetBkMode(dc, TRANSPARENT);
        let wide: Vec<u16> = op.text.encode_utf16().collect();
        let mut x = op.x.round() as i32;
        if op.center {
            let mut sz = SIZE::default();
            let _ = GetTextExtentPoint32W(dc, &wide, &mut sz);
            x -= sz.cx / 2;
        }
        let y = op.y.round() as i32;
        if op.shadow {
            let _ = SetTextColor(dc, COLORREF(0));
            let _ = TextOutW(dc, x + 2, y + 2, &wide);
            let _ = TextOutW(dc, x + 1, y + 1, &wide);
        }
        let cr = (op.color[0] as u32)
            | ((op.color[1] as u32) << 8)
            | ((op.color[2] as u32) << 16);
        let _ = SetTextColor(dc, COLORREF(cr));
        let _ = TextOutW(dc, x, y, &wide);
        SelectObject(dc, old);
        let _ = DeleteObject(HGDIOBJ(font.0));
    }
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
        for op in texts {
            draw_gdi_text(dib.dc, op);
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
            for i in 0..(self.w * self.h) as usize {
                dst[i * 4] = rgba[i * 4 + 2];
                dst[i * 4 + 1] = rgba[i * 4 + 1];
                dst[i * 4 + 2] = rgba[i * 4];
                dst[i * 4 + 3] = rgba[i * 4 + 3];
            }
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

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum EdItem {
    Tool(Tool),
    Color(usize),
    Width,
    Undo,
    Redo,
    Clear,
    Copy,
    Save,
    Done,
}

struct TextDraft {
    pos: (f32, f32),
    text: String,
}

struct EditorState {
    surface: LayerSurface,
    img: RgbaImage,
    preview: Vec<u8>,
    pw: i32,
    ph: i32,
    ox: i32,
    oy: i32,
    scale: f32,
    vw: i32,
    vh: i32,
    frame: Vec<u8>,
    tool: Tool,
    color_idx: usize,
    width_idx: usize,
    annotations: Vec<Annotation>,
    redo: Vec<Annotation>,
    draft: Option<Annotation>,
    text_draft: Option<TextDraft>,
    next_number: u32,
    hover: Option<usize>,
    pressed: Option<usize>,
    choice: Option<EditorChoice>,
}

impl EditorState {
    fn base_width(&self) -> f32 {
        let m = self.img.width().min(self.img.height()) as f32;
        (m / 220.0).clamp(2.0, 7.0)
    }

    fn width_mul(&self) -> f32 {
        match self.width_idx {
            0 => 0.65,
            1 => 1.0,
            _ => 1.6,
        }
    }

    fn current_color(&self) -> [u8; 3] {
        PALETTE[self.color_idx % PALETTE.len()]
    }

    fn font_px(&self) -> f32 {
        let m = self.img.width().min(self.img.height()) as f32;
        (m * 0.045).clamp(18.0, 50.0)
    }

    fn to_window(&self, x: i32, y: i32) -> Option<(f32, f32)> {
        let ix = (x - self.ox) as f32 / self.scale;
        let iy = (y - self.oy) as f32 / self.scale;
        if ix >= 0.0
            && iy >= 0.0
            && ix <= self.img.width() as f32
            && iy <= self.img.height() as f32
        {
            Some((ix, iy))
        } else {
            None
        }
    }

    fn canvas_contains(&self, x: i32, y: i32) -> bool {
        x >= self.ox && x < self.ox + self.pw && y >= self.oy && y < self.oy + self.ph
    }

    fn toolbar_rect(&self) -> R {
        let (bar_w, bar_h, _) = self.toolbar_layout_spec();
        R::new(
            (self.vw - bar_w) as f32 * 0.5,
            (self.vh - bar_h - 22) as f32,
            bar_w as f32,
            bar_h as f32,
        )
    }

    fn toolbar_layout_spec(&self) -> (i32, i32, i32) {
        let tool_w = 46;
        let color_w = 22;
        let action_w = 46;
        let gap = 10;
        let inner = TOOLS.len() as i32 * tool_w
            + gap
            + PALETTE.len() as i32 * color_w
            + gap
            + 50
            + gap
            + 3 * action_w
            + 6
            + 3 * 50;
        let bar_w = inner + 22;
        let bar_h = 54;
        let btn_h = 40;
        (bar_w, bar_h, btn_h)
    }

    fn toolbar_items(&self) -> Vec<(R, EdItem)> {
        let bar = self.toolbar_rect();
        let (_, _, btn_h) = self.toolbar_layout_spec();
        let by = bar.y + (bar.h - btn_h) / 2;
        let mut x = bar.x + 11;
        let mut out = Vec::new();
        for t in TOOLS {
            out.push((R::new(x as f32, by as f32, 46.0, btn_h as f32), EdItem::Tool(t)));
            x += 46;
        }
        x += 10;
        for i in 0..PALETTE.len() {
            out.push((R::new(x as f32, by as f32, 22.0, btn_h as f32), EdItem::Color(i)));
            x += 22;
        }
        x += 10;
        out.push((R::new(x as f32, by as f32, 50.0, btn_h as f32), EdItem::Width));
        x += 50 + 10;
        for (label_w, item) in [
            (46, EdItem::Undo),
            (46, EdItem::Redo),
            (46, EdItem::Clear),
        ] {
            out.push((R::new(x as f32, by as f32, label_w as f32, btn_h as f32), item));
            x += label_w;
        }
        x += 6;
        for item in [EdItem::Copy, EdItem::Save, EdItem::Done] {
            out.push((R::new(x as f32, by as f32, 50.0, btn_h as f32), item));
            x += 50;
        }
        let _ = self;
        out
    }

    fn hit_item(&self, x: i32, y: i32) -> Option<usize> {
        self.toolbar_items()
            .iter()
            .position(|(r, _)| r.contains(x, y))
    }

    fn commit_text(&mut self) {
        let Some(td) = self.text_draft.take() else {
            return;
        };
        let text = td.text.trim().to_string();
        if text.is_empty() {
            return;
        }
        self.annotations.push(Annotation {
            tool: Tool::Text,
            color: self.current_color(),
            width: self.base_width(),
            start: td.pos,
            end: td.pos,
            points: Vec::new(),
            text,
            font_px: self.font_px(),
            number: 0,
        });
        self.redo.clear();
    }

    fn finish_drag(&mut self) {
        let Some(a) = self.draft.take() else {
            return;
        };
        let valid = match a.tool {
            Tool::Pen => a.points.len() >= 2,
            Tool::Arrow => {
                let dx = a.end.0 - a.start.0;
                let dy = a.end.1 - a.start.1;
                (dx * dx + dy * dy).sqrt() >= 5.0
            }
            _ => {
                (a.end.0 - a.start.0).abs() >= 2.0 || (a.end.1 - a.start.1).abs() >= 2.0
            }
        };
        if valid {
            self.annotations.push(a);
            self.redo.clear();
        }
    }

    fn execute_item(&mut self, idx: usize) {
        let Some((_, item)) = self.toolbar_items().into_iter().nth(idx) else {
            return;
        };
        match item {
            EdItem::Tool(t) => {
                self.commit_text();
                self.tool = t;
            }
            EdItem::Color(i) => {
                self.color_idx = i % PALETTE.len();
            }
            EdItem::Width => {
                self.width_idx = (self.width_idx + 1) % 3;
            }
            EdItem::Undo => {
                self.commit_text();
                if let Some(a) = self.annotations.pop() {
                    self.redo.push(a);
                }
            }
            EdItem::Redo => {
                if let Some(a) = self.redo.pop() {
                    self.annotations.push(a);
                }
            }
            EdItem::Clear => {
                self.commit_text();
                if !self.annotations.is_empty() {
                    let mut rev = self.annotations.clone();
                    rev.reverse();
                    self.redo = rev;
                    self.annotations.clear();
                }
            }
            EdItem::Copy => {
                self.commit_text();
                self.choice = Some(EditorChoice::Copy);
                unsafe {
                    let _ = DestroyWindow(self.surface.hwnd);
                }
            }
            EdItem::Save => {
                self.commit_text();
                self.choice = Some(EditorChoice::Save);
                unsafe {
                    let _ = DestroyWindow(self.surface.hwnd);
                }
            }
            EdItem::Done => {
                self.commit_text();
                self.choice = Some(EditorChoice::Finish);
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

        // 画布底与图片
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

        let mut anns = self.annotations.clone();
        if let Some(d) = &self.draft {
            anns.push(d.clone());
        }
        let mut texts = draw_annotations_software(
            &mut self.frame,
            vw,
            vh,
            &anns,
            self.ox as f32,
            self.oy as f32,
            self.scale,
            true,
        );

        // 文本输入草稿
        if let Some(td) = &self.text_draft {
            let px = (self.font_px() * self.scale).max(11.0);
            texts.push(TextOp {
                x: self.ox as f32 + td.pos.0 * self.scale + 1.0,
                y: self.oy as f32 + td.pos.1 * self.scale + 1.0,
                text: format!("{}|", td.text),
                px,
                color: self.current_color(),
                bold: true,
                center: false,
                shadow: true,
            });
        }

        // 顶部提示条
        let hint = format!(
            "Wisland 截图标注 · {}×{} · 拖动绘制 · 文字请直接输入 · Enter 完成 · Esc 取消",
            self.img.width(),
            self.img.height()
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

        // 底部工具栏
        let bar = self.toolbar_rect();
        fill_round_rect(&mut self.frame, vw, vh, bar, 13.0, [34, 32, 30, 248]);
        stroke_round_rect(&mut self.frame, vw, vh, bar, 13.0, [191, 154, 68, 190], 1.2);
        let items = self.toolbar_items();
        for (i, (r, item)) in items.iter().enumerate() {
            let hovered = self.hover == Some(i);
            let pressed = self.pressed == Some(i);
            match item {
                EdItem::Tool(t) => {
                    let active = self.tool == *t;
                    if active {
                        let rr = r.inset(4);
                        fill_round_rect(&mut self.frame, vw, vh, R::new(rr.x as f32, rr.y as f32, rr.w as f32, rr.h as f32), 7.0, [191, 154, 68, 255]);
                    } else if hovered || pressed {
                        let rr = r.inset(4);
                        fill_round_rect(&mut self.frame, vw, vh, R::new(rr.x as f32, rr.y as f32, rr.w as f32, rr.h as f32), 7.0, [78, 72, 64, 230]);
                    }
                    texts.push(TextOp {
                        x: r.cx() as f32,
                        y: (r.cy() - 8) as f32,
                        text: t.label().to_string(),
                        px: 12.5,
                        color: if active { [31, 27, 22] } else { [232, 218, 190] },
                        bold: active,
                        center: true,
                        shadow: false,
                    });
                }
                EdItem::Color(ci) => {
                    let c = PALETTE[*ci % PALETTE.len()];
                    let active = self.color_idx == *ci;
                    let cx = r.cx() as f32;
                    let cy = r.cy() as f32;
                    if active {
                        draw_filled_circle(&mut self.frame, vw, vh, cx, cy, 11.0, [235, 225, 205, 255]);
                    } else if hovered {
                        draw_filled_circle(&mut self.frame, vw, vh, cx, cy, 10.0, [110, 104, 96, 255]);
                    }
                    draw_filled_circle(
                        &mut self.frame,
                        vw,
                        vh,
                        cx,
                        cy,
                        if active { 8.5 } else { 8.0 },
                        [c[0], c[1], c[2], 255],
                    );
                }
                EdItem::Width => {
                    if hovered || pressed {
                        let rr = r.inset(4);
                        fill_round_rect(&mut self.frame, vw, vh, R::new(rr.x as f32, rr.y as f32, rr.w as f32, rr.h as f32), 7.0, [78, 72, 64, 230]);
                    }
                    let d = (3.0 + self.width_idx as f32 * 2.0).min(8.0);
                    draw_filled_circle(&mut self.frame, vw, vh, r.cx() as f32, r.cy() as f32, d, [232, 218, 190, 255]);
                    texts.push(TextOp {
                        x: r.cx() as f32,
                        y: (r.y + r.h - 13) as f32,
                        text: "粗细".into(),
                        px: 9.5,
                        color: [200, 186, 160],
                        bold: false,
                        center: true,
                        shadow: false,
                    });
                }
                _ => {
                    let (label, enabled, accent) = match item {
                        EdItem::Undo => ("撤销", !self.annotations.is_empty(), false),
                        EdItem::Redo => ("重做", !self.redo.is_empty(), false),
                        EdItem::Clear => ("清空", !self.annotations.is_empty(), false),
                        EdItem::Copy => ("复制", true, false),
                        EdItem::Save => ("保存", true, false),
                        EdItem::Done => ("完成", true, true),
                        _ => ("", true, false),
                    };
                    if accent {
                        let rr = r.inset(4);
                        fill_round_rect(&mut self.frame, vw, vh, R::new(rr.x as f32, rr.y as f32, rr.w as f32, rr.h as f32), 7.0, [191, 154, 68, 255]);
                    } else if hovered || pressed {
                        let rr = r.inset(4);
                        fill_round_rect(&mut self.frame, vw, vh, R::new(rr.x as f32, rr.y as f32, rr.w as f32, rr.h as f32), 7.0, [78, 72, 64, 230]);
                    }
                    let col = if !enabled {
                        [120, 112, 100]
                    } else if accent {
                        [31, 27, 22]
                    } else {
                        [232, 218, 190]
                    };
                    texts.push(TextOp {
                        x: r.cx() as f32,
                        y: (r.cy() - 8) as f32,
                        text: label.to_string(),
                        px: 12.5,
                        color: col,
                        bold: accent,
                        center: true,
                        shadow: false,
                    });
                    let _ = accent;
                }
            }
        }
        let _ = &texts;

        self.surface.upload_rgba(&self.frame);
        unsafe {
            for op in &texts {
                draw_gdi_text(self.surface.dib.dc, op);
            }
        }
        self.surface.present();
    }
}

fn estimate_text_width(s: &str, px: f32) -> f32 {
    let mut w = 0.0f32;
    for ch in s.chars() {
        w += if ch.is_ascii() { px * 0.56 } else { px * 1.02 };
    }
    w + 4.0
}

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
                let (gx, gy) = crate::platform::cursor_pos();
                let lx = gx - st.surface.vx;
                let ly = gy - st.surface.vy;
                if st.draft.is_some() {
                    let ipt = st.to_window(lx, ly);
                    if let (Some(a), Some((ix, iy))) = (st.draft.as_mut(), ipt) {
                        a.end = (ix, iy);
                        if a.tool == Tool::Pen {
                            let np = (ix, iy);
                            if a.points.last().map(|p| (p.0 - np.0).abs() + (p.1 - np.1).abs() > 1.0).unwrap_or(true) {
                                a.points.push(np);
                            }
                        }
                    }
                    st.paint();
                    return LRESULT(0);
                }
                let hover = st.hit_item(lx, ly);
                if hover != st.hover {
                    st.hover = hover;
                    st.paint();
                }
                LRESULT(0)
            }
            WM_LBUTTONDOWN => {
                let (gx, gy) = crate::platform::cursor_pos();
                let lx = gx - st.surface.vx;
                let ly = gy - st.surface.vy;
                if let Some(idx) = st.hit_item(lx, ly) {
                    st.pressed = Some(idx);
                    st.paint();
                    return LRESULT(0);
                }
                if st.canvas_contains(lx, ly) {
                    if st.text_draft.is_some() {
                        st.commit_text();
                        st.paint();
                        return LRESULT(0);
                    }
                    let Some(ipt) = st.to_window(lx, ly) else {
                        return LRESULT(0);
                    };
                    let _ = SetCapture(hwnd);
                    match st.tool {
                        Tool::Text => {
                            st.text_draft = Some(TextDraft {
                                pos: ipt,
                                text: String::new(),
                            });
                            st.paint();
                        }
                        Tool::Number => {
                            let num = st.next_number;
                            st.next_number += 1;
                            st.annotations.push(Annotation {
                                tool: Tool::Number,
                                color: st.current_color(),
                                width: st.base_width(),
                                start: ipt,
                                end: ipt,
                                points: Vec::new(),
                                text: String::new(),
                                font_px: st.font_px(),
                                number: num,
                            });
                            st.redo.clear();
                            st.paint();
                        }
                        t => {
                            st.draft = Some(Annotation {
                                tool: t,
                                color: st.current_color(),
                                width: st.base_width() * st.width_mul(),
                                start: ipt,
                                end: ipt,
                                points: vec![ipt],
                                text: String::new(),
                                font_px: st.font_px(),
                                number: 0,
                            });
                            st.paint();
                        }
                    }
                }
                LRESULT(0)
            }
            WM_LBUTTONUP => {
                let (gx, gy) = crate::platform::cursor_pos();
                let lx = gx - st.surface.vx;
                let ly = gy - st.surface.vy;
                if let Some(idx) = st.pressed.take() {
                    if st.hit_item(lx, ly) == Some(idx) {
                        st.execute_item(idx);
                    } else {
                        st.paint();
                    }
                    return LRESULT(0);
                }
                if st.draft.is_some() {
                    let ipt = st.to_window(lx, ly);
                    if let (Some(a), Some((ix, iy))) = (st.draft.as_mut(), ipt) {
                        a.end = (ix, iy);
                    }
                    let _ = ReleaseCapture();
                    st.finish_drag();
                    st.paint();
                }
                LRESULT(0)
            }
            WM_RBUTTONDOWN => {
                // 右键取消文字草稿或当前工具回到矩形
                if st.text_draft.take().is_some() {
                    st.paint();
                } else if st.draft.take().is_some() {
                    let _ = ReleaseCapture();
                    st.paint();
                } else {
                    st.tool = Tool::Rect;
                    st.paint();
                }
                LRESULT(0)
            }
            WM_KEYDOWN => {
                let vk = wparam.0 as u16;
                if vk == VK_ESCAPE.0 {
                    if st.text_draft.take().is_some() {
                        st.paint();
                    } else {
                        st.choice = None;
                        let _ = DestroyWindow(hwnd);
                    }
                    return LRESULT(0);
                }
                if vk == VK_RETURN.0 {
                    if st.text_draft.is_some() {
                        st.commit_text();
                        st.paint();
                    } else {
                        st.choice = Some(EditorChoice::Finish);
                        let _ = DestroyWindow(hwnd);
                    }
                    return LRESULT(0);
                }
                // 退格由 WM_CHAR (8) 处理，避免同一次按键被弹出两个字符
                LRESULT(0)
            }
            WM_CHAR => {
                let c = wparam.0 as u32;
                if let Some(td) = &mut st.text_draft {
                    if c == 13 {
                        st.commit_text();
                        st.paint();
                    } else if c == 27 {
                        // handled in WM_KEYDOWN
                    } else if c == 8 {
                        td.text.pop();
                        st.paint();
                    } else if c >= 32 && c != 127 {
                        if let Some(ch) = char::from_u32(c) {
                            if td.text.chars().count() < 80 {
                                td.text.push(ch);
                                st.paint();
                            }
                        }
                    }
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
                let _ = ReleaseCapture();
                PostQuitMessage(0);
                LRESULT(0)
            }
            _ => DefWindowProcW(hwnd, msg, wparam, lparam),
        }
    }
}

/// 打开标注编辑器；返回标注后的图片和用户选择的操作（复制 / 保存 / 完成）。
pub fn edit_image(img: RgbaImage) -> Option<(RgbaImage, EditorChoice)> {
    let (vx, vy, vw, vh) = window_monitor_rect();
    let avail_w = (vw - 80).max(200);
    let avail_h = (vh - 56 - 104).max(160);
    let scale = (avail_w as f32 / img.width() as f32)
        .min(avail_h as f32 / img.height() as f32)
        .min(1.0)
        .max(0.02);
    let pw = ((img.width() as f32 * scale).round() as i32).max(1);
    let ph = ((img.height() as f32 * scale).round() as i32).max(1);
    let ox = vx + (vw - pw) / 2;
    let oy = vy + 56 + (avail_h - ph) / 2;
    let preview = image::imageops::resize(
        &img,
        pw as u32,
        ph as u32,
        image::imageops::FilterType::Triangle,
    )
    .into_raw();

    // 用占位 surface 指针先创建窗口，再把真实状态放到栈上；LayerSurface 内部需要 hwnd。
    // 先构造状态但 hwnd 尚未知，创建后回填 surface。
    let surface = LayerSurface::create(
        vx,
        vy,
        vw,
        vh,
        "WislandAnnotator",
        "Wisland 截图标注",
        editor_wndproc,
        ptr::null_mut(),
    )?;
    let hwnd = surface.hwnd;
    let mut st = Box::new(EditorState {
        surface,
        img,
        preview,
        pw,
        ph,
        ox: ox - vx,
        oy: oy - vy,
        scale,
        vw,
        vh,
        frame: Vec::new(),
        tool: Tool::Rect,
        color_idx: 0,
        width_idx: 1,
        annotations: Vec::new(),
        redo: Vec::new(),
        draft: None,
        text_draft: None,
        next_number: 1,
        hover: None,
        pressed: None,
        choice: None,
    });
    // 状态不是堆上 self 引用的 owner；把指针交给窗口
    let state_ptr: *mut EditorState = &mut *st;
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
            let cls: Vec<u16> = "WislandAnnotator\0".encode_utf16().collect();
            let _ = UnregisterClassW(PCWSTR(cls.as_ptr()), Some(HINSTANCE(hmodule.0)));
        }
    }
    let choice = st.choice?;
    let img = st.img.clone();
    let anns = st.annotations.clone();
    drop(st);
    let out = render_annotations(img, &anns);
    Some((out, choice))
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
}