//! 截图 / 录屏捕获：参考 Snow Shot 的捕获范围与输出选项，在本地原生实现。
//! - 截图：区域选区（自绘全屏蒙层）/ 当前屏幕 / 当前窗口，支持延时、复制剪贴板、PNG/JPG/WebP 保存；
//! - 录屏：复用 Windows 截图工具的屏幕录制，按设置切换系统声音 / 麦克风，并可把成片归入自定义目录。

use crate::model::{CaptureConfig, CaptureFilter, CaptureMode, ImageFormat};
use crate::platform;
use image::codecs::jpeg::JpegEncoder;
use image::codecs::png::PngEncoder;
use image::codecs::webp::WebPEncoder;
use image::{ImageEncoder, RgbaImage};
use std::collections::HashSet;
use std::ffi::c_void;
use std::fs::{self, File};
use std::io::BufWriter;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use windows::core::{PCWSTR, PWSTR};
use windows::Win32::Foundation::{
    COLORREF, HANDLE, HINSTANCE, HWND, LPARAM, LRESULT, POINT, RECT, SIZE, WPARAM,
};
use windows::Win32::Graphics::Dwm::{
    DWMWA_CLOAKED, DWMWA_EXTENDED_FRAME_BOUNDS, DwmGetWindowAttribute,
};
use windows::Win32::Graphics::Gdi::{
    AC_SRC_ALPHA, AC_SRC_OVER, BITMAPINFO, BITMAPINFOHEADER, BLENDFUNCTION, BitBlt, CAPTUREBLT,
    CreateCompatibleDC, CreateDIBSection, DIB_RGB_COLORS, DeleteDC, DeleteObject, GetDC,
    GetMonitorInfoW, HBRUSH, HDC, HGDIOBJ, MONITOR_DEFAULTTONEAREST, MONITORINFO,
    MonitorFromPoint, ReleaseDC, SRCCOPY, SelectObject,
};
use windows::Win32::System::Com::CoTaskMemFree;
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::DataExchange::{
    CloseClipboard, EmptyClipboard, OpenClipboard, SetClipboardData,
};
use windows::Win32::System::Memory::{GMEM_MOVEABLE, GlobalAlloc, GlobalLock, GlobalUnlock};
use windows::Win32::System::Ole::CF_DIB;
use windows::Win32::System::SystemInformation::GetLocalTime;
use windows::Win32::UI::Input::KeyboardAndMouse::{
    GetAsyncKeyState, ReleaseCapture, SetCapture, SetFocus, VK_BACK, VK_ESCAPE, VK_RETURN,
    MOUSEEVENTF_WHEEL, mouse_event,
};
use windows::Win32::UI::Shell::{
    BIF_EDITBOX, BIF_NEWDIALOGSTYLE, BIF_RETURNONLYFSDIRS, BROWSEINFOW, SHBrowseForFolderW,
    SHGetPathFromIDListW,
};
use windows::Win32::UI::WindowsAndMessaging::{
    CREATESTRUCTW, CS_HREDRAW, CS_VREDRAW, CreateWindowExW,
    DefWindowProcW, DestroyWindow, DispatchMessageW, GWL_EXSTYLE, GWLP_USERDATA, GW_HWNDNEXT,
    GetClassNameW, GetForegroundWindow, GetMessageW, GetSystemMetrics,
    GetTopWindow, GetWindow, GetWindowLongPtrW, GetWindowTextLengthW, GetWindowThreadProcessId,
    HICON, IDC_CROSS, IsIconic, IsWindowVisible, LoadCursorW, MSG, PostQuitMessage,
    RegisterClassW, SM_CXVIRTUALSCREEN, SM_CYVIRTUALSCREEN, SM_XVIRTUALSCREEN,
    SM_YVIRTUALSCREEN, SW_HIDE, SW_SHOWNOACTIVATE, SW_SHOW, SetCursorPos, SetForegroundWindow,
    SetWindowLongPtrW, ShowWindow, TranslateMessage, ULW_ALPHA, UnregisterClassW,
    UpdateLayeredWindow, WM_DESTROY, WM_ERASEBKGND, WM_KEYDOWN, WM_LBUTTONDOWN, WM_LBUTTONUP,
    WM_MOUSEMOVE, WM_NCCREATE, WM_RBUTTONDOWN, WNDCLASSW, WS_EX_LAYERED, WS_EX_TOOLWINDOW,
    WS_EX_TOPMOST, WS_POPUP, WS_VISIBLE,
};

const WISLAND_PREFIX: &str = "Wisland";
const RECORD_WATCH_TIMEOUT: Duration = Duration::from_secs(20 * 60);

// ───────────────────────── 目录 / 文案 ─────────────────────────

fn user_profile() -> PathBuf {
    std::env::var_os("USERPROFILE")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("."))
}

pub fn default_shot_dir() -> PathBuf {
    user_profile().join("Pictures").join("Screenshots")
}

pub fn default_rec_dir() -> PathBuf {
    user_profile().join("Videos").join("屏幕录制")
}

/// Windows 截图工具可能使用的录屏落盘目录。
fn record_source_dirs() -> Vec<PathBuf> {
    vec![
        default_rec_dir(),
        user_profile().join("Videos").join("Captures"),
    ]
}

pub fn shot_dir(cfg: &CaptureConfig) -> PathBuf {
    cfg.shot_dir
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(default_shot_dir)
}

pub fn rec_dir(cfg: &CaptureConfig) -> PathBuf {
    cfg.rec_dir
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(default_rec_dir)
}

pub fn capture_summary(cfg: &CaptureConfig) -> String {
    if cfg.has_filter() {
        let mut tag = match cfg.shot_filter {
            crate::model::CaptureFilter::None => String::new(),
            f => f.label().to_string(),
        };
        if cfg.shot_vignette > 0 {
            if !tag.is_empty() {
                tag.push('+');
            }
            tag.push_str("暗角");
        }
        if cfg.shot_grain > 0 {
            if !tag.is_empty() {
                tag.push('+');
            }
            tag.push_str("颗粒");
        }
        format!("{} · {}s · {}", cfg.shot_mode.label(), cfg.shot_delay_secs, tag)
    } else {
        format!("{} · {}s", cfg.shot_mode.label(), cfg.shot_delay_secs)
    }
}

pub fn recording_summary(cfg: &CaptureConfig) -> String {
    let mut parts = Vec::new();
    if cfg.rec_system_audio {
        parts.push("系统声");
    }
    if cfg.rec_mic {
        parts.push("麦克风");
    }
    if parts.is_empty() {
        parts.push("静音");
    }
    format!("MP4 · {}", parts.join("+"))
}

pub fn set_status(status: &Arc<Mutex<String>>, msg: impl Into<String>) {
    if let Ok(mut g) = status.lock() {
        *g = msg.into();
    }
}

pub fn ensure_and_open(dir: &Path) -> Result<(), String> {
    fs::create_dir_all(dir).map_err(|e| format!("无法创建目录：{e}"))?;
    std::process::Command::new("explorer")
        .arg(dir)
        .spawn()
        .map_err(|e| format!("无法打开资源管理器：{e}"))?;
    Ok(())
}

fn same_path(a: &Path, b: &Path) -> bool {
    fn norm(p: &Path) -> String {
        p.to_string_lossy()
            .replace('/', "\\")
            .trim_end_matches('\\')
            .to_lowercase()
    }
    norm(a) == norm(b)
}

// ───────────────────────── 截图入口 ─────────────────────────

/// 后台线程执行：延时后按配置方式截图，再复制 / 保存。
pub fn run_screenshot(cfg: CaptureConfig, hwnd_raw: isize, status: Arc<Mutex<String>>) {
    let delay = cfg.shot_delay_secs.min(10) as u64;
    if delay > 0 {
        set_status(&status, format!("{} 秒后截图…", delay));
    } else {
        set_status(&status, "正在截图…");
    }
    // 等面板收起动画启动一会儿，避免点击抬起事件被选区蒙层接住
    std::thread::sleep(Duration::from_millis(130 + delay * 1000));

    let hwnd = HWND(hwnd_raw as *mut c_void);
    let captured = match cfg.shot_mode {
        CaptureMode::Region => capture_region_flow(hwnd),
        CaptureMode::Fullscreen => capture_fullscreen_flow(hwnd),
        CaptureMode::Window => capture_window_flow(hwnd),
        CaptureMode::Scroll => capture_scroll_flow(hwnd, &status),
    };
    match captured {
        Ok(Some(img)) => {
            let img = apply_capture_filter(&img, &cfg);
            if cfg.shot_annotate {
                set_status(&status, "进入标注编辑器…");
                match crate::annotate::edit_image(img, cfg.shot_copy, cfg.shot_save) {
                    Some((edited, choice)) => {
                        use crate::annotate::EditorChoice;
                        match choice {
                            EditorChoice::Finish => finish_screenshot(edited, &cfg, &status),
                            EditorChoice::Copy => {
                                let msg = match copy_rgba_to_clipboard(&edited) {
                                    Ok(()) => "标注完成 · 已复制到剪贴板".to_string(),
                                    Err(e) => format!("复制失败：{e}"),
                                };
                                set_status(&status, msg);
                            }
                            EditorChoice::Save => {
                                let dir = shot_dir(&cfg);
                                let msg = match save_screenshot(&edited, &dir, cfg.shot_format) {
                                    Ok(path) => format!(
                                        "{} · 已保存到 {}",
                                        path.file_name()
                                            .map(|n| n.to_string_lossy().into_owned())
                                            .unwrap_or_default(),
                                        dir.display()
                                    ),
                                    Err(e) => format!("保存失败：{e}"),
                                };
                                set_status(&status, msg);
                            }
                        }
                    }
                    None => set_status(&status, "已取消截图"),
                }
            } else {
                finish_screenshot(img, &cfg, &status);
            }
        }
        Ok(None) => set_status(&status, "已取消截图"),
        Err(e) => set_status(&status, format!("截图失败：{e}")),
    }
}

struct WindowHider {
    hwnd: HWND,
    hidden: bool,
}

impl WindowHider {
    fn hide(hwnd: HWND) -> Self {
        unsafe {
            let _ = ShowWindow(hwnd, SW_HIDE);
        }
        Self { hwnd, hidden: true }
    }
}

impl Drop for WindowHider {
    fn drop(&mut self) {
        if self.hidden {
            unsafe {
                let _ = ShowWindow(self.hwnd, SW_SHOWNOACTIVATE);
            }
        }
    }
}

fn capture_region_flow(hwnd: HWND) -> Result<Option<RgbaImage>, String> {
    let _hider = WindowHider::hide(hwnd);
    let Some((x, y, w, h)) = select_region_overlay() else {
        return Ok(None);
    };
    // 让选区蒙层彻底消失后再抓屏
    std::thread::sleep(Duration::from_millis(80));
    grab_screen(x, y, w, h).map(Some)
}

fn capture_fullscreen_flow(hwnd: HWND) -> Result<Option<RgbaImage>, String> {
    let _hider = WindowHider::hide(hwnd);
    std::thread::sleep(Duration::from_millis(110));
    let (x, y, w, h) = current_monitor_rect()?;
    grab_screen(x, y, w, h).map(Some)
}

const SCROLL_MAX_HEIGHT: u32 = 18000;

/// 计算上一帧到下一帧的滚动位移：下一帧的第 y 行对应上一帧的第 y+d 行。
/// 只比较逐像素差并把各行采样到约 96 列，结果作为平均绝对差。
fn scroll_match_score(prev: &RgbaImage, next: &RgbaImage, skip_top: u32, d: u32) -> f32 {
    let w = prev.width() as usize;
    let h = prev.height() as usize;
    let d = d as usize;
    if d >= h || w == 0 {
        return f32::MAX;
    }
    let a = prev.as_raw();
    let b = next.as_raw();
    let x_step = (w / 96).max(1);
    let y_step = ((h - d) / 220).max(1);
    let mut sum = 0u64;
    let mut n = 0u64;
    let mut y = skip_top as usize;
    while y + d < h {
        for x in (0..w).step_by(x_step) {
            let i = (y * w + x) * 4;
            let j = ((y + d) * w + x) * 4;
            sum += (a[j] as i32 - b[i] as i32).unsigned_abs() as u64;
            sum += (a[j + 1] as i32 - b[i + 1] as i32).unsigned_abs() as u64;
            sum += (a[j + 2] as i32 - b[i + 2] as i32).unsigned_abs() as u64;
            n += 3;
        }
        y += y_step;
    }
    if n == 0 {
        f32::MAX
    } else {
        sum as f32 / n as f32
    }
}

/// 在 1..=max_shift 内寻找最佳滚动位移；平均差超过阈值视为没有滚动。
fn find_scroll_shift(prev: &RgbaImage, next: &RgbaImage, skip_top: u32) -> Option<u32> {
    if prev.dimensions() != next.dimensions() {
        return None;
    }
    let h = prev.height();
    let min_overlap = (h / 6).max(40).min(h.saturating_sub(4));
    if h <= min_overlap + 2 {
        return None;
    }
    let max_shift = (h - min_overlap).min((h as f32 * 0.72) as u32).max(1);
    let mut best: Option<(u32, f32)> = None;
    // 粗搜后用细搜 1px 区间
    let mut d = 1u32;
    let step = (max_shift / 180).max(2);
    while d <= max_shift {
        let s = scroll_match_score(prev, next, skip_top, d);
        if best.map(|(_, bs)| s < bs).unwrap_or(true) {
            best = Some((d, s));
        }
        d += step;
    }
    let (coarse_d, _) = best?;
    let lo = coarse_d.saturating_sub(step).max(1);
    let hi = (coarse_d + step).min(max_shift);
    let mut best: Option<(u32, f32)> = None;
    for d in lo..=hi {
        let s = scroll_match_score(prev, next, skip_top, d);
        if best.map(|(_, bs)| s < bs).unwrap_or(true) {
            best = Some((d, s));
        }
    }
    let (d, score) = best?;
    if score <= 16.0 {
        Some(d)
    } else {
        None
    }
}

fn append_bottom_rows(dst: &mut RgbaImage, src: &RgbaImage, rows: u32) {
    if rows == 0 {
        return;
    }
    let w = dst.width();
    let h = dst.height();
    let sh = src.height();
    if src.width() != w || sh != h || rows >= h {
        return;
    }
    let row_bytes = w as usize * 4;
    let mut buf = Vec::with_capacity(row_bytes * (h + rows) as usize);
    buf.extend_from_slice(dst.as_raw());
    let start = (sh - rows) as usize * row_bytes;
    buf.extend_from_slice(&src.as_raw()[start..start + row_bytes * rows as usize]);
    if let Some(new_img) = RgbaImage::from_raw(w, h + rows, buf) {
        *dst = new_img;
    }
}

/// 长截图：选区内自动向下滚动，按像素匹配裁掉重叠部分后纵向拼接。
fn capture_scroll_flow(hwnd: HWND, status: &Arc<Mutex<String>>) -> Result<Option<RgbaImage>, String> {
    let _hider = WindowHider::hide(hwnd);
    set_status(status, "请选择要长截图的区域…");
    let Some((x, y, w, h)) = select_region_overlay() else {
        return Ok(None);
    };
    if w < 80 || h < 80 {
        return Err("长截图区域太小（至少 80×80）".into());
    }
    std::thread::sleep(Duration::from_millis(160));
    set_status(status, "长截图进行中：自动滚动，按 Esc 结束并保留已截内容");
    unsafe {
        let _ = SetCursorPos(x + w / 2, y + h / 2);
    }
    std::thread::sleep(Duration::from_millis(220));
    let first = grab_screen(x, y, w, h)?;
    let mut result = first.clone();
    let mut prev = first;
    let skip_top = (h as u32 / 10).min(72);
    let mut idle = 0u32;
    let mut step = 0u32;
    while result.height() < SCROLL_MAX_HEIGHT && step < 120 {
        if (unsafe { GetAsyncKeyState(VK_ESCAPE.0 as i32) } as u16 & 0x8000) != 0 {
            break;
        }
        // 在选区中心向下滚一格并等待画面稳定
        unsafe {
            mouse_event(MOUSEEVENTF_WHEEL, 0, 0, -120, 0);
        }
        std::thread::sleep(Duration::from_millis(430));
        if (unsafe { GetAsyncKeyState(VK_ESCAPE.0 as i32) } as u16 & 0x8000) != 0 {
            break;
        }
        let next = match grab_screen(x, y, w, h) {
            Ok(img) => img,
            Err(_) => break,
        };
        match find_scroll_shift(&prev, &next, skip_top) {
            Some(d) => {
                idle = 0;
                let room = SCROLL_MAX_HEIGHT.saturating_sub(result.height());
                let take = d.min(room).min(next.height());
                append_bottom_rows(&mut result, &next, take);
                prev = next;
                if take < d {
                    break;
                }
            }
            None => {
                // 页面可能还在惯性滚动，再等一会重抓一次
                idle += 1;
                prev = next;
                if idle >= 4 {
                    break;
                }
                std::thread::sleep(Duration::from_millis(260));
                continue;
            }
        }
        step += 1;
    }
    set_status(
        status,
        format!("长截图完成：{}×{}", result.width(), result.height()),
    );
    Ok(Some(result))
}

/// 拼接截图：拖动框选多个区域（数字标记顺序），回车把各区域按选区原样截取后拼成一张图。
pub fn run_stitch(cfg: CaptureConfig, hwnd_raw: isize, status: Arc<Mutex<String>>) {
    let delay = cfg.shot_delay_secs.min(10) as u64;
    if delay > 0 {
        set_status(&status, format!("{} 秒后开始多区域截图…", delay));
        std::thread::sleep(Duration::from_millis(delay * 1000));
    }
    let hwnd = HWND(hwnd_raw as *mut c_void);
    let _hider = WindowHider::hide(hwnd);
    set_status(
        &status,
        "拖动框选多个区域，按 Enter 拼接；右键/退格撤销上一个，Esc 取消",
    );
    std::thread::sleep(Duration::from_millis(140));
    let Some(rects) = select_multi_region_overlay() else {
        set_status(&status, "已取消拼接");
        return;
    };
    // 让选区蒙层彻底消失后再逐区域抓屏
    std::thread::sleep(Duration::from_millis(90));
    let mut images = Vec::new();
    for (x, y, w, h) in &rects {
        match grab_screen(*x, *y, *w, *h) {
            Ok(img) => images.push(img),
            Err(e) => {
                set_status(&status, format!("拼接截图失败：{e}"));
                return;
            }
        }
    }
    if images.is_empty() {
        set_status(&status, "已取消拼接");
        return;
    }
    set_status(
        &status,
        format!("已截取 {} 个区域，正在拼接…", images.len()),
    );
    std::thread::sleep(Duration::from_millis(100));
    let Some((img, choice)) = crate::annotate::run_stitch_window(images) else {
        set_status(&status, "已取消拼接");
        return;
    };
    let img = apply_capture_filter(&img, &cfg);
    use crate::annotate::EditorChoice;
    match choice {
        EditorChoice::Copy => {
            let msg = match copy_rgba_to_clipboard(&img) {
                Ok(()) => "拼接完成 · 已复制到剪贴板".to_string(),
                Err(e) => format!("复制失败：{e}"),
            };
            set_status(&status, msg);
        }
        EditorChoice::Save | EditorChoice::Finish => {
            let dir = shot_dir(&cfg);
            let msg = match save_screenshot(&img, &dir, cfg.shot_format) {
                Ok(path) => format!(
                    "拼接完成 · {} · 已保存到 {}",
                    path.file_name()
                        .map(|n| n.to_string_lossy().into_owned())
                        .unwrap_or_default(),
                    dir.display()
                ),
                Err(e) => format!("保存失败：{e}"),
            };
            set_status(&status, msg);
        }
    }
}

fn capture_window_flow(hwnd: HWND) -> Result<Option<RgbaImage>, String> {
    let _hider = WindowHider::hide(hwnd);
    std::thread::sleep(Duration::from_millis(140));
    let Some(rect) = active_window_rect(hwnd) else {
        return Ok(None);
    };
    grab_screen(rect.0, rect.1, rect.2, rect.3).map(Some)
}

fn finish_screenshot(img: RgbaImage, cfg: &CaptureConfig, status: &Arc<Mutex<String>>) {
    if !cfg.shot_copy && !cfg.shot_save {
        set_status(status, "截图完成（未复制、未保存）");
        return;
    }
    let mut notes = Vec::new();
    let mut saved_name = String::new();
    if cfg.shot_save {
        let dir = shot_dir(cfg);
        match save_screenshot(&img, &dir, cfg.shot_format) {
            Ok(path) => {
                saved_name = path
                    .file_name()
                    .map(|n| n.to_string_lossy().into_owned())
                    .unwrap_or_default();
                notes.push(format!("已保存到 {}", dir.display()));
            }
            Err(e) => notes.push(format!("保存失败：{e}")),
        }
    }
    if cfg.shot_copy {
        match copy_rgba_to_clipboard(&img) {
            Ok(()) => notes.push("已复制到剪贴板".to_string()),
            Err(e) => notes.push(format!("复制失败：{e}")),
        }
    }
    let mut msg = notes.join(" · ");
    if !saved_name.is_empty() {
        msg = format!("{saved_name} · {msg}");
    }
    set_status(status, msg);
}

/// 对截图应用捕获滤镜：风格预设按强度混合，再叠加暗角与胶片颗粒。
/// 纯像素运算，不改变尺寸与透明度，供截图复制 / 保存 / 标注前统一调用。
pub fn apply_capture_filter(img: &RgbaImage, cfg: &CaptureConfig) -> RgbaImage {
    if !cfg.has_filter() {
        return img.clone();
    }
    let (w, h) = (img.width(), img.height());
    let strength = (cfg.shot_filter_strength.min(100) as f32) / 100.0;
    let vignette = match cfg.shot_vignette.min(3) {
        0 => 0.0,
        1 => 0.18,
        2 => 0.32,
        _ => 0.46,
    };
    let grain = match cfg.shot_grain.min(3) {
        0 => 0.0,
        1 => 8.0,
        2 => 15.0,
        _ => 24.0,
    };
    let cx = (w as f32 - 1.0) * 0.5;
    let cy = (h as f32 - 1.0) * 0.5;
    let half_w = (w as f32 * 0.5).max(1.0);
    let half_h = (h as f32 * 0.5).max(1.0);
    let mut out = img.clone();
    for y in 0..h {
        for x in 0..w {
            let px = img.get_pixel(x, y);
            let orig = [px[0] as f32, px[1] as f32, px[2] as f32];
            let styled = capture_filter_color(orig, cfg.shot_filter);
            let mut rgb = [
                orig[0] + (styled[0] - orig[0]) * strength,
                orig[1] + (styled[1] - orig[1]) * strength,
                orig[2] + (styled[2] - orig[2]) * strength,
            ];
            if vignette > 0.0 && w > 1 && h > 1 {
                let dx = (x as f32 - cx) / half_w;
                let dy = (y as f32 - cy) / half_h;
                let d = ((dx * dx + dy * dy) * 0.5).sqrt();
                let t = ((d - 0.38) / 0.62).clamp(0.0, 1.0);
                let factor = 1.0 - vignette * t * t;
                rgb[0] *= factor;
                rgb[1] *= factor;
                rgb[2] *= factor;
            }
            if grain > 0.0 {
                let noise = hash_noise(x, y) * grain;
                rgb[0] += noise;
                rgb[1] += noise;
                rgb[2] += noise;
            }
            out.put_pixel(
                x,
                y,
                image::Rgba([
                    rgb[0].round().clamp(0.0, 255.0) as u8,
                    rgb[1].round().clamp(0.0, 255.0) as u8,
                    rgb[2].round().clamp(0.0, 255.0) as u8,
                    px[3],
                ]),
            );
        }
    }
    out
}

fn hash_noise(x: u32, y: u32) -> f32 {
    let mut n = x
        .wrapping_mul(374_761_393)
        .wrapping_add(y.wrapping_mul(668_265_263))
        ^ x.rotate_left(13);
    n = (n ^ (n >> 13)).wrapping_mul(1_274_126_177);
    n ^= n >> 16;
    ((n & 0xffff) as f32 / 32_767.5) - 1.0
}

fn saturate(c: [f32; 3], s: f32) -> [f32; 3] {
    let l = 0.299 * c[0] + 0.587 * c[1] + 0.114 * c[2];
    [l + (c[0] - l) * s, l + (c[1] - l) * s, l + (c[2] - l) * s]
}

fn contrast(c: [f32; 3], k: f32) -> [f32; 3] {
    [
        128.0 + (c[0] - 128.0) * k,
        128.0 + (c[1] - 128.0) * k,
        128.0 + (c[2] - 128.0) * k,
    ]
}

fn capture_filter_color(c: [f32; 3], filter: CaptureFilter) -> [f32; 3] {
    match filter {
        CaptureFilter::None => c,
        CaptureFilter::Warm => [c[0] * 1.08 + 8.0, c[1] * 1.02 + 3.0, c[2] * 0.90 - 4.0],
        CaptureFilter::Cool => [c[0] * 0.91 - 2.0, c[1] * 1.01 + 1.0, c[2] * 1.10 + 10.0],
        CaptureFilter::Mono => {
            let l = 0.299 * c[0] + 0.587 * c[1] + 0.114 * c[2];
            let l = 128.0 + (l - 128.0) * 1.12;
            [l, l, l]
        }
        CaptureFilter::Film => {
            let desat = saturate(c, 0.82);
            let c2 = contrast(desat, 1.05);
            [
                c2[0] * 1.05 + 5.0,
                c2[1] + 3.0,
                c2[2] * 0.92 + 11.0,
            ]
        }
        CaptureFilter::Vintage => {
            let sepia = [
                0.393 * c[0] + 0.769 * c[1] + 0.189 * c[2],
                0.349 * c[0] + 0.686 * c[1] + 0.168 * c[2],
                0.272 * c[0] + 0.534 * c[1] + 0.131 * c[2],
            ];
            let mix = [
                c[0] * 0.45 + sepia[0] * 0.55,
                c[1] * 0.45 + sepia[1] * 0.55,
                c[2] * 0.45 + sepia[2] * 0.55,
            ];
            let c2 = contrast(mix, 0.92);
            [c2[0] + 10.0, c2[1] + 8.0, c2[2] + 4.0]
        }
        CaptureFilter::Vivid => {
            let sat = saturate(c, 1.38);
            contrast(sat, 1.08)
        }
        CaptureFilter::Soft => {
            let c2 = contrast(c, 0.88);
            [
                c2[0] * 0.92 + 255.0 * 0.08 + 9.0,
                c2[1] * 0.92 + 255.0 * 0.08 + 7.0,
                c2[2] * 0.92 + 255.0 * 0.08 + 4.0,
            ]
        }
    }
}

fn save_screenshot(img: &RgbaImage, dir: &Path, format: ImageFormat) -> Result<PathBuf, String> {
    fs::create_dir_all(dir).map_err(|e| e.to_string())?;
    let stem = format!("{}_{}", WISLAND_PREFIX, timestamp_now());
    let ext = format.ext();
    let path = unique_path(dir, &stem, ext);
    let file = File::create(&path).map_err(|e| e.to_string())?;
    let mut writer = BufWriter::new(file);
    let (w, h) = (img.width(), img.height());
    let res = match format {
        ImageFormat::Png => PngEncoder::new(&mut writer)
            .write_image(img.as_raw(), w, h, image::ExtendedColorType::Rgba8)
            .map_err(|e| e.to_string()),
        ImageFormat::Jpeg => {
            let rgb = image::DynamicImage::ImageRgba8(img.clone()).to_rgb8();
            JpegEncoder::new_with_quality(&mut writer, 92)
                .encode(&rgb, w, h, image::ExtendedColorType::Rgb8)
                .map_err(|e| e.to_string())
        }
        ImageFormat::Webp => WebPEncoder::new_lossless(&mut writer)
            .write_image(img.as_raw(), w, h, image::ExtendedColorType::Rgba8)
            .map_err(|e| e.to_string()),
    };
    res?;
    Ok(path)
}

fn unique_path(dir: &Path, stem: &str, ext: &str) -> PathBuf {
    let first = dir.join(format!("{stem}.{ext}"));
    if !first.exists() {
        return first;
    }
    for n in 1..1000 {
        let p = dir.join(format!("{stem}_{n}.{ext}"));
        if !p.exists() {
            return p;
        }
    }
    dir.join(format!("{stem}_{}.{ext}", std::process::id()))
}

fn timestamp_now() -> String {
    let st = unsafe { GetLocalTime() };
    format!(
        "{:04}{:02}{:02}_{:02}{:02}{:02}",
        st.wYear, st.wMonth, st.wDay, st.wHour, st.wMinute, st.wSecond
    )
}

// ───────────────────────── 屏幕抓取 ─────────────────────────

fn virtual_screen() -> (i32, i32, i32, i32) {
    unsafe {
        (
            GetSystemMetrics(SM_XVIRTUALSCREEN),
            GetSystemMetrics(SM_YVIRTUALSCREEN),
            GetSystemMetrics(SM_CXVIRTUALSCREEN).max(1),
            GetSystemMetrics(SM_CYVIRTUALSCREEN).max(1),
        )
    }
}

pub(crate) fn monitor_rect_at(x: i32, y: i32) -> Option<(i32, i32, i32, i32)> {
    unsafe {
        let mon = MonitorFromPoint(POINT { x, y }, MONITOR_DEFAULTTONEAREST);
        if mon.0.is_null() {
            return None;
        }
        let mut mi = MONITORINFO {
            cbSize: std::mem::size_of::<MONITORINFO>() as u32,
            ..Default::default()
        };
        if !GetMonitorInfoW(mon, &mut mi).as_bool() {
            return None;
        }
        let r = mi.rcMonitor;
        let w = r.right - r.left;
        let h = r.bottom - r.top;
        if w <= 0 || h <= 0 {
            None
        } else {
            Some((r.left, r.top, w, h))
        }
    }
}

fn current_monitor_rect() -> Result<(i32, i32, i32, i32), String> {
    unsafe {
        let pt = crate::platform::cursor_pos();
        let mon = MonitorFromPoint(
            POINT { x: pt.0, y: pt.1 },
            MONITOR_DEFAULTTONEAREST,
        );
        if mon.0.is_null() {
            return Err("无法获取当前屏幕".into());
        }
        let mut mi = MONITORINFO {
            cbSize: std::mem::size_of::<MONITORINFO>() as u32,
            ..Default::default()
        };
        if !GetMonitorInfoW(mon, &mut mi).as_bool() {
            return Err("无法读取当前屏幕范围".into());
        }
        let r = mi.rcMonitor;
        let w = r.right - r.left;
        let h = r.bottom - r.top;
        if w <= 0 || h <= 0 {
            return Err("当前屏幕范围为空".into());
        }
        Ok((r.left, r.top, w, h))
    }
}

fn class_name_of(hwnd: HWND) -> String {
    let mut buf = [0u16; 128];
    let n = unsafe { GetClassNameW(hwnd, &mut buf) };
    String::from_utf16_lossy(&buf[..n.max(0) as usize])
}

fn is_cloaked(hwnd: HWND) -> bool {
    let mut cloaked: u32 = 0;
    let ok = unsafe {
        DwmGetWindowAttribute(
            hwnd,
            DWMWA_CLOAKED,
            &mut cloaked as *mut u32 as *mut c_void,
            std::mem::size_of::<u32>() as u32,
        )
    };
    ok.is_ok() && cloaked != 0
}

fn window_frame_rect(hwnd: HWND) -> Option<RECT> {
    let mut rect = RECT::default();
    let ok = unsafe {
        DwmGetWindowAttribute(
            hwnd,
            DWMWA_EXTENDED_FRAME_BOUNDS,
            &mut rect as *mut RECT as *mut c_void,
            std::mem::size_of::<RECT>() as u32,
        )
    };
    if ok.is_err() {
        unsafe {
            windows::Win32::UI::WindowsAndMessaging::GetWindowRect(hwnd, &mut rect).ok()?;
        }
    }
    if rect.right - rect.left < 16 || rect.bottom - rect.top < 16 {
        return None;
    }
    Some(rect)
}

fn usable_target_window(hwnd: HWND, own_pid: u32, skip: HWND) -> bool {
    if hwnd.0.is_null() || hwnd == skip {
        return false;
    }
    let mut pid = 0u32;
    unsafe {
        GetWindowThreadProcessId(hwnd, Some(&mut pid));
    }
    if pid == own_pid {
        return false;
    }
    unsafe {
        if !IsWindowVisible(hwnd).as_bool() || IsIconic(hwnd).as_bool() {
            return false;
        }
        if GetWindowTextLengthW(hwnd) <= 0 {
            return false;
        }
        let ex = GetWindowLongPtrW(hwnd, GWL_EXSTYLE) as u32;
        if ex & WS_EX_TOOLWINDOW.0 != 0 {
            return false;
        }
    }
    if is_cloaked(hwnd) {
        return false;
    }
    let cls = class_name_of(hwnd);
    !matches!(
        cls.as_str(),
        "Progman" | "WorkerW" | "Shell_TrayWnd" | "Shell_SecondaryTrayWnd" | "Windows.UI.Core.CoreWindow"
    )
}

/// 取当前前台窗口；若前台是灵动岛本身，则沿 Z 序找到它下面那个可见窗口（即用户刚才在用的窗口）。
fn active_window_rect(own_hwnd: HWND) -> Option<(i32, i32, i32, i32)> {
    let own_pid = std::process::id();
    let (vx, vy, vw, vh) = virtual_screen();
    unsafe {
        let fg = GetForegroundWindow();
        let mut chain = Vec::new();
        if !fg.0.is_null() {
            chain.push(fg);
        }
        if let Ok(mut cur) = GetTopWindow(None) {
            for _ in 0..240 {
                if cur.0.is_null() {
                    break;
                }
                chain.push(cur);
                match GetWindow(cur, GW_HWNDNEXT) {
                    Ok(next) if !next.0.is_null() => cur = next,
                    _ => break,
                }
            }
        }
        for h in chain {
            if !usable_target_window(h, own_pid, own_hwnd) {
                continue;
            }
            let Some(rect) = window_frame_rect(h) else {
                continue;
            };
            let x0 = rect.left.max(vx);
            let y0 = rect.top.max(vy);
            let x1 = rect.right.min(vx + vw);
            let y1 = rect.bottom.min(vy + vh);
            let w = x1 - x0;
            let h = y1 - y0;
            if w >= 16 && h >= 16 {
                return Some((x0, y0, w, h));
            }
        }
    }
    None
}

pub(crate) fn grab_screen(x: i32, y: i32, w: i32, h: i32) -> Result<RgbaImage, String> {
    if w <= 0 || h <= 0 {
        return Err("截图区域为空".into());
    }
    let (w, h) = (w as usize, h as usize);
    unsafe {
        let screen_dc = GetDC(None);
        if screen_dc.is_invalid() {
            return Err("无法获取屏幕设备上下文".into());
        }
        let mem_dc = CreateCompatibleDC(Some(screen_dc));
        if mem_dc.is_invalid() {
            ReleaseDC(None, screen_dc);
            return Err("无法创建截图缓冲".into());
        }
        let bmi = BITMAPINFO {
            bmiHeader: BITMAPINFOHEADER {
                biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: w as i32,
                biHeight: -(h as i32), // top-down
                biPlanes: 1,
                biBitCount: 32,
                biCompression: 0,
                ..Default::default()
            },
            ..Default::default()
        };
        let mut bits: *mut c_void = std::ptr::null_mut();
        let bmp = match CreateDIBSection(Some(mem_dc), &bmi, DIB_RGB_COLORS, &mut bits, None, 0) {
            Ok(b) => b,
            Err(_) => {
                let _ = DeleteDC(mem_dc);
                ReleaseDC(None, screen_dc);
                return Err("无法分配截图像素".into());
            }
        };
        let old = SelectObject(mem_dc, HGDIOBJ(bmp.0));
        let ok = BitBlt(
            mem_dc,
            0,
            0,
            w as i32,
            h as i32,
            Some(screen_dc),
            x,
            y,
            SRCCOPY | CAPTUREBLT,
        );
        let rgba = if ok.is_err() || bits.is_null() {
            None
        } else {
            // 必须在 DeleteObject 之前把像素拷出来，DIB 位图删除后 bits 即失效。
            let raw = std::slice::from_raw_parts(bits as *const u8, w * h * 4);
            let mut rgba = vec![0u8; w * h * 4];
            for i in 0..(w * h) {
                rgba[i * 4] = raw[i * 4 + 2];
                rgba[i * 4 + 1] = raw[i * 4 + 1];
                rgba[i * 4 + 2] = raw[i * 4];
                rgba[i * 4 + 3] = 255;
            }
            Some(rgba)
        };
        let _ = SelectObject(mem_dc, old);
        let _ = DeleteObject(HGDIOBJ(bmp.0));
        let _ = DeleteDC(mem_dc);
        ReleaseDC(None, screen_dc);
        let rgba = rgba.ok_or_else(|| "抓屏失败".to_string())?;
        RgbaImage::from_raw(w as u32, h as u32, rgba).ok_or_else(|| "截图数据无效".into())
    }
}

// ───────────────────────── 剪贴板 ─────────────────────────

fn copy_rgba_to_clipboard(img: &RgbaImage) -> Result<(), String> {
    let w = img.width() as usize;
    let h = img.height() as usize;
    if w == 0 || h == 0 {
        return Err("图像为空".into());
    }
    let row_bytes = w * 4;
    let header_bytes = 40usize;
    let total = header_bytes + row_bytes * h;
    unsafe {
        // 剪贴板偶尔被其它程序占用，重试几次
        let mut opened = false;
        for _ in 0..5 {
            if OpenClipboard(None).is_ok() {
                opened = true;
                break;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        if !opened {
            return Err("剪贴板被占用".into());
        }
        let result = (|| -> Result<(), String> {
            EmptyClipboard().map_err(|_| "清空剪贴板失败".to_string())?;
            let hmem = GlobalAlloc(GMEM_MOVEABLE, total)
                .map_err(|_| "分配剪贴板内存失败".to_string())?;
            let ptr = GlobalLock(hmem) as *mut u8;
            if ptr.is_null() {
                return Err("锁定剪贴板内存失败".into());
            }
            std::ptr::write_bytes(ptr, 0, header_bytes);
            // BITMAPINFOHEADER：32bpp BI_RGB，正高度表示自下而上
            *(ptr as *mut u32) = 40;
            *(ptr.add(4) as *mut i32) = w as i32;
            *(ptr.add(8) as *mut i32) = h as i32;
            *(ptr.add(12) as *mut u16) = 1;
            *(ptr.add(14) as *mut u16) = 32;
            *(ptr.add(20) as *mut u32) = (row_bytes * h) as u32;
            let src_all = img.as_raw();
            for y in 0..h {
                let src_y = h - 1 - y;
                let src = &src_all[src_y * row_bytes..(src_y + 1) * row_bytes];
                let dst = std::slice::from_raw_parts_mut(ptr.add(header_bytes + y * row_bytes), row_bytes);
                for x in 0..w {
                    dst[x * 4] = src[x * 4 + 2];
                    dst[x * 4 + 1] = src[x * 4 + 1];
                    dst[x * 4 + 2] = src[x * 4];
                    dst[x * 4 + 3] = 255;
                }
            }
            let _ = GlobalUnlock(hmem);
            SetClipboardData(CF_DIB.0 as u32, Some(HANDLE(hmem.0)))
                .map_err(|_| "写入剪贴板失败".to_string())?;
            Ok(())
        })();
        let _ = CloseClipboard();
        result
    }
}

// ───────────────────────── 区域选区蒙层 ─────────────────────────

struct OverlayState {
    vx: i32,
    vy: i32,
    vw: i32,
    vh: i32,
    start: Option<(i32, i32)>,
    cur: (i32, i32),
    dragging: bool,
    result: Option<(i32, i32, i32, i32)>,
    mem_dc: HDC,
    hbitmap: windows::Win32::Graphics::Gdi::HBITMAP,
    old: HGDIOBJ,
    bits: *mut c_void,
}

impl OverlayState {
    fn new(vx: i32, vy: i32, vw: i32, vh: i32) -> Option<Self> {
        unsafe {
            let screen_dc = GetDC(None);
            if screen_dc.is_invalid() {
                return None;
            }
            let mem_dc = CreateCompatibleDC(Some(screen_dc));
            ReleaseDC(None, screen_dc);
            if mem_dc.is_invalid() {
                return None;
            }
            let bmi = BITMAPINFO {
                bmiHeader: BITMAPINFOHEADER {
                    biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
                    biWidth: vw,
                    biHeight: -vh,
                    biPlanes: 1,
                    biBitCount: 32,
                    biCompression: 0,
                    ..Default::default()
                },
                ..Default::default()
            };
            let mut bits: *mut c_void = std::ptr::null_mut();
            let hbitmap =
                CreateDIBSection(Some(mem_dc), &bmi, DIB_RGB_COLORS, &mut bits, None, 0).ok()?;
            let old = SelectObject(mem_dc, HGDIOBJ(hbitmap.0));
            Some(Self {
                vx,
                vy,
                vw,
                vh,
                start: None,
                cur: (vx, vy),
                dragging: false,
                result: None,
                mem_dc,
                hbitmap,
                old,
                bits,
            })
        }
    }

    fn selection_client(&self) -> Option<(i32, i32, i32, i32)> {
        let (sx, sy) = self.start?;
        let (cx, cy) = self.cur;
        let x0 = sx.min(cx) - self.vx;
        let y0 = sy.min(cy) - self.vy;
        let x1 = sx.max(cx) - self.vx;
        let y1 = sy.max(cy) - self.vy;
        let x0 = x0.clamp(0, self.vw);
        let y0 = y0.clamp(0, self.vh);
        let x1 = x1.clamp(0, self.vw);
        let y1 = y1.clamp(0, self.vh);
        Some((x0, y0, x1, y1))
    }

    fn paint(&mut self, hwnd: HWND) {
        let vw = self.vw as usize;
        let vh = self.vh as usize;
        if vw == 0 || vh == 0 || self.bits.is_null() {
            return;
        }
        let len = vw * vh * 4;
        let px = unsafe { std::slice::from_raw_parts_mut(self.bits as *mut u8, len) };
        // 半透明深色遮罩（预乘 alpha：黑底 alpha 110）
        for p in px.chunks_exact_mut(4) {
            p[0] = 0;
            p[1] = 0;
            p[2] = 0;
            p[3] = 112;
        }
        if let Some((x0, y0, x1, y1)) = self.selection_client() {
            let sw = (x1 - x0).max(0) as usize;
            let sh = (y1 - y0).max(0) as usize;
            if sw > 0 && sh > 0 {
                // 选区内透明，露出原始画面
                for y in y0 as usize..(y0 as usize + sh) {
                    let row = (y * vw + x0 as usize) * 4;
                    px[row..row + sw * 4].fill(0);
                }
                // 1px 深色外描边 + 2px 黄铜内描边（Create 平涂语汇）
                let outline = [10u8, 12, 16, 255]; // BGRA 深墨
                let brass = [68u8, 154, 191, 255]; // BGRA #bf9a44
                fill_bgra(px, vw as i32, vh as i32, x0 - 1, y0 - 1, (x1 - x0) + 2, 2, outline);
                fill_bgra(px, vw as i32, vh as i32, x0 - 1, y1 - 1, (x1 - x0) + 2, 2, outline);
                fill_bgra(px, vw as i32, vh as i32, x0 - 1, y0 - 1, 2, (y1 - y0) + 2, outline);
                fill_bgra(px, vw as i32, vh as i32, x1 - 1, y0 - 1, 2, (y1 - y0) + 2, outline);
                fill_bgra(px, vw as i32, vh as i32, x0, y0, x1 - x0, 2, brass);
                fill_bgra(px, vw as i32, vh as i32, x0, y1 - 2, x1 - x0, 2, brass);
                fill_bgra(px, vw as i32, vh as i32, x0, y0, 2, y1 - y0, brass);
                fill_bgra(px, vw as i32, vh as i32, x1 - 2, y0, 2, y1 - y0, brass);
            }
        }
        unsafe {
            let screen_dc = GetDC(None);
            let size = SIZE {
                cx: self.vw,
                cy: self.vh,
            };
            let dst = POINT {
                x: self.vx,
                y: self.vy,
            };
            let src = POINT { x: 0, y: 0 };
            let blend = BLENDFUNCTION {
                BlendOp: AC_SRC_OVER as u8,
                BlendFlags: 0,
                SourceConstantAlpha: 255,
                AlphaFormat: AC_SRC_ALPHA as u8,
            };
            let _ = UpdateLayeredWindow(
                hwnd,
                Some(screen_dc),
                Some(&dst),
                Some(&size),
                Some(self.mem_dc),
                Some(&src),
                COLORREF(0),
                Some(&blend),
                ULW_ALPHA,
            );
            ReleaseDC(None, screen_dc);
        }
    }
}

impl Drop for OverlayState {
    fn drop(&mut self) {
        unsafe {
            let _ = SelectObject(self.mem_dc, self.old);
            let _ = DeleteObject(HGDIOBJ(self.hbitmap.0));
            let _ = DeleteDC(self.mem_dc);
        }
    }
}

fn fill_bgra(px: &mut [u8], vw: i32, vh: i32, x: i32, y: i32, w: i32, h: i32, color: [u8; 4]) {
    let x0 = x.clamp(0, vw);
    let y0 = y.clamp(0, vh);
    let x1 = (x + w).clamp(0, vw);
    let y1 = (y + h).clamp(0, vh);
    if x1 <= x0 || y1 <= y0 {
        return;
    }
    let vw = vw as usize;
    for yy in y0 as usize..y1 as usize {
        for xx in x0 as usize..x1 as usize {
            let i = (yy * vw + xx) * 4;
            px[i..i + 4].copy_from_slice(&color);
        }
    }
}

unsafe extern "system" fn overlay_wndproc(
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
        let ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut OverlayState;
        if ptr.is_null() {
            return DefWindowProcW(hwnd, msg, wparam, lparam);
        }
        let state = &mut *ptr;
        match msg {
            WM_LBUTTONDOWN => {
                let p = crate::platform::cursor_pos();
                state.start = Some(p);
                state.cur = p;
                state.dragging = true;
                SetCapture(hwnd);
                state.paint(hwnd);
                LRESULT(0)
            }
            WM_MOUSEMOVE => {
                if state.dragging {
                    let p = crate::platform::cursor_pos();
                    if state.cur != p {
                        state.cur = p;
                        state.paint(hwnd);
                    }
                }
                LRESULT(0)
            }
            WM_LBUTTONUP => {
                if state.dragging {
                    let _ = ReleaseCapture();
                    state.dragging = false;
                    state.cur = crate::platform::cursor_pos();
                    if let Some((sx, sy)) = state.start {
                        let (cx, cy) = state.cur;
                        let x = sx.min(cx);
                        let y = sy.min(cy);
                        let w = (sx - cx).abs();
                        let h = (sy - cy).abs();
                        if w >= 3 && h >= 3 {
                            state.result = Some((x, y, w, h));
                        }
                    }
                    let _ = DestroyWindow(hwnd);
                }
                LRESULT(0)
            }
            WM_RBUTTONDOWN => {
                state.start = None;
                state.dragging = false;
                let _ = DestroyWindow(hwnd);
                LRESULT(0)
            }
            WM_KEYDOWN => {
                if wparam.0 == VK_ESCAPE.0 as usize {
                    state.start = None;
                    state.dragging = false;
                    let _ = DestroyWindow(hwnd);
                }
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

fn select_region_overlay() -> Option<(i32, i32, i32, i32)> {
    unsafe {
        let (vx, vy, vw, vh) = virtual_screen();
        if vw <= 0 || vh <= 0 {
            return None;
        }
        let mut state = OverlayState::new(vx, vy, vw, vh)?;
        let hmodule = GetModuleHandleW(None).ok()?;
        let hinstance = HINSTANCE(hmodule.0);
        let class_name: Vec<u16> = "WislandRegionOverlay\0".encode_utf16().collect();
        let title: Vec<u16> = "Wisland 截图选区\0".encode_utf16().collect();
        let cursor = LoadCursorW(None, IDC_CROSS).ok()?;
        let mut wc = WNDCLASSW {
            style: CS_HREDRAW | CS_VREDRAW,
            lpfnWndProc: Some(overlay_wndproc),
            cbClsExtra: 0,
            cbWndExtra: 0,
            hInstance: hinstance,
            hIcon: HICON::default(),
            hCursor: cursor,
            hbrBackground: HBRUSH::default(),
            lpszMenuName: PCWSTR::null(),
            lpszClassName: PCWSTR(class_name.as_ptr()),
        };
        let _ = RegisterClassW(&wc);
        let hwnd = CreateWindowExW(
            WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_LAYERED,
            PCWSTR(class_name.as_ptr()),
            PCWSTR(title.as_ptr()),
            WS_POPUP | WS_VISIBLE,
            vx,
            vy,
            vw,
            vh,
            None,
            None,
            Some(hinstance),
            Some(&mut state as *mut OverlayState as *const c_void),
        )
        .ok()?;
        state.paint(hwnd);
        let _ = ShowWindow(hwnd, SW_SHOW);
        let _ = SetForegroundWindow(hwnd);
        let _ = SetFocus(Some(hwnd));
        let mut msg = MSG::default();
        while GetMessageW(&mut msg, None, 0, 0).as_bool() {
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
        let _ = UnregisterClassW(PCWSTR(class_name.as_ptr()), Some(hinstance));
        state.result
    }
}

// ───────────────────────── 多区域拼接选区蒙层 ─────────────────────────

struct MultiOverlayState {
    vx: i32,
    vy: i32,
    vw: i32,
    vh: i32,
    start: Option<(i32, i32)>,
    cur: (i32, i32),
    dragging: bool,
    regions: Vec<(i32, i32, i32, i32)>,
    result: Option<Vec<(i32, i32, i32, i32)>>,
    mem_dc: HDC,
    hbitmap: windows::Win32::Graphics::Gdi::HBITMAP,
    old: HGDIOBJ,
    bits: *mut c_void,
}

impl MultiOverlayState {
    fn new(vx: i32, vy: i32, vw: i32, vh: i32) -> Option<Self> {
        unsafe {
            let screen_dc = GetDC(None);
            if screen_dc.is_invalid() {
                return None;
            }
            let mem_dc = CreateCompatibleDC(Some(screen_dc));
            ReleaseDC(None, screen_dc);
            if mem_dc.is_invalid() {
                return None;
            }
            let bmi = BITMAPINFO {
                bmiHeader: BITMAPINFOHEADER {
                    biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
                    biWidth: vw,
                    biHeight: -vh,
                    biPlanes: 1,
                    biBitCount: 32,
                    biCompression: 0,
                    ..Default::default()
                },
                ..Default::default()
            };
            let mut bits: *mut c_void = std::ptr::null_mut();
            let hbitmap =
                CreateDIBSection(Some(mem_dc), &bmi, DIB_RGB_COLORS, &mut bits, None, 0).ok()?;
            let old = SelectObject(mem_dc, HGDIOBJ(hbitmap.0));
            Some(Self {
                vx,
                vy,
                vw,
                vh,
                start: None,
                cur: (vx, vy),
                dragging: false,
                regions: Vec::new(),
                result: None,
                mem_dc,
                hbitmap,
                old,
                bits,
            })
        }
    }

    fn norm_rect(&self, a: (i32, i32), b: (i32, i32)) -> (i32, i32, i32, i32) {
        let x0 = a.0.min(b.0).clamp(self.vx, self.vx + self.vw);
        let y0 = a.1.min(b.1).clamp(self.vy, self.vy + self.vh);
        let x1 = a.0.max(b.0).clamp(self.vx, self.vx + self.vw);
        let y1 = a.1.max(b.1).clamp(self.vy, self.vy + self.vh);
        (x0, y0, x1 - x0, y1 - y0)
    }

    fn paint(&mut self, hwnd: HWND) {
        let vw = self.vw as usize;
        let vh = self.vh as usize;
        if vw == 0 || vh == 0 || self.bits.is_null() {
            return;
        }
        let len = vw * vh * 4;
        let px = unsafe { std::slice::from_raw_parts_mut(self.bits as *mut u8, len) };
        for p in px.chunks_exact_mut(4) {
            p[0] = 0;
            p[1] = 0;
            p[2] = 0;
            p[3] = 112;
        }
        let mut rects = self.regions.clone();
        if self.dragging {
            if let Some(s) = self.start {
                let r = self.norm_rect(s, self.cur);
                if r.2 >= 3 && r.3 >= 3 {
                    rects.push(r);
                }
            }
        }
        let outline = [10u8, 12, 16, 255];
        let brass = [68u8, 154, 191, 255];
        for (idx, (gx, gy, gw, gh)) in rects.iter().enumerate() {
            let cx0 = gx - self.vx;
            let cy0 = gy - self.vy;
            let cw = *gw;
            let ch = *gh;
            if cw <= 0 || ch <= 0 {
                continue;
            }
            // 选区内透明，露出原始桌面
            for y in cy0.max(0) as usize..(cy0 + ch).min(self.vh) as usize {
                let start = (y * vw + cx0.max(0) as usize) * 4;
                let n = (cw.min(self.vw - cx0.max(0))).max(0) as usize;
                px[start..start + n * 4].fill(0);
            }
            let cx1 = cx0 + cw;
            let cy1 = cy0 + ch;
            // 深墨外描边 + 黄铜内描边
            fill_bgra(px, vw as i32, vh as i32, cx0 - 1, cy0 - 1, cw + 2, 2, outline);
            fill_bgra(px, vw as i32, vh as i32, cx0 - 1, cy1 - 1, cw + 2, 2, outline);
            fill_bgra(px, vw as i32, vh as i32, cx0 - 1, cy0 - 1, 2, ch + 2, outline);
            fill_bgra(px, vw as i32, vh as i32, cx1 - 1, cy0 - 1, 2, ch + 2, outline);
            fill_bgra(px, vw as i32, vh as i32, cx0, cy0, cw, 2, brass);
            fill_bgra(px, vw as i32, vh as i32, cx0, cy1 - 2, cw, 2, brass);
            fill_bgra(px, vw as i32, vh as i32, cx0, cy0, 2, ch, brass);
            fill_bgra(px, vw as i32, vh as i32, cx1 - 2, cy0, 2, ch, brass);
            // 左上角序号标
            if !(self.dragging && idx + 1 == rects.len()) {
                draw_region_badge(px, vw as i32, vh as i32, cx0 + 6, cy0 + 6, (idx + 1) as u32);
            }
        }
        unsafe {
            let screen_dc = GetDC(None);
            let size = SIZE {
                cx: self.vw,
                cy: self.vh,
            };
            let dst = POINT {
                x: self.vx,
                y: self.vy,
            };
            let src = POINT { x: 0, y: 0 };
            let blend = BLENDFUNCTION {
                BlendOp: AC_SRC_OVER as u8,
                BlendFlags: 0,
                SourceConstantAlpha: 255,
                AlphaFormat: AC_SRC_ALPHA as u8,
            };
            let _ = UpdateLayeredWindow(
                hwnd,
                Some(screen_dc),
                Some(&dst),
                Some(&size),
                Some(self.mem_dc),
                Some(&src),
                COLORREF(0),
                Some(&blend),
                ULW_ALPHA,
            );
            ReleaseDC(None, screen_dc);
        }
    }
}

impl Drop for MultiOverlayState {
    fn drop(&mut self) {
        unsafe {
            let _ = SelectObject(self.mem_dc, self.old);
            let _ = DeleteObject(HGDIOBJ(self.hbitmap.0));
            let _ = DeleteDC(self.mem_dc);
        }
    }
}

/// 3×5 像素数字字体（每行 3 位），用于给多个选区标序号。
const PIXEL_DIGITS: [[u8; 5]; 10] = [
    [0b111, 0b101, 0b101, 0b101, 0b111],
    [0b010, 0b110, 0b010, 0b010, 0b111],
    [0b111, 0b001, 0b111, 0b100, 0b111],
    [0b111, 0b001, 0b111, 0b001, 0b111],
    [0b101, 0b101, 0b111, 0b001, 0b001],
    [0b111, 0b100, 0b111, 0b001, 0b111],
    [0b111, 0b100, 0b111, 0b101, 0b111],
    [0b111, 0b001, 0b010, 0b010, 0b010],
    [0b111, 0b101, 0b111, 0b101, 0b111],
    [0b111, 0b101, 0b111, 0b001, 0b111],
];

fn draw_region_badge(px: &mut [u8], vw: i32, vh: i32, x: i32, y: i32, n: u32) {
    let n = n.clamp(1, 99);
    let digits: Vec<usize> = if n >= 10 {
        vec![(n / 10) as usize, (n % 10) as usize]
    } else {
        vec![(n % 10) as usize]
    };
    let scale = 2i32;
    let digit_w = 3 * scale;
    let digit_h = 5 * scale;
    let gap = 2 * scale;
    let pad = 4;
    let bw = digits.len() as i32 * digit_w + (digits.len() as i32 - 1) * gap + pad * 2;
    let bh = digit_h + pad * 2;
    let brass = [68u8, 154, 191, 255];
    let ink = [12u8, 10, 9, 255];
    fill_bgra(px, vw, vh, x - 1, y - 1, bw + 2, bh + 2, ink);
    fill_bgra(px, vw, vh, x, y, bw, bh, brass);
    let mut dx = x + pad;
    for d in digits {
        let glyph = PIXEL_DIGITS[d];
        for (row, bits) in glyph.iter().enumerate() {
            for col in 0..3 {
                if bits & (1 << (2 - col)) != 0 {
                    fill_bgra(
                        px,
                        vw,
                        vh,
                        dx + col * scale,
                        y + pad + row as i32 * scale,
                        scale,
                        scale,
                        ink,
                    );
                }
            }
        }
        dx += digit_w + gap;
    }
}

unsafe extern "system" fn multi_overlay_wndproc(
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
        let ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut MultiOverlayState;
        if ptr.is_null() {
            return DefWindowProcW(hwnd, msg, wparam, lparam);
        }
        let state = &mut *ptr;
        match msg {
            WM_LBUTTONDOWN => {
                let p = crate::platform::cursor_pos();
                state.start = Some(p);
                state.cur = p;
                state.dragging = true;
                SetCapture(hwnd);
                state.paint(hwnd);
                LRESULT(0)
            }
            WM_MOUSEMOVE => {
                if state.dragging {
                    let p = crate::platform::cursor_pos();
                    if state.cur != p {
                        state.cur = p;
                        state.paint(hwnd);
                    }
                }
                LRESULT(0)
            }
            WM_LBUTTONUP => {
                if state.dragging {
                    let _ = ReleaseCapture();
                    state.dragging = false;
                    state.cur = crate::platform::cursor_pos();
                    if let Some(s) = state.start.take() {
                        let r = state.norm_rect(s, state.cur);
                        if r.2 >= 8 && r.3 >= 8 {
                            state.regions.push(r);
                        }
                    }
                    state.paint(hwnd);
                }
                LRESULT(0)
            }
            WM_RBUTTONDOWN => {
                if !state.regions.is_empty() {
                    state.regions.pop();
                    state.start = None;
                    state.dragging = false;
                    state.paint(hwnd);
                } else {
                    let _ = DestroyWindow(hwnd);
                }
                LRESULT(0)
            }
            WM_KEYDOWN => {
                let vk = wparam.0 as u16;
                if vk == VK_RETURN.0 {
                    if !state.regions.is_empty() {
                        state.result = Some(state.regions.clone());
                        let _ = DestroyWindow(hwnd);
                    }
                    LRESULT(0)
                } else if vk == VK_ESCAPE.0 {
                    state.start = None;
                    state.dragging = false;
                    let _ = DestroyWindow(hwnd);
                    LRESULT(0)
                } else if vk == VK_BACK.0 {
                    state.regions.pop();
                    state.paint(hwnd);
                    LRESULT(0)
                } else {
                    DefWindowProcW(hwnd, msg, wparam, lparam)
                }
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

/// 全屏多区域选区蒙层：每次拖动追加一个区域，Enter 确认，右键/退格撤销，Esc 取消。
fn select_multi_region_overlay() -> Option<Vec<(i32, i32, i32, i32)>> {
    unsafe {
        let (vx, vy, vw, vh) = virtual_screen();
        if vw <= 0 || vh <= 0 {
            return None;
        }
        let mut state = MultiOverlayState::new(vx, vy, vw, vh)?;
        let hmodule = GetModuleHandleW(None).ok()?;
        let hinstance = HINSTANCE(hmodule.0);
        let class_name: Vec<u16> = "WislandMultiRegionOverlay\0".encode_utf16().collect();
        let title: Vec<u16> = "Wisland 拼接截图选区\0".encode_utf16().collect();
        let cursor = LoadCursorW(None, IDC_CROSS).ok()?;
        let wc = WNDCLASSW {
            style: CS_HREDRAW | CS_VREDRAW,
            lpfnWndProc: Some(multi_overlay_wndproc),
            cbClsExtra: 0,
            cbWndExtra: 0,
            hInstance: hinstance,
            hIcon: HICON::default(),
            hCursor: cursor,
            hbrBackground: HBRUSH::default(),
            lpszMenuName: PCWSTR::null(),
            lpszClassName: PCWSTR(class_name.as_ptr()),
        };
        let _ = RegisterClassW(&wc);
        let hwnd = CreateWindowExW(
            WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_LAYERED,
            PCWSTR(class_name.as_ptr()),
            PCWSTR(title.as_ptr()),
            WS_POPUP | WS_VISIBLE,
            vx,
            vy,
            vw,
            vh,
            None,
            None,
            Some(hinstance),
            Some(&mut state as *mut MultiOverlayState as *const c_void),
        )
        .ok()?;
        state.paint(hwnd);
        let _ = ShowWindow(hwnd, SW_SHOW);
        let _ = SetForegroundWindow(hwnd);
        let _ = SetFocus(Some(hwnd));
        let mut msg = MSG::default();
        while GetMessageW(&mut msg, None, 0, 0).as_bool() {
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
        let _ = UnregisterClassW(PCWSTR(class_name.as_ptr()), Some(hinstance));
        state.result.take()
    }
}

// ───────────────────────── 录屏（系统截图工具 + 配置） ─────────────────────────

pub fn run_record(cfg: CaptureConfig, status: Arc<Mutex<String>>) {
    let delay = cfg.rec_delay_secs.min(10) as u64;
    if delay > 0 {
        set_status(&status, format!("{} 秒后打开录屏…", delay));
    } else {
        set_status(&status, "正在打开录屏选区…");
    }
    std::thread::sleep(Duration::from_millis(110 + delay * 1000));

    let target_dir = rec_dir(&cfg);
    let collect = cfg.rec_collect && !same_path(&target_dir, &default_rec_dir());
    let source_dirs = record_source_dirs();
    let baseline = snapshot_files(&source_dirs);

    let opts = platform::RecordOptions {
        microphone: cfg.rec_mic,
        system_audio: cfg.rec_system_audio,
    };
    if !platform::open_snipping_recording(opts) {
        set_status(&status, "无法打开系统屏幕录制");
        return;
    }
    set_status(
        &status,
        "选好录制区域后点击「开始录制」，音频已按捕获设置配置",
    );
    if collect {
        spawn_record_collector(target_dir, source_dirs, baseline, status);
    }
}

fn snapshot_files(dirs: &[PathBuf]) -> HashSet<PathBuf> {
    let mut set = HashSet::new();
    for dir in dirs {
        if let Ok(rd) = fs::read_dir(dir) {
            for entry in rd.flatten() {
                let p = entry.path();
                if is_video_file(&p) {
                    set.insert(p);
                }
            }
        }
    }
    set
}

fn is_video_file(path: &Path) -> bool {
    path.extension()
        .and_then(|e| e.to_str())
        .map(|e| e.eq_ignore_ascii_case("mp4"))
        .unwrap_or(false)
}

fn spawn_record_collector(
    target_dir: PathBuf,
    source_dirs: Vec<PathBuf>,
    baseline: HashSet<PathBuf>,
    status: Arc<Mutex<String>>,
) {
    std::thread::spawn(move || {
        let deadline = Instant::now() + RECORD_WATCH_TIMEOUT;
        let mut candidate: Option<(PathBuf, u64, Instant)> = None;
        while Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(450));
            let mut newest: Option<(PathBuf, u64)> = None;
            for dir in &source_dirs {
                let Ok(rd) = fs::read_dir(dir) else {
                    continue;
                };
                for entry in rd.flatten() {
                    let p = entry.path();
                    if !is_video_file(&p) || baseline.contains(&p) {
                        continue;
                    }
                    let Ok(md) = entry.metadata() else { continue };
                    let len = md.len();
                    if len == 0 {
                        continue;
                    }
                    // 取最大的那个新视频（同一次录制只会生成一个最终文件）
                    if newest.as_ref().map(|(_, l)| len > *l).unwrap_or(true) {
                        newest = Some((p, len));
                    }
                }
            }
            let Some((path, len)) = newest else {
                candidate = None;
                continue;
            };
            match &mut candidate {
                Some((p, last_len, since)) if *p == path && *last_len == len => {
                    if since.elapsed() < Duration::from_millis(1200) {
                        continue;
                    }
                    match move_recording(&path, &target_dir) {
                        Ok(dest) => {
                            set_status(&status, format!("录制已归入 {}", dest.display()));
                            return;
                        }
                        Err(e) => {
                            set_status(&status, format!("录制完成，但移动失败：{e}"));
                            return;
                        }
                    }
                }
                _ => {
                    candidate = Some((path, len, Instant::now()));
                }
            }
        }
    });
}

fn move_recording(src: &Path, target_dir: &Path) -> Result<PathBuf, String> {
    fs::create_dir_all(target_dir).map_err(|e| e.to_string())?;
    let name = src
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("Wisland_Record.mp4");
    let dest = unique_dest(target_dir, name);
    match fs::rename(src, &dest) {
        Ok(()) => Ok(dest),
        Err(_) => {
            fs::copy(src, &dest).map_err(|e| e.to_string())?;
            let _ = fs::remove_file(src);
            Ok(dest)
        }
    }
}

fn unique_dest(dir: &Path, file_name: &str) -> PathBuf {
    let first = dir.join(file_name);
    if !first.exists() {
        return first;
    }
    let path = Path::new(file_name);
    let stem = path
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("Wisland_Record");
    let ext = path.extension().and_then(|s| s.to_str()).unwrap_or("mp4");
    for n in 1..1000 {
        let p = dir.join(format!("{stem}_{n}.{ext}"));
        if !p.exists() {
            return p;
        }
    }
    dir.join(format!("{stem}_{}.{ext}", std::process::id()))
}

// ───────────────────────── 文件夹选择 ─────────────────────────

pub fn pick_folder(hwnd_raw: isize, title: &str) -> Option<PathBuf> {
    // 主线程已在启动时调用 OleInitialize，这里直接弹系统文件夹选择框。
    unsafe {
        let title_w: Vec<u16> = title.encode_utf16().chain(std::iter::once(0)).collect();
        let mut display = [0u16; 260];
        let bi = BROWSEINFOW {
            hwndOwner: HWND(hwnd_raw as *mut c_void),
            pidlRoot: std::ptr::null_mut(),
            pszDisplayName: PWSTR(display.as_mut_ptr()),
            lpszTitle: PCWSTR(title_w.as_ptr()),
            ulFlags: BIF_RETURNONLYFSDIRS | BIF_NEWDIALOGSTYLE | BIF_EDITBOX,
            lpfn: None,
            lParam: LPARAM(0),
            iImage: 0,
        };
        let pidl = SHBrowseForFolderW(&bi);
        if pidl.is_null() {
            return None;
        }
        let mut buf = [0u16; 260];
        let ok = SHGetPathFromIDListW(pidl, &mut buf).as_bool();
        CoTaskMemFree(Some(pidl as *const c_void));
        if !ok {
            return None;
        }
        let len = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
        let s = String::from_utf16_lossy(&buf[..len]);
        if s.is_empty() {
            None
        } else {
            Some(PathBuf::from(s))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn defaults_use_system_picture_and_video_folders() {
        let cfg = CaptureConfig::default();
        assert!(shot_dir(&cfg).ends_with(Path::new("Pictures").join("Screenshots")));
        assert!(rec_dir(&cfg).ends_with(Path::new("Videos").join("屏幕录制")));
    }

    #[test]
    fn unique_path_appends_suffix_without_overwriting() {
        let dir = std::env::temp_dir().join(format!("wisland_capture_test_{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let p0 = unique_path(&dir, "shot", "png");
        fs::write(&p0, b"x").unwrap();
        let p1 = unique_path(&dir, "shot", "png");
        assert_eq!(p0.file_name().unwrap(), "shot.png");
        assert_eq!(p1.file_name().unwrap(), "shot_1.png");
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn recording_summary_lists_audio_sources() {
        let mut cfg = CaptureConfig::default();
        assert_eq!(recording_summary(&cfg), "MP4 · 系统声");
        cfg.rec_mic = true;
        assert_eq!(recording_summary(&cfg), "MP4 · 系统声+麦克风");
        cfg.rec_system_audio = false;
        assert_eq!(recording_summary(&cfg), "MP4 · 麦克风");
        cfg.rec_mic = false;
        assert_eq!(recording_summary(&cfg), "MP4 · 静音");
    }

    #[test]
    fn scroll_shift_detects_vertical_offset_and_appends_rows() {
        let w = 64u32;
        let h = 120u32;
        let make_row = |y: u32| -> Vec<u8> {
            let mut row = Vec::with_capacity(w as usize * 4);
            for x in 0..w {
                row.extend_from_slice(&[
                    ((x * 7 + y * 3) % 251) as u8,
                    ((y * 11 + x) % 241) as u8,
                    ((x * 3 + y * 17) % 233) as u8,
                    255,
                ]);
            }
            row
        };
        let mut prev_buf = Vec::with_capacity((w * h * 4) as usize);
        for y in 0..h {
            prev_buf.extend_from_slice(&make_row(y));
        }
        let prev = RgbaImage::from_raw(w, h, prev_buf.clone()).unwrap();
        let shift = 14u32;
        let mut next_buf = Vec::with_capacity((w * h * 4) as usize);
        next_buf.extend_from_slice(&prev_buf[(shift * w * 4) as usize..]);
        for y in h..h + shift {
            next_buf.extend_from_slice(&make_row(y));
        }
        let next = RgbaImage::from_raw(w, h, next_buf).unwrap();
        assert_eq!(find_scroll_shift(&prev, &next, 0), Some(shift));
        assert_eq!(find_scroll_shift(&prev, &prev, 0), None);

        let mut out = prev.clone();
        append_bottom_rows(&mut out, &next, shift);
        assert_eq!(out.height(), h + shift);
        // 追加的应是 next 的底部 shift 行
        let tail = &out.as_raw()[((h * w) * 4) as usize..];
        let expect = &next.as_raw()[(((h - shift) * w) * 4) as usize..];
        assert_eq!(tail, expect);
    }

    #[test]
    fn capture_summary_uses_mode_and_delay() {
        let mut cfg = CaptureConfig::default();
        cfg.shot_mode = CaptureMode::Window;
        cfg.shot_delay_secs = 5;
        assert_eq!(capture_summary(&cfg), "窗口 · 5s");
    }

    #[test]
    fn capture_filter_applies_strength_vignette_grain_and_keeps_alpha() {
        let mut img = RgbaImage::from_pixel(32, 32, image::Rgba([40, 140, 220, 180]));
        let mut cfg = CaptureConfig::default();
        let untouched = apply_capture_filter(&img, &cfg);
        assert_eq!(untouched.as_raw(), img.as_raw());

        cfg.shot_filter = CaptureFilter::Warm;
        cfg.shot_filter_strength = 100;
        let warm = apply_capture_filter(&img, &cfg);
        let p = warm.get_pixel(16, 16);
        assert!(p[0] > 40 && p[2] < 220, "暖调应提升红通道并压低蓝通道：{p:?}");
        assert_eq!(p[3], 180, "滤镜不应改动透明度");

        cfg.shot_filter_strength = 50;
        let half = apply_capture_filter(&img, &cfg);
        let hp = half.get_pixel(16, 16);
        assert!(hp[0] > 40 && hp[0] < p[0], "50% 强度应介于原图与 100% 之间");

        cfg.shot_filter = CaptureFilter::None;
        cfg.shot_filter_strength = 100;
        cfg.shot_vignette = 3;
        cfg.shot_grain = 2;
        let styled = apply_capture_filter(&img, &cfg);
        assert_ne!(styled.as_raw(), img.as_raw(), "暗角/颗粒应改变像素");
        let corner = styled.get_pixel(0, 0);
        let center = styled.get_pixel(16, 16);
        assert!(corner[0] < center[0] + 30, "暗角应主要压暗边缘");
        assert_eq!(corner[3], 180);
        assert_eq!(center[3], 180);
    }

    #[test]
    fn capture_filter_summary_and_legacy_config_defaults() {
        let mut cfg = CaptureConfig::default();
        cfg.shot_filter = CaptureFilter::Film;
        assert_eq!(capture_summary(&cfg), "区域 · 0s · 胶片");
        let legacy: CaptureConfig = serde_json::from_str("{}").unwrap();
        assert_eq!(legacy.shot_filter, CaptureFilter::None);
        assert_eq!(legacy.shot_filter_strength, 100);
        assert_eq!(legacy.shot_vignette, 0);
        assert_eq!(legacy.shot_grain, 0);
        assert!(!legacy.has_filter());
    }
}