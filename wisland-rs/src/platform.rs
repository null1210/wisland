use std::ffi::c_void;
use std::sync::atomic::{AtomicBool, AtomicI32, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use windows::core::PCWSTR;
use windows::Win32::Foundation::{HWND, POINT, RECT, SIZE};
use windows::Win32::Graphics::Gdi::{
    CreateCompatibleDC, CreateDIBSection, DeleteDC, DeleteObject, GetDC, ReleaseDC, SelectObject,
    SetStretchBltMode, StretchBlt, AC_SRC_ALPHA, AC_SRC_OVER, BITMAPINFO,
    BITMAPINFOHEADER, BLENDFUNCTION, DIB_RGB_COLORS, HALFTONE, HGDIOBJ, SRCCOPY,
};
use windows::Win32::UI::WindowsAndMessaging::{
    GetCursorPos, GetWindowLongPtrW, SetWindowDisplayAffinity, SetWindowLongPtrW, SetWindowPos,
    UpdateLayeredWindow, GWL_EXSTYLE, HWND_TOPMOST, SWP_FRAMECHANGED, SWP_NOACTIVATE, SWP_NOMOVE,
    SWP_NOSIZE, SWP_NOZORDER, SWP_SHOWWINDOW, ULW_ALPHA, WDA_EXCLUDEFROMCAPTURE, WDA_NONE, WS_EX_LAYERED,
    WS_EX_TRANSPARENT,
};

// ───────────────────────── 光标 ─────────────────────────

/// 物理左键是否处于按下状态（拖动时窗口移动可能收不到 WM_LBUTTONUP，用全局按键状态兜底）。
pub fn left_button_down() -> bool {
    use windows::Win32::UI::Input::KeyboardAndMouse::{GetAsyncKeyState, VK_LBUTTON};
    unsafe { (GetAsyncKeyState(VK_LBUTTON.0 as i32) as u16 & 0x8000) != 0 }
}

pub fn cursor_pos() -> (i32, i32) {
    let mut pt = POINT::default();
    unsafe {
        let _ = GetCursorPos(&mut pt);
    }
    (pt.x, pt.y)
}

// ───────────────────────── 窗口辅助 ─────────────────────────

pub fn raw_hwnd(hwnd: isize) -> HWND {
    HWND(hwnd as *mut c_void)
}

/// 切换鼠标穿透（命中测试在灵动岛本体之外时穿透给桌面）。
pub fn set_click_through(hwnd: HWND, on: bool) {
    unsafe {
        let ex = GetWindowLongPtrW(hwnd, GWL_EXSTYLE);
        let flag = WS_EX_TRANSPARENT.0 as isize;
        let next = if on { ex | flag } else { ex & !flag };
        if next != ex {
            SetWindowLongPtrW(hwnd, GWL_EXSTYLE, next);
        }
    }
}

// ───────────────────────── 分层窗口逐像素合成 ─────────────────────────

struct LayerCache {
    w: i32,
    h: i32,
    hdc: windows::Win32::Graphics::Gdi::HDC,
    hbitmap: windows::Win32::Graphics::Gdi::HBITMAP,
    bits: *mut c_void,
}

thread_local! {
    static LAYER_CACHE: std::cell::RefCell<Option<LayerCache>> = const { std::cell::RefCell::new(None) };
}

/// 给窗口加上 WS_EX_LAYERED（之后由 UpdateLayeredWindow 负责呈现与透明）。
pub fn enable_layered(hwnd: HWND) {
    unsafe {
        let ex = GetWindowLongPtrW(hwnd, GWL_EXSTYLE);
        let flag = WS_EX_LAYERED.0 as isize;
        if ex & flag == 0 {
            SetWindowLongPtrW(hwnd, GWL_EXSTYLE, ex | flag);
            let _ = SetWindowPos(
                hwnd,
                None,
                0,
                0,
                0,
                0,
                SWP_NOMOVE | SWP_NOSIZE | SWP_NOZORDER | SWP_FRAMECHANGED | SWP_NOACTIVATE,
            );
        }
    }
}

static LAYER_LOG_ONCE: AtomicBool = AtomicBool::new(false);

/// 用预乘 alpha 的 BGRA 像素更新分层窗口内容。
pub fn present_layered(hwnd: HWND, w: u32, h: u32, bgra_premul: &[u8]) {
    let (wi, hi) = (w as i32, h as i32);
    if wi <= 0 || hi <= 0 || bgra_premul.len() < (w * h * 4) as usize {
        return;
    }
    LAYER_CACHE.with(|cell| {
        let mut guard = cell.borrow_mut();
        let recreate = match guard.as_ref() {
            Some(c) => c.w != wi || c.h != hi,
            None => true,
        };
        if recreate {
            if let Some(old) = guard.take() {
                unsafe {
                    let _ = SelectObject(old.hdc, HGDIOBJ(old.hbitmap.0));
                    let _ = DeleteObject(HGDIOBJ(old.hbitmap.0));
                    let _ = DeleteDC(old.hdc);
                }
            }
            unsafe {
                let screen_dc = GetDC(None);
                let hdc = CreateCompatibleDC(Some(screen_dc));
                ReleaseDC(None, screen_dc);
                let bmi = BITMAPINFO {
                    bmiHeader: BITMAPINFOHEADER {
                        biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
                        biWidth: wi,
                        biHeight: -hi, // top-down
                        biPlanes: 1,
                        biBitCount: 32,
                        biCompression: 0,
                        ..Default::default()
                    },
                    ..Default::default()
                };
                let mut bits: *mut c_void = std::ptr::null_mut();
                let hbitmap = match CreateDIBSection(
                    Some(hdc),
                    &bmi,
                    DIB_RGB_COLORS,
                    &mut bits,
                    None,
                    0,
                ) {
                    Ok(b) => b,
                    Err(_) => {
                        let _ = DeleteDC(hdc);
                        return;
                    }
                };
                let _ = SelectObject(hdc, HGDIOBJ(hbitmap.0));
                *guard = Some(LayerCache { w: wi, h: hi, hdc, hbitmap, bits });
            }
        }
        let Some(c) = guard.as_ref() else { return };
        unsafe {
            let len = (w * h * 4) as usize;
            std::ptr::copy_nonoverlapping(bgra_premul.as_ptr(), c.bits as *mut u8, len);
            let size = SIZE { cx: wi, cy: hi };
            let src_pt = POINT { x: 0, y: 0 };
            let blend = BLENDFUNCTION {
                BlendOp: AC_SRC_OVER as u8,
                BlendFlags: 0,
                SourceConstantAlpha: 255,
                AlphaFormat: AC_SRC_ALPHA as u8,
            };
            let screen_dc = GetDC(None);
            let r = UpdateLayeredWindow(
                hwnd,
                Some(screen_dc),
                None,
                Some(&size),
                Some(c.hdc),
                Some(&src_pt),
                windows::Win32::Foundation::COLORREF(0),
                Some(&blend),
                ULW_ALPHA,
            );
            ReleaseDC(None, screen_dc);
            if let Err(e) = r {
                if !LAYER_LOG_ONCE.swap(true, Ordering::Relaxed) {
                    let err = std::io::Error::last_os_error();
                    eprintln!("[layered] UpdateLayeredWindow 失败: {e:?} os={err:?} hwnd={:x}", hwnd.0 as usize);
                }
            }
        }
    });
}

/// 置顶看门狗：防止被其它置顶/全屏窗口挤到下面（不抢焦点）。
pub fn keep_topmost(hwnd: HWND) {
    unsafe {
        let _ = SetWindowPos(
            hwnd,
            Some(HWND_TOPMOST),
            0,
            0,
            0,
            0,
            // 每次置顶顺便重新显示：系统锁屏/休眠恢复或桌面切换后窗口即使被隐藏也能回来
            SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE | SWP_SHOWWINDOW,
        );
    }
}

pub fn move_window(hwnd: HWND, x: i32, y: i32) {
    unsafe {
        let _ = SetWindowPos(
            hwnd,
            None,
            x,
            y,
            0,
            0,
            SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE,
        );
    }
}

pub fn window_rect(hwnd: HWND) -> Option<(i32, i32, i32, i32)> {
    let mut r = RECT::default();
    unsafe {
        windows::Win32::UI::WindowsAndMessaging::GetWindowRect(hwnd, &mut r).ok()?;
    }
    Some((r.left, r.top, r.right - r.left, r.bottom - r.top))
}

// ───────────────────────── 背景捕获 ─────────────────────────

pub struct CaptureRegion {
    pub x: AtomicI32,
    pub y: AtomicI32,
    pub w: AtomicI32,
    pub h: AtomicI32,
}

impl CaptureRegion {
    pub fn new(x: i32, y: i32, w: i32, h: i32) -> Self {
        Self {
            x: AtomicI32::new(x),
            y: AtomicI32::new(y),
            w: AtomicI32::new(w),
            h: AtomicI32::new(h),
        }
    }
    pub fn set(&self, x: i32, y: i32, w: i32, h: i32) {
        self.x.store(x, Ordering::Relaxed);
        self.y.store(y, Ordering::Relaxed);
        self.w.store(w, Ordering::Relaxed);
        self.h.store(h, Ordering::Relaxed);
    }
}

#[derive(Clone)]
pub struct BackdropFrame {
    pub seq: u64,
    pub w: usize,
    pub h: usize,
    /// RGBA8（sRGB），半分辨率
    pub pixels: Vec<u8>,
    /// 平均亮度 0..1，用于白字压暗
    pub lum: f32,
    /// 6×4 网格局部亮度（行优先），用于自适应文字墨色（旧版 _bg_lum）
    pub lums: [f32; LUM_COLS * LUM_ROWS],
}

pub const LUM_COLS: usize = 6;
pub const LUM_ROWS: usize = 4;

/// 从半分辨率背景像素计算 6×4 局部平均亮度（感知亮度 0..1）。
pub fn compute_lum_grid(px: &[u8], w: usize, h: usize) -> [f32; LUM_COLS * LUM_ROWS] {
    let mut grid = [0.0f32; LUM_COLS * LUM_ROWS];
    if w == 0 || h == 0 {
        return grid;
    }
    for gy in 0..LUM_ROWS {
        let y0 = gy * h / LUM_ROWS;
        let y1 = ((gy + 1) * h / LUM_ROWS).max(y0 + 1).min(h);
        for gx in 0..LUM_COLS {
            let x0 = gx * w / LUM_COLS;
            let x1 = ((gx + 1) * w / LUM_COLS).max(x0 + 1).min(w);
            let mut sum = 0.0f32;
            let mut n = 0u32;
            for y in y0..y1 {
                for x in x0..x1 {
                    let i = (y * w + x) * 4;
                    let b = px[i] as f32 / 255.0;
                    let g = px[i + 1] as f32 / 255.0;
                    let r = px[i + 2] as f32 / 255.0;
                    sum += 0.2126 * r + 0.7152 * g + 0.0722 * b;
                    n += 1;
                }
            }
            grid[gy * LUM_COLS + gx] = if n > 0 { sum / n as f32 } else { 0.0 };
        }
    }
    grid
}

pub struct BackdropCapture {
    pub latest: Arc<Mutex<Option<BackdropFrame>>>,
    pub region: Arc<CaptureRegion>,
    interval_ms: Arc<AtomicU64>,
    wake: Arc<AtomicBool>,
}

impl BackdropCapture {
    pub fn start(hwnd: HWND, x: i32, y: i32, w: i32, h: i32) -> Self {
        let latest: Arc<Mutex<Option<BackdropFrame>>> = Arc::new(Mutex::new(None));
        let region = Arc::new(CaptureRegion::new(x, y, w, h));
        let paused = Arc::new(AtomicBool::new(false));
        let interval_ms = Arc::new(AtomicU64::new(700));
        let wake = Arc::new(AtomicBool::new(false));
        let latest2 = latest.clone();
        let region2 = region.clone();
        let paused2 = paused.clone();
        let interval2 = interval_ms.clone();
        let wake2 = wake.clone();
        let hwnd_val = hwnd.0 as isize;
        std::thread::spawn(move || {
            let mut seq = 0u64;
            // 类似旧版 0.25s 交叉淡入：按时间间隔把新画面平滑混进上一帧，
            // 避免背景切换硬跳、也让展开/移动时玻璃里的背景连续顺滑。
            let mut prev: Option<(std::time::Instant, Vec<u8>)> = None;
            while !paused2.load(Ordering::Relaxed) {
                let rx = region2.x.load(Ordering::Relaxed);
                let ry = region2.y.load(Ordering::Relaxed);
                let rw = region2.w.load(Ordering::Relaxed);
                let rh = region2.h.load(Ordering::Relaxed);
                if rw > 8 && rh > 8 {
                    if let Some(mut frame) = capture_region(hwnd_val as *mut c_void, rx, ry, rw, rh, seq) {
                        if let Some((t0, old)) = prev.as_ref() {
                            if old.len() == frame.pixels.len() {
                                // 间隔越长混合系数越接近 1（空闲 0.9s 后几乎直接换成新画面，不拖影）
                                let secs = t0.elapsed().as_secs_f32();
                                let blend = 1.0 - (-secs / 0.09).exp();
                                for (n, p) in frame.pixels.iter_mut().zip(old.iter()) {
                                    let v = *p as f32 + (*n as f32 - *p as f32) * blend;
                                    *n = v.round().clamp(0.0, 255.0) as u8;
                                }
                            }
                        }
                        prev = Some((std::time::Instant::now(), frame.pixels.clone()));
                        frame.lums = compute_lum_grid(&frame.pixels, frame.w, frame.h);
                        seq += 1;
                        if let Ok(mut g) = latest2.lock() {
                            *g = Some(frame);
                        }
                    }
                }
                // 分片等待：主线程需要提速（展开动画/拖拽）时能立刻响应
                let mut waited = 0u64;
                loop {
                    let target = interval2.load(Ordering::Relaxed);
                    if waited >= target {
                        break;
                    }
                    let step = 35.min(target - waited);
                    std::thread::sleep(Duration::from_millis(step));
                    waited += step;
                    if wake2.swap(false, Ordering::Relaxed) {
                        break;
                    }
                }
            }
        });
        Self {
            latest,
            region,
            interval_ms,
            wake,
        }
    }

    /// 调整背景采样间隔（毫秒）；提速时立即唤醒采集线程。
    pub fn set_interval(&self, ms: u64) {
        let prev = self.interval_ms.swap(ms.max(60), Ordering::Relaxed);
        if ms < prev {
            self.wake.store(true, Ordering::Relaxed);
        }
    }
}

fn capture_region(hwnd_raw: *mut c_void, x: i32, y: i32, w: i32, h: i32, seq: u64) -> Option<BackdropFrame> {
    let sw = 450usize;
    let sh = 340usize;
    unsafe {
        let hwnd = HWND(hwnd_raw);
        // 仅在截取这一瞬间排除自己，截完立刻恢复（窗口本身仍可被其它截图/录屏看到）
        let _ = SetWindowDisplayAffinity(hwnd, WDA_EXCLUDEFROMCAPTURE);
        let screen_dc = GetDC(None);
        if screen_dc.is_invalid() {
            let _ = SetWindowDisplayAffinity(hwnd, WDA_NONE);
            return None;
        }
        let mem_dc = CreateCompatibleDC(Some(screen_dc));
        let mut bi = BITMAPINFO::default();
        bi.bmiHeader = BITMAPINFOHEADER {
            biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
            biWidth: sw as i32,
            biHeight: -(sh as i32), // top-down
            biPlanes: 1,
            biBitCount: 32,
            biCompression: 0, // BI_RGB
            biSizeImage: 0,
            biXPelsPerMeter: 0,
            biYPelsPerMeter: 0,
            biClrUsed: 0,
            biClrImportant: 0,
        };
        let mut bits: *mut c_void = std::ptr::null_mut();
        let bmp = match CreateDIBSection(Some(mem_dc), &bi, DIB_RGB_COLORS, &mut bits, None, 0) {
            Ok(b) => b,
            Err(_) => {
                let _ = DeleteDC(mem_dc);
                ReleaseDC(None, screen_dc);
                let _ = SetWindowDisplayAffinity(hwnd, WDA_NONE);
                return None;
            }
        };
        let old = SelectObject(mem_dc, HGDIOBJ(bmp.0));
        let _ = SetStretchBltMode(mem_dc, HALFTONE);
        // 不用 CAPTUREBLT：避免把分层窗体自身/闪烁捕获进来
        let ok = StretchBlt(
            mem_dc,
            0,
            0,
            sw as i32,
            sh as i32,
            Some(screen_dc),
            x,
            y,
            w,
            h,
            SRCCOPY,
        );
        let _ = SetWindowDisplayAffinity(hwnd, WDA_NONE);
        let mut rgba = vec![0u8; sw * sh * 4];
        if ok.as_bool() && !bits.is_null() {
            let raw = std::slice::from_raw_parts(bits as *const u8, sw * sh * 4);
            let mut sum = 0f32;
            for i in 0..(sw * sh) {
                let b = raw[i * 4] as f32 / 255.0;
                let g = raw[i * 4 + 1] as f32 / 255.0;
                let r = raw[i * 4 + 2] as f32 / 255.0;
                sum += 0.2126 * r + 0.7152 * g + 0.0722 * b;
                rgba[i * 4] = raw[i * 4 + 2];
                rgba[i * 4 + 1] = raw[i * 4 + 1];
                rgba[i * 4 + 2] = raw[i * 4];
                rgba[i * 4 + 3] = 255;
            }
            let lum = sum / (sw * sh) as f32;
                        SelectObject(mem_dc, old);
            let _ = DeleteObject(HGDIOBJ(bmp.0));
            let _ = DeleteDC(mem_dc);
            ReleaseDC(None, screen_dc);
            // 两次 3x3 均值模糊（可分离实现，比逐邻域快）
            box_blur_3x3(&mut rgba, sw, sh);
            box_blur_3x3(&mut rgba, sw, sh);
            let lums = compute_lum_grid(&rgba, sw, sh);
            return Some(BackdropFrame {
                seq,
                w: sw,
                h: sh,
                pixels: rgba,
                lum,
                lums,
            });
        }
        SelectObject(mem_dc, old);
        let _ = DeleteObject(HGDIOBJ(bmp.0));
        let _ = DeleteDC(mem_dc);
        ReleaseDC(None, screen_dc);
    }
    None
}

fn box_blur_3x3(px: &mut [u8], w: usize, h: usize) {
    let src = px.to_vec();
    let idx = |x: usize, y: usize| (y * w + x) * 4;
    for y in 0..h {
        for x in 0..w {
            let x0 = x.saturating_sub(1);
            let x1 = (x + 1).min(w - 1);
            let y0 = y.saturating_sub(1);
            let y1 = (y + 1).min(h - 1);
            let mut r = 0u32;
            let mut g = 0u32;
            let mut b = 0u32;
            for yy in y0..=y1 {
                for xx in x0..=x1 {
                    let p = idx(xx, yy);
                    r += src[p] as u32;
                    g += src[p + 1] as u32;
                    b += src[p + 2] as u32;
                }
            }
            let n = ((x1 - x0 + 1) * (y1 - y0 + 1)) as u32;
            let o = idx(x, y);
            px[o] = (r / n) as u8;
            px[o + 1] = (g / n) as u8;
            px[o + 2] = (b / n) as u8;
        }
    }
}

#[derive(Clone, Copy, Debug)]
pub struct RecordOptions {
    pub microphone: bool,
    pub system_audio: bool,
}

/// 调起 Windows 自带截图工具录屏覆盖层：先打开 `ms-screenclip:`，再用 UI Automation
/// 把捕获模式切到“屏幕录制”，并在选区工具条出现后同步麦克风 / 系统声音开关。
/// 返回是否成功拉起覆盖层。
pub fn open_snipping_recording(options: RecordOptions) -> bool {
    use windows::Win32::UI::Shell::ShellExecuteW;
    use windows::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;

    let verb: Vec<u16> = "open\0".encode_utf16().collect();
    let uri_w: Vec<u16> = "ms-screenclip:\0".encode_utf16().collect();
    let launched = unsafe {
        ShellExecuteW(
            None,
            PCWSTR(verb.as_ptr()),
            PCWSTR(uri_w.as_ptr()),
            PCWSTR::null(),
            PCWSTR::null(),
            SW_SHOWNORMAL,
        )
    };
    let opened = if launched.0 as isize > 32 {
        true
    } else {
        std::process::Command::new("explorer")
            .arg("ms-screenclip:")
            .spawn()
            .is_ok()
    };
    if !opened {
        return false;
    }
    std::thread::spawn(move || snipping_prepare_recording(options));
    true
}

/// 枚举当前运行的 SnippingTool.exe 进程 ID。
fn snipping_tool_pids() -> Vec<u32> {
    use windows::Win32::Foundation::CloseHandle;
    use windows::Win32::System::Diagnostics::ToolHelp::{
        CreateToolhelp32Snapshot, PROCESSENTRY32W, Process32FirstW, Process32NextW,
        TH32CS_SNAPPROCESS,
    };

    let mut pids = Vec::new();
    unsafe {
        let Ok(snap) = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) else {
            return pids;
        };
        let mut entry = PROCESSENTRY32W {
            dwSize: std::mem::size_of::<PROCESSENTRY32W>() as u32,
            ..Default::default()
        };
        if Process32FirstW(snap, &mut entry).is_ok() {
            loop {
                let end = entry
                    .szExeFile
                    .iter()
                    .position(|&c| c == 0)
                    .unwrap_or(entry.szExeFile.len());
                let name = String::from_utf16_lossy(&entry.szExeFile[..end]);
                if name.eq_ignore_ascii_case("SnippingTool.exe") {
                    pids.push(entry.th32ProcessID);
                }
                if Process32NextW(snap, &mut entry).is_err() {
                    break;
                }
            }
        }
        let _ = CloseHandle(snap);
    }
    pids
}

/// 根据截图工具按钮的无障碍名称推断当前是“开启”还是“关闭”。
fn audio_enabled_from_name(name: &str, microphone: bool) -> Option<bool> {
    let lower = name.to_ascii_lowercase();
    if microphone {
        if name.contains("选择以取消麦克风静音") || lower.contains("unmute microphone") {
            return Some(false);
        }
        if name.contains("选择以将麦克风静音") || lower.contains("mute microphone") {
            return Some(true);
        }
        if name.contains("麦克风") || lower.contains("microphone") {
            let muted = (name.contains("已静音") && !name.contains("取消静音"))
                || (lower.contains("muted") && !lower.contains("unmuted"));
            return Some(!muted);
        }
    } else {
        if name.contains("选择以取消系统音频静音") || lower.contains("unmute system audio") {
            return Some(false);
        }
        if name.contains("选择以将系统音频静音") || lower.contains("mute system audio") {
            return Some(true);
        }
        if name.contains("系统音频") || lower.contains("system audio") {
            let muted = (name.contains("已静音") && !name.contains("取消静音"))
                || (lower.contains("muted") && !lower.contains("unmuted"));
            return Some(!muted);
        }
    }
    None
}

/// 后台 UIA 协调：切到录屏模式，并在选区工具条出现后按设置同步麦克风 / 系统音频。
fn snipping_prepare_recording(options: RecordOptions) {
    use windows::Win32::System::Com::{
        CLSCTX_INPROC_SERVER, COINIT_MULTITHREADED, CoCreateInstance, CoInitializeEx,
        CoUninitialize,
    };
    use windows::Win32::System::Variant::{VARIANT, VT_I4};
    use windows::Win32::UI::Accessibility::{
        CUIAutomation, IUIAutomation, IUIAutomationInvokePattern, IUIAutomationTogglePattern,
        ToggleState_On, TreeScope_Children, TreeScope_Descendants, UIA_InvokePatternId,
        UIA_ProcessIdPropertyId, UIA_TogglePatternId,
    };

    unsafe {
        if CoInitializeEx(None, COINIT_MULTITHREADED).is_err() {
            return;
        }
        let _ = (|| -> windows::core::Result<()> {
            let automation: IUIAutomation = CoCreateInstance(
                &CUIAutomation,
                None::<&windows::core::IUnknown>,
                CLSCTX_INPROC_SERVER,
            )?;
            let root = automation.GetRootElement()?;
            let true_cond = automation.CreateTrueCondition()?;
            let deadline = Instant::now() + Duration::from_secs(120);
            let mut record_mode_set = false;
            let mut mic_done = false;
            let mut sys_done = false;
            let mut idle_after_overlay = 0u32;

            loop {
                let pids = snipping_tool_pids();
                if pids.is_empty() && record_mode_set {
                    break;
                }
                let mut saw_overlay = false;
                let mut saw_audio_controls = false;
                for pid in pids {
                    let mut var = VARIANT::default();
                    {
                        let inner = &mut *var.Anonymous.Anonymous;
                        inner.vt = VT_I4;
                        inner.Anonymous.lVal = pid as i32;
                    }
                    let Ok(pid_cond) =
                        automation.CreatePropertyCondition(UIA_ProcessIdPropertyId, &var)
                    else {
                        continue;
                    };
                    let Ok(windows_arr) = root.FindAll(TreeScope_Children, &pid_cond) else {
                        continue;
                    };
                    let Ok(window_count) = windows_arr.Length() else {
                        continue;
                    };
                    for wi in 0..window_count {
                        let Ok(win) = windows_arr.GetElement(wi) else {
                            continue;
                        };
                        let Ok(elements) = win.FindAll(TreeScope_Descendants, &true_cond) else {
                            continue;
                        };
                        let Ok(count) = elements.Length() else {
                            continue;
                        };
                        for i in 0..count {
                            let Ok(el) = elements.GetElement(i) else {
                                continue;
                            };
                            let Ok(aid_bstr) = el.CurrentAutomationId() else {
                                continue;
                            };
                            let aid = aid_bstr.to_string();
                            match aid.as_str() {
                                "CaptureModeToggleSwitch" => {
                                    saw_overlay = true;
                                    if !record_mode_set {
                                        if let Ok(toggle) =
                                            el.GetCurrentPatternAs::<IUIAutomationTogglePattern>(
                                                UIA_TogglePatternId,
                                            )
                                        {
                                            let on = toggle
                                                .CurrentToggleState()
                                                .map(|s| s == ToggleState_On)
                                                .unwrap_or(false);
                                            if !on {
                                                let _ = toggle.Toggle();
                                            }
                                        }
                                        record_mode_set = true;
                                    }
                                }
                                "MicrophoneToggleButton" if !mic_done => {
                                    saw_audio_controls = true;
                                    if let Ok(name) = el.CurrentName() {
                                        if let Some(on) =
                                            audio_enabled_from_name(&name.to_string(), true)
                                        {
                                            if on != options.microphone {
                                                if let Ok(invoke) = el
                                                    .GetCurrentPatternAs::<
                                                        IUIAutomationInvokePattern,
                                                    >(UIA_InvokePatternId)
                                                {
                                                    let _ = invoke.Invoke();
                                                }
                                            }
                                        }
                                    }
                                    mic_done = true;
                                }
                                "SystemAudioToggleButton" if !sys_done => {
                                    saw_audio_controls = true;
                                    if let Ok(name) = el.CurrentName() {
                                        if let Some(on) =
                                            audio_enabled_from_name(&name.to_string(), false)
                                        {
                                            if on != options.system_audio {
                                                if let Ok(invoke) = el
                                                    .GetCurrentPatternAs::<
                                                        IUIAutomationInvokePattern,
                                                    >(UIA_InvokePatternId)
                                                {
                                                    let _ = invoke.Invoke();
                                                }
                                            }
                                        }
                                    }
                                    sys_done = true;
                                }
                                _ => {}
                            }
                        }
                    }
                }
                if record_mode_set && !saw_overlay && !saw_audio_controls {
                    idle_after_overlay += 1;
                    if idle_after_overlay >= 10 {
                        break;
                    }
                } else {
                    idle_after_overlay = 0;
                }
                if (mic_done && sys_done) || Instant::now() >= deadline {
                    break;
                }
                std::thread::sleep(Duration::from_millis(60));
            }
            Ok(())
        })();
        CoUninitialize();
    }
}

#[allow(dead_code)]
pub fn _unused(_: PCWSTR) {}