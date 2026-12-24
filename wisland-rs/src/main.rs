#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod anim;
mod annotate;
mod autostart;
mod capture;
mod controls;
mod drag;
mod gfx;
mod lyrics;
mod media;
mod model;
mod platform;
mod ui;
mod updater;
mod weather;
mod wechat;

use anim::Spring;
use gfx::{Renderer, Scene};
use model::{Config, DownloadMonitor, Downloads, Edge, Stash};
use std::io::Write;
use std::path::PathBuf;
use std::sync::{mpsc, Arc, Mutex};
use std::time::{Duration, Instant};
use tray_icon::menu::{Menu, MenuEvent, MenuItem};
use tray_icon::{MouseButton, MouseButtonState, TrayIcon, TrayIconBuilder, TrayIconEvent};
use ui::{Action, Ui, WIN_H, WIN_W};
use winit::application::ApplicationHandler;
use winit::dpi::{PhysicalPosition, PhysicalSize};
use winit::event::{ElementState, WindowEvent};
use winit::event_loop::{ActiveEventLoop, ControlFlow, EventLoop};
use winit::platform::windows::WindowAttributesExtWindows;
use winit::window::{Window, WindowId, WindowLevel};
use windows::Win32::Foundation::HWND;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum SliderDrag {
    Volume,
    Brightness,
}

#[derive(Clone, Copy)]
struct WindowPress {
    gx: i32,
    gy: i32,
    /// 这次按下是否落在收起态消息预览区（松手未拖动时打开微信）
    open_msg: bool,
}

/// 拖动窗口：grab_* 是按下点相对灵动岛视觉整体（含车票存根）中点的偏移，vx/vy 为光标平滑速度（物理像素/秒）。
struct WindowDrag {
    grab_dx: f32,
    grab_dy: f32,
    last_gx: i32,
    last_gy: i32,
    last_t: Instant,
    vx: f32,
    vy: f32,
}

/// 松手后的贴边吸附：沿边位置与法向间隙都用欠阻尼弹簧，产生 Q 弹回弹。
struct SnapAnim {
    edge: Edge,
    along: Spring,
    gap: Spring,
}

/// 设置里的「吸附到这条边中间」：整窗沿当前吸附边滑到该边正中，用欠阻尼弹簧做 Q 弹过冲。
struct CenterSnap {
    edge: Edge,
    /// 岛体视觉整体（主岛 + 车票存根）在窗口内的沿边中点（逻辑像素），滑行期间保持不变（面板/胶囊随窗口整体平移）
    local_center: f32,
    screen_len: f32,
    along: Spring,
    target_origin: i32,
}

struct State {
    _window: Arc<Window>,
    hwnd: HWND,
    renderer: Renderer,
    ui: Ui,
    stash: Stash,
    config: Config,
    data_dir: PathBuf,
    downloads_shared: Arc<Mutex<Downloads>>,
    _monitor: DownloadMonitor,
    downloads: Vec<model::DownloadItem>,
    capture: platform::BackdropCapture,
    capture_interval_ms: u64,
    pending_backdrop: Option<platform::BackdropFrame>,
    backdrop_seq: u64,
    lum: f32,
    lums: [f32; 24],
    cursor_local: Option<(f32, f32)>,
    last_cursor_local: Option<(f32, f32)>,
    scale: f32,
    last_tick: Instant,
    last_topmost: Instant,
    /// 定时重新呈现分层窗口，防止锁屏/休眠/显示驱动恢复后窗口停留在空白或旧帧
    last_repaint: Instant,
    click_through: bool,
    wants_redraw: bool,
    window_pos: (i32, i32),
    window_size: (i32, i32),
    screen_w: i32,
    screen_h: i32,
    window_press: Option<WindowPress>,
    window_drag: Option<WindowDrag>,
    snap: Option<SnapAnim>,
    center_anim: Option<CenterSnap>,
    clock_key: String,
    dl_sig: String,
    stash_sig: String,
    drag_paths_count: usize,
    mouse_down: bool,
    stash_pending: Option<(u64, f32, f32)>,
    /// 暂存拖出被目标接受后的收尾时刻（延后 20ms 等系统清掉拖拽图标再收起）
    drag_out_at: Option<Instant>,
    media: media::MediaHandle,
    lyrics_service: lyrics::LyricsService,
    weather_service: weather::WeatherService,
    media_snapshot: media::MediaSnapshot,
    cover: Option<gfx::CoverData>,
    lyrics: Option<lyrics::Lyrics>,
    media_sig: String,
    /// 上一帧是否在播放 / 曲目键：用于播放时自动切到音乐歌词视图
    media_was_playing: bool,
    media_prev_key: String,
    /// 自动展示音乐视图前的收起视图；暂停 8 秒后回到该视图（对齐旧版 media.auto_show）
    compact_prev_view: Option<ui::CompactView>,
    compact_back_at: Option<Instant>,
    controls: controls::ControlsHandle,
    controls_state: controls::ControlsState,
    controls_ver: u64,
    slider_drag: Option<SliderDrag>,
    wechat: wechat::WeChatHandle,
    demo_wechat: bool,
    demo_wechat_at: Instant,
    demo_wechat_sent: bool,
    update_rx: Option<mpsc::Receiver<updater::UpdateEvent>>,
    /// 截图 / 录屏后台线程写回的状态文案（最近一次捕获结果）
    capture_status: Arc<Mutex<String>>,
    _tray: Option<TrayIcon>,
}

struct App {
    state: Option<State>,
}

/// 追加一行生命周期/异常日志到 data/wisland.log；发布版没有控制台，用它定位意外退出。
pub(crate) fn wisland_log(msg: &str) {
    let path = model::data_dir().join("wisland.log");
    let ts = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    if let Ok(mut f) = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(path)
    {
        let _ = writeln!(f, "[{ts}] [pid {}] {msg}", std::process::id());
    }
}

fn install_panic_logger() {
    let default_hook = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        let location = info
            .location()
            .map(|l| format!("{}:{}:{}", l.file(), l.line(), l.column()))
            .unwrap_or_else(|| "unknown".into());
        let payload = if let Some(s) = info.payload().downcast_ref::<&str>() {
            (*s).to_string()
        } else if let Some(s) = info.payload().downcast_ref::<String>() {
            s.clone()
        } else {
            "non-string panic payload".into()
        };
        let thread = std::thread::current()
            .name()
            .unwrap_or("unnamed")
            .to_string();
        wisland_log(&format!(
            "PANIC thread={thread} location={location} payload={payload}"
        ));
        default_hook(info);
    }));
}

impl App {
    fn handle_action(&mut self, _el: &ActiveEventLoop, act: Action) {
        let Some(st) = &mut self.state else { return };
        match act {
            Action::Nav(page) => {
                st.slider_drag = None;
                st.ui.capture_settings_open = false;
                st.ui.set_page(page);
                if page == ui::Page::Controls {
                    st.controls.refresh();
                    st.ui.autostart = autostart::is_enabled();
                }
                st.wants_redraw = true;
            }
            Action::Screenshot => {
                if !st.ui.pinned {
                    st.ui.begin_collapse();
                    st.ui.lock_hover_until_leave();
                }
                let cfg = st.config.capture.clone();
                let hwnd_raw = st.hwnd.0 as isize;
                let status = st.capture_status.clone();
                capture::set_status(&status, "正在准备截图…");
                st.wants_redraw = true;
                std::thread::spawn(move || capture::run_screenshot(cfg, hwnd_raw, status));
            }
            Action::StitchImages => {
                if !st.ui.pinned {
                    st.ui.begin_collapse();
                    st.ui.lock_hover_until_leave();
                }
                let cfg = st.config.capture.clone();
                let hwnd_raw = st.hwnd.0 as isize;
                let status = st.capture_status.clone();
                capture::set_status(&status, "请选择要拼接的图片…");
                st.wants_redraw = true;
                std::thread::spawn(move || capture::run_stitch(cfg, hwnd_raw, status));
            }
            Action::ScreenRecord => {
                if !st.ui.pinned {
                    st.ui.begin_collapse();
                    st.ui.lock_hover_until_leave();
                }
                let cfg = st.config.capture.clone();
                let status = st.capture_status.clone();
                capture::set_status(&status, "正在准备录制…");
                st.wants_redraw = true;
                std::thread::spawn(move || capture::run_record(cfg, status));
            }
            Action::CaptureSettings => {
                st.ui.capture_settings_open = !st.ui.capture_settings_open;
                if st.ui.capture_settings_open {
                    st.ui.node_menu_open = false;
                    st.ui.capture_cfg = st.config.capture.clone();
                    st.ui.capture_scroll = 0;
                }
                st.wants_redraw = true;
            }
            Action::CaptureSettingsClose => {
                st.ui.capture_settings_open = false;
                st.ui.capture_scroll = 0;
                st.wants_redraw = true;
            }
            Action::CaptureTab(tab) => {
                st.ui.set_capture_tab(tab);
                st.wants_redraw = true;
            }
            Action::CaptureScrollPage(page) => {
                st.ui.capture_scroll_to(page);
                st.wants_redraw = true;
            }
            Action::CaptureShotMode(mode) => {
                st.config.capture.shot_mode = mode;
                sync_capture(st);
            }
            Action::CaptureShotDelay(secs) => {
                st.config.capture.shot_delay_secs = secs;
                sync_capture(st);
            }
            Action::CaptureShotFormat(format) => {
                st.config.capture.shot_format = format;
                sync_capture(st);
            }
            Action::CaptureFilter(filter) => {
                st.config.capture.shot_filter = filter;
                sync_capture(st);
            }
            Action::CaptureFilterStrength(strength) => {
                st.config.capture.shot_filter_strength = strength;
                sync_capture(st);
            }
            Action::CaptureVignette(level) => {
                st.config.capture.shot_vignette = level;
                sync_capture(st);
            }
            Action::CaptureGrain(level) => {
                st.config.capture.shot_grain = level;
                sync_capture(st);
            }
            Action::CaptureToggleCopy => {
                st.config.capture.shot_copy = !st.config.capture.shot_copy;
                sync_capture(st);
            }
            Action::CaptureToggleSave => {
                st.config.capture.shot_save = !st.config.capture.shot_save;
                sync_capture(st);
            }
            Action::CaptureToggleAnnotate => {
                st.config.capture.shot_annotate = !st.config.capture.shot_annotate;
                sync_capture(st);
            }
            Action::CaptureToggleRecSys => {
                st.config.capture.rec_system_audio = !st.config.capture.rec_system_audio;
                sync_capture(st);
            }
            Action::CaptureToggleRecMic => {
                st.config.capture.rec_mic = !st.config.capture.rec_mic;
                sync_capture(st);
            }
            Action::CaptureRecDelay(secs) => {
                st.config.capture.rec_delay_secs = secs;
                sync_capture(st);
            }
            Action::CaptureToggleRecCollect => {
                st.config.capture.rec_collect = !st.config.capture.rec_collect;
                sync_capture(st);
            }
            Action::CapturePickShotDir => {
                if let Some(dir) = capture::pick_folder(st.hwnd.0 as isize, "选择截图保存目录") {
                    st.config.capture.shot_dir = Some(dir.display().to_string());
                    sync_capture(st);
                }
                st.wants_redraw = true;
            }
            Action::CapturePickRecDir => {
                if let Some(dir) = capture::pick_folder(st.hwnd.0 as isize, "选择录制保存目录") {
                    st.config.capture.rec_dir = Some(dir.display().to_string());
                    sync_capture(st);
                }
                st.wants_redraw = true;
            }
            Action::CaptureOpenShotDir => {
                let dir = capture::shot_dir(&st.config.capture);
                if let Err(e) = capture::ensure_and_open(&dir) {
                    capture::set_status(&st.capture_status, e);
                }
                st.wants_redraw = true;
            }
            Action::CaptureOpenRecDir => {
                let dir = capture::rec_dir(&st.config.capture);
                if let Err(e) = capture::ensure_and_open(&dir) {
                    capture::set_status(&st.capture_status, e);
                }
                st.wants_redraw = true;
            }
            Action::CaptureResetDefaults => {
                st.config.capture = model::CaptureConfig::default();
                sync_capture(st);
            }
            Action::ToggleAutostart => {
                let target = !st.ui.autostart;
                if autostart::set_enabled(target) {
                    st.ui.autostart = target;
                    st.wants_redraw = true;
                }
            }
            Action::TogglePin => {
                st.ui.pinned = !st.ui.pinned;
                st.config.pinned = st.ui.pinned;
                st.config.save(&st.data_dir);
                if st.ui.pinned && !st.ui.expanded_target {
                    st.ui.begin_expand(Instant::now());
                }
                if !st.ui.pinned && st.ui.expanded_target {
                    // 让光标离开判定接管；如果光标不在面板内会自然收起
                }
                st.wants_redraw = true;
            }
            Action::CheckUpdate => {
                if !st.ui.update_busy && st.update_rx.is_none() {
                    let (tx, rx) = mpsc::channel();
                    st.update_rx = Some(rx);
                    st.ui.update_busy = true;
                    st.ui.update_status = "正在检查更新…".into();
                    updater::spawn_update(tx);
                    st.wants_redraw = true;
                }
            }
            Action::GoHome => {
                go_home(st);
            }
            Action::SnapEdgeCenter => {
                snap_to_edge_center(st);
            }
            Action::ToggleWeatherFx => {
                st.ui.weather_fx_enabled = !st.ui.weather_fx_enabled;
                st.config.weather_fx = st.ui.weather_fx_enabled;
                st.config.save(&st.data_dir);
                st.wants_redraw = true;
            }
            Action::OpenDataDir => {
                let _ = std::process::Command::new("explorer")
                    .arg(&st.data_dir)
                    .spawn();
            }
            Action::RemoveStash(id) => {
                if st.stash.remove(id) {
                    st.wants_redraw = true;
                }
            }
            Action::ActivateStash(id) => {
                activate_stash(st, id);
            }
            Action::MediaPlayPause => {
                st.media.send(media::MediaCommand::PlayPause);
                st.wants_redraw = true;
            }
            Action::MediaNext => {
                st.media.send(media::MediaCommand::Next);
                st.wants_redraw = true;
            }
            Action::MediaPrev => {
                st.media.send(media::MediaCommand::Prev);
                st.wants_redraw = true;
            }
            Action::SeekZone => {
                // 主页播放卡进度条：几何取自 ui::seek_fraction（home_grid.seek_bar），需扣掉面板沿吸附边的平移量
                let lx = st.cursor_local.map(|c| c.0).unwrap_or(152.0);
                let (dx, _) = st.ui.content_offset();
                let pct = ui::seek_fraction(lx - dx);
                let dur = st.media_snapshot.duration;
                if st.media_snapshot.has_session && dur > 0.05 {
                    st.media.send(media::MediaCommand::Seek(pct * dur));
                    st.wants_redraw = true;
                }
            }
            Action::VolumeSlider | Action::BrightnessSlider => {}
            Action::ToggleWifi => {
                toggle_wifi(st);
            }
            Action::ToggleBt => {
                toggle_bt(st);
            }
            Action::ToggleSysProxy => {
                toggle_sysproxy(st);
            }
            Action::ClashMode(i) => {
                let mode = match i {
                    1 => "global",
                    2 => "direct",
                    _ => "rule",
                };
                st.controls.set_clash_mode(mode);
                sync_controls(st);
                st.wants_redraw = true;
            }
            Action::ClashOpenApp => {
                st.controls.open_clash_app();
            }
            Action::ClashMenuClose => {
                st.ui.close_node_menu();
                st.wants_redraw = true;
            }
            Action::ClashNodeMenu => {
                let total = st.controls_state.clash_nodes.len().min(60);
                let selected = st
                    .controls_state
                    .clash_nodes
                    .iter()
                    .position(|n| *n == st.controls_state.clash_node);
                st.ui.toggle_node_menu(total, selected);
                st.wants_redraw = true;
            }
            Action::ClashPickNode(idx) => {
                if let Some(name) = st.controls_state.clash_nodes.get(idx).cloned() {
                    let group = st.controls_state.clash_group.clone();
                    st.controls.select_clash_node(&group, &name);
                    st.ui.close_node_menu();
                    sync_controls(st);
                    st.wants_redraw = true;
                }
            }
            Action::ClashTestDelay => {
                let node = st.controls_state.clash_node.clone();
                st.controls.test_clash_delay(&node);
                st.ui.close_node_menu();
                sync_controls(st);
                st.wants_redraw = true;
            }
        }
    }

    fn update(&mut self, el: &ActiveEventLoop) {
        let Some(st) = &mut self.state else { return };
        let now_inst = Instant::now();
        let dt = (now_inst - st.last_tick).as_secs_f32().clamp(0.0, 0.05);
        let now_unix = model::now_unix();
        st.last_tick = now_inst;

        // 截图 / 录屏后台线程写回的最近状态
        let cap_status = st
            .capture_status
            .lock()
            .map(|s| s.clone())
            .unwrap_or_default();
        if st.ui.capture_status != cap_status {
            st.ui.capture_status = cap_status;
            st.wants_redraw = true;
        }

        // 设置页更新器事件：进度文案 / 已是最新 / 失败 / 新版本已就位准备退出
        let mut update_restarting = false;
        if let Some(rx) = st.update_rx.take() {
            let mut keep = true;
            loop {
                match rx.try_recv() {
                    Ok(updater::UpdateEvent::Status(text)) => {
                        st.ui.update_busy = true;
                        st.ui.update_status = text;
                        st.wants_redraw = true;
                    }
                    Ok(updater::UpdateEvent::UpToDate(ver)) => {
                        st.ui.update_busy = false;
                        st.ui.update_status = format!("已是最新版本 · {ver}");
                        keep = false;
                        st.wants_redraw = true;
                        break;
                    }
                    Ok(updater::UpdateEvent::Failed(err)) => {
                        st.ui.update_busy = false;
                        let short: String = err.chars().take(42).collect();
                        st.ui.update_status = format!("更新失败：{short}");
                        keep = false;
                        st.wants_redraw = true;
                        break;
                    }
                    Ok(updater::UpdateEvent::Restarting) => {
                        st.ui.update_busy = true;
                        st.ui.update_status = "正在重启新版本…".into();
                        update_restarting = true;
                        keep = false;
                        break;
                    }
                    Err(mpsc::TryRecvError::Empty) => break,
                    Err(mpsc::TryRecvError::Disconnected) => {
                        if st.ui.update_busy {
                            st.ui.update_busy = false;
                            st.ui.update_status = "更新线程意外结束".into();
                            st.wants_redraw = true;
                        }
                        keep = false;
                        break;
                    }
                }
            }
            if keep {
                st.update_rx = Some(rx);
            }
        }
        if update_restarting {
            st.config.save(&st.data_dir);
            st.stash.flush(now_unix);
            wisland_log("退出：更新完成，重启新版本");
            el.exit();
            return;
        }

        // 窗口位置/尺寸同步（外部移动或 DPI 变化）
        if let Some((x, y, w, h)) = platform::window_rect(st.hwnd) {
            if (x, y) != st.window_pos || (w, h) != st.window_size {
                if w > 8 && h > 8 {
                    st.window_pos = (x, y);
                    st.window_size = (w, h);
                    st.scale = w as f32 / WIN_W;
                    st.capture.region.set(x, y, w, h);
                }
            }
        }

        // 贴边吸附：沿边位置 + 法向间隙的欠阻尼弹簧（Q 弹回弹）
        if let Some(mut snap) = st.snap.take() {
            snap.along.step(dt);
            snap.gap.step(dt);
            st.ui.edge = snap.edge;
            st.ui.body_along = snap.along.x;
            st.ui.body_gap = snap.gap.x;
            st.ui.body_free = false;
            // 吸附回弹期间仍视为拖动收尾：避免悬停逻辑抢跑，常驻模式等回弹落定后再展开
            st.ui.drag_hold = true;
            if snap.along.active() || snap.gap.active() {
                st.snap = Some(snap);
            } else {
                st.ui.drag_hold = false;
                let origin = window_along_origin(st.window_pos, snap.edge) as f32;
                let len = screen_along_len(st, snap.edge).max(1.0);
                let global = origin + snap.along.target * st.scale;
                st.config.pos = (global as f64 / len as f64).clamp(0.0, 1.0);
                st.config.edge = snap.edge.as_str().to_string();
                st.config.save(&st.data_dir);
                st.ui.body_along = snap.along.target;
                st.ui.body_gap = 0.0;
                if st.ui.pinned && !st.ui.expanded_target {
                    st.ui.begin_expand(now_inst);
                }
            }
            st.wants_redraw = true;
        }

        // 设置「吸附到这条边中间」：整窗沿吸附边弹簧滑到该边正中（带 Q 弹过冲）
        if let Some(mut anim) = st.center_anim.take() {
            anim.along.step(dt);
            let horiz = anim.edge.horizontal();
            let x = if horiz { anim.along.x.round() as i32 } else { st.window_pos.0 };
            let y = if horiz { st.window_pos.1 } else { anim.along.x.round() as i32 };
            move_window_to(st, x, y);
            st.ui.edge = anim.edge;
            st.ui.body_free = false;
            st.ui.body_gap = 0.0;
            st.ui.drag_hold = true;
            if anim.along.active() {
                st.center_anim = Some(anim);
            } else {
                let fx = if horiz { anim.target_origin } else { st.window_pos.0 };
                let fy = if horiz { st.window_pos.1 } else { anim.target_origin };
                move_window_to(st, fx, fy);
                st.ui.drag_hold = false;
                let actual_global =
                    anim.target_origin as f32 + anim.local_center * st.scale.max(0.25);
                st.config.pos =
                    (actual_global as f64 / anim.screen_len.max(1.0) as f64).clamp(0.0, 1.0);
                st.config.edge = anim.edge.as_str().to_string();
                st.config.save(&st.data_dir);
            }
            st.wants_redraw = true;
        }

        // 拖动本体：按住并移动超过阈值后窗口跟随光标自由移动，松手后吸附到最近边缘
        if let Some(mut drag) = st.window_drag.take() {
            if !platform::left_button_down() {
                st.mouse_down = false;
                finish_window_drag(st, drag);
            } else {
                let (gx, gy) = platform::cursor_pos();
                move_drag_window(st, &mut drag, gx, gy, now_inst);
                st.window_drag = Some(drag);
                st.ui.drag_hold = true;
                st.wants_redraw = true;
            }
        } else if let Some(p) = st.window_press {
            if !st.mouse_down {
                st.window_press = None;
                st.ui.drag_hold = false;
            } else {
                let (gx, gy) = platform::cursor_pos();
                let d2 = (gx - p.gx) as f32 * (gx - p.gx) as f32
                    + (gy - p.gy) as f32 * (gy - p.gy) as f32;
                let thresh = (6.0 * st.scale.max(0.5)).max(4.0);
                if d2 >= thresh * thresh {
                    st.window_press = None;
                    st.snap = None;
                    st.center_anim = None;
                    let was_expanded = st.ui.expanded_target;
                    let (grab_dx, grab_dy) = if was_expanded {
                        // 展开态开始拖动：保持常驻设置不变，先收起为胶囊；胶囊直接以光标为中心跟随
                        st.ui.begin_collapse();
                        (0.0, 0.0)
                    } else {
                        let b = st.ui.island_rect();
                        let bcx = st.window_pos.0 as f32 + b.cx() * st.scale;
                        let bcy = st.window_pos.1 as f32 + b.cy() * st.scale;
                        (bcx - p.gx as f32, bcy - p.gy as f32)
                    };
                    st.ui.begin_body_drag();
                    let mut drag = WindowDrag {
                        grab_dx,
                        grab_dy,
                        last_gx: gx,
                        last_gy: gy,
                        last_t: now_inst,
                        vx: 0.0,
                        vy: 0.0,
                    };
                    move_drag_window(st, &mut drag, gx, gy, now_inst);
                    st.window_drag = Some(drag);
                    st.ui.drag_hold = true;
                    st.wants_redraw = true;
                }
            }
        }

        // 光标位置 → 窗口本地逻辑坐标
        let (gx, gy) = platform::cursor_pos();
        let lx = (gx - st.window_pos.0) as f32 / st.scale.max(0.25);
        let ly = (gy - st.window_pos.1) as f32 / st.scale.max(0.25);
        let cursor = Some((lx, ly));
        st.cursor_local = cursor;

        // 暂存项：按住并拖动超过阈值 → 发起 OLE 拖出
        if let Some(kind) = st.slider_drag {
            if st.mouse_down && st.ui.expanded_target && st.ui.page == ui::Page::Controls {
                apply_slider_value(st, kind, lx);
            } else {
                st.slider_drag = None;
            }
        }
        if let Some((id, sx, sy)) = st.stash_pending {
            if !st.mouse_down {
                st.stash_pending = None;
            } else if ((lx - sx).powi(2) + (ly - sy).powi(2)).sqrt() > 9.0 {
                st.stash_pending = None;
                st.mouse_down = false;
                if let Some(item) = st.stash.items.iter().find(|i| i.id == id).cloned() {
                    let accepted = drag::start_stash_drag(&item);
                    st.last_tick = Instant::now();
                    if accepted && !st.ui.pinned {
                        // 拖出成功后让出约一帧，等系统拖拽图标清掉再收起，避免卡片黏在鼠标上
                        st.drag_out_at = Some(Instant::now() + Duration::from_millis(20));
                    }
                    st.wants_redraw = true;
                    return;
                }
            }
        }
        if let Some(t) = st.drag_out_at {
            if now_inst >= t {
                st.drag_out_at = None;
                st.ui.dismiss_stash_box();
                st.ui.begin_collapse();
                st.wants_redraw = true;
            }
        }

        // 下载快照
        if let Ok(guard) = st.downloads_shared.lock() {
            let sig: String = guard
                .items
                .iter()
                .map(|d| {
                    format!(
                        "{}:{}:{}:{}:{}",
                        d.name,
                        d.received / 1024,
                        d.total,
                        d.active,
                        (d.speed / 1024.0) as u64
                    )
                })
                .collect::<Vec<_>>()
                .join("|");
            if sig != st.dl_sig {
                st.dl_sig = sig;
                st.downloads = guard.items.clone();
                st.wants_redraw = true;
            }
        }

        // 暂存持久化 + 变更检测
        st.stash.tick();
        let stash_sig = st
            .stash
            .items
            .iter()
            .map(|i| format!("{}:{}:{}", i.id, i.kind, i.name))
            .collect::<Vec<_>>()
            .join("|");
        if stash_sig != st.stash_sig {
            st.stash_sig = stash_sig;
            st.wants_redraw = true;
        }

        // 托盘事件
        while let Ok(ev) = MenuEvent::receiver().try_recv() {
            let id = ev.id.0.as_str();
            if id == "quit" {
                st.config.save(&st.data_dir);
                st.stash.flush(now_unix);
                wisland_log("退出：托盘菜单选择退出");
                el.exit();
                return;
            } else if id == "toggle" {
                if st.ui.expanded_target {
                    st.ui.pinned = false;
                    st.config.pinned = false;
                    st.config.save(&st.data_dir);
                    st.ui.begin_collapse();
                } else {
                    st.ui.begin_expand(now_inst);
                }
                st.wants_redraw = true;
            }
        }
        while let Ok(ev) = TrayIconEvent::receiver().try_recv() {
            if let TrayIconEvent::Click {
                button: MouseButton::Left,
                button_state: MouseButtonState::Up,
                ..
            } = ev
            {
                if st.ui.expanded_target {
                    st.ui.pinned = false;
                    st.config.pinned = false;
                    st.config.save(&st.data_dir);
                    st.ui.begin_collapse();
                } else {
                    st.ui.begin_expand(now_inst);
                }
                st.wants_redraw = true;
            }
        }

        // 媒体 / 封面 / 歌词快照同步
        let mut new_snapshot: Option<(media::MediaSnapshot, Option<gfx::CoverData>)> = None;
        if let Ok(g) = st.media.shared.lock() {
            let s = &g.snapshot;
            let sig = format!(
                "{}|{}|{}|{}|{}|{}|{}|{}|{}",
                s.has_session,
                s.title,
                s.artist,
                s.album,
                s.app_name,
                s.playing,
                s.position.to_bits(),
                s.duration.to_bits(),
                g.cover.as_ref().map(|c| c.id).unwrap_or(0)
            );
            if sig != st.media_sig {
                st.media_sig = sig;
                new_snapshot = Some((g.snapshot.clone(), g.cover.clone()));
            }
        }
        if let Some((snap, cov)) = new_snapshot {
            st.media_snapshot = snap;
            st.cover = cov;
            st.wants_redraw = true;
        }
        let lyr_key = if st.media_snapshot.has_session && !st.media_snapshot.title.is_empty() {
            st.media_snapshot.track_key()
        } else {
            String::new()
        };
        let lyr = if lyr_key.is_empty() {
            None
        } else {
            st.lyrics_service.current(&lyr_key)
        };
        let lyrics_changed = match (&lyr, &st.lyrics) {
            (None, None) => false,
            (Some(a), Some(b)) => a.lines != b.lines || a.times != b.times,
            _ => true,
        };
        if lyrics_changed {
            st.lyrics = lyr;
            st.wants_redraw = true;
        }

        // 天气快照：后台线程获取当前区县与天气状态，变化时写入 UI
        let wx = st.weather_service.snapshot();
        if wx.place != st.ui.weather_place
            || wx.desc != st.ui.weather_desc
            || Some(wx.code) != st.ui.weather_code
            || wx.temp_c != st.ui.weather_temp
        {
            st.ui.weather_place = wx.place;
            st.ui.weather_desc = wx.desc;
            st.ui.weather_code = Some(wx.code);
            st.ui.weather_temp = wx.temp_c;
            st.wants_redraw = true;
        }

        // 开发/验收用媒体演示模式：WISLAND_RS_DEMO_MEDIA=1 时注入虚拟歌曲与原创示例歌词
        if demo_media() {
            let start = *DEMO_MEDIA_START.get_or_init(|| now_unix);
            let elapsed = ((now_unix - start) % 150.0).max(0.0);
            st.media_snapshot = media::MediaSnapshot {
                has_session: true,
                app_id: "demo".into(),
                app_name: "网易云音乐".into(),
                title: "晚风信".into(),
                artist: "Wisland Demo".into(),
                album: "Demo".into(),
                playing: true,
                position: 48.0 + elapsed,
                duration: 240.0,
                stamp: now_unix,
                song_id: "wisland-demo-song".into(),
                source: "demo".into(),
                ..Default::default()
            };
            st.cover = Some(demo_cover());
            st.lyrics = Some(demo_lyrics());
        }
        // 播放自动展示音乐歌词视图（旧版 media.auto_show 逻辑）：
        // 开始播放 / 切歌时若在时钟视图则切到音乐；暂停 8 秒后回到原来的时钟视图
        let playing_now = st.media_snapshot.has_session
            && st.media_snapshot.playing
            && !st.media_snapshot.title.trim().is_empty();
        let media_key = format!(
            "{}|{}|{}",
            st.media_snapshot.app_id,
            st.media_snapshot.title,
            st.media_snapshot.artist
        );
        if playing_now && (!st.media_was_playing || media_key != st.media_prev_key) {
            st.compact_back_at = None;
            if st.ui.compact_view == ui::CompactView::Clock {
                st.compact_prev_view = Some(ui::CompactView::Clock);
                st.ui.set_compact_view(ui::CompactView::Music);
                st.wants_redraw = true;
            }
        } else if !playing_now && st.media_was_playing && st.compact_prev_view.is_some() {
            st.compact_back_at = Some(now_inst + Duration::from_secs(8));
        }
        if let Some(t) = st.compact_back_at {
            if now_inst >= t {
                st.compact_back_at = None;
                if st.ui.compact_view == ui::CompactView::Music {
                    if let Some(prev) = st.compact_prev_view.take() {
                        st.ui.set_compact_view(prev);
                        st.wants_redraw = true;
                    }
                } else {
                    st.compact_prev_view = None;
                }
            }
        }
        st.media_was_playing = playing_now;
        st.media_prev_key = media_key;

        let music_anim = st
            .ui
            .music_animating(now_unix, st.media_snapshot.playing);
        if music_anim {
            st.wants_redraw = true;
        }

        // 系统控制状态（音量 / 亮度 / 无线）版本变化 → 同步快照并重绘
        let cver = st.controls.version();
        if cver != st.controls_ver {
            sync_controls(st);
            st.wants_redraw = true;
        }

        // 微信新消息：后台只读库轮询 → 收起态消息预览
        if st.demo_wechat {
            if std::env::var("WISLAND_RS_DEMO_MULTI")
                .map(|v| v == "1")
                .unwrap_or(false)
            {
                if let Ok(mut g) = st.wechat.shared.lock() {
                    g.multi_instance = true;
                }
            }
        }
        if st.demo_wechat
            && !st.demo_wechat_sent
            && now_inst.duration_since(st.demo_wechat_at).as_secs_f32() >= 0.8
        {
            st.demo_wechat_sent = true;
            let ev = wechat::WeChatMessage {
                kind: "wechat".into(),
                name: "微信".into(),
                source: "wechat_db".into(),
                time: now_unix,
                sender: "数字孪生八班通知群".into(),
                chat: "数字孪生八班通知群".into(),
                sender_name: "陈老师".into(),
                text: "下午三点在实训楼四楼集合，带好笔记本和工位卡。".into(),
                is_group: true,
                unread: 3,
                delta: 3,
                account_id: "wxid_demo".into(),
                account_name: "演示账号".into(),
            };
            if let Ok(mut g) = st.wechat.shared.lock() {
                g.unread = 3;
                g.seq += 1;
                g.pending.push(ev);
            }
        }
        let (pending_msgs, unread_now, multi_wechat) = {
            if let Ok(mut g) = st.wechat.shared.lock() {
                (std::mem::take(&mut g.pending), g.unread, g.multi_instance)
            } else {
                (Vec::new(), st.ui.unread_wechat, st.ui.multi_wechat)
            }
        };
        if multi_wechat != st.ui.multi_wechat {
            st.ui.multi_wechat = multi_wechat;
            st.wants_redraw = true;
        }
        for ev in pending_msgs {
            st.ui.on_wechat_message(ev, now_inst);
            st.wants_redraw = true;
        }
        if unread_now != st.ui.unread_wechat {
            st.ui.unread_wechat = unread_now;
            st.wants_redraw = true;
        }

        // UI 逻辑步进
        let was_animating = st.ui.animating();
        let msg_before = st.ui.msg_preview_active();
        st.ui.tick(
            dt,
            now_inst,
            cursor,
            &st.downloads,
            st.stash.items.len(),
            &st.media_snapshot,
            st.lyrics.as_ref(),
            now_unix,
            &st.controls_state,
        );
        if st.ui.animating() || was_animating || msg_before != st.ui.msg_preview_active() {
            st.wants_redraw = true;
        }
        // 收起态连续呼吸：平滑吸气/屏息/呼气过程每一帧都要重绘，60fps 丝滑形变
        if st.ui.breath_active() {
            st.wants_redraw = true;
        }

        // 点击穿透：光标在灵动岛交互区外时穿透给桌面
        let interactive = match cursor {
            Some((x, y)) => st.ui.interactive_rect().contains(x, y),
            None => false,
        };
        let should_through = !interactive
            && !st.mouse_down
            && st.window_drag.is_none()
            && st.window_press.is_none()
            && st.snap.is_none()
            && st.center_anim.is_none();
        if should_through != st.click_through {
            platform::set_click_through(st.hwnd, should_through);
            st.click_through = should_through;
        }

        // 置顶看门狗（约 1.5s 一次）
        if now_inst.duration_since(st.last_topmost) >= Duration::from_millis(1500) {
            st.last_topmost = now_inst;
            platform::keep_topmost(st.hwnd);
        }

        // 保活重绘：锁屏、休眠唤醒、分辨率/DPI 变化或显卡驱动恢复后，
        // 分层窗口可能丢失已提交的画面；空闲时也定期重新渲染并提交一次。
        if now_inst.duration_since(st.last_repaint) >= Duration::from_secs(8) {
            st.last_repaint = now_inst;
            st.wants_redraw = true;
        }

        // 背景采样节奏：展开动画/拖拽/光标靠近时提速，其余空闲降到低频
        let near_island = match cursor {
            Some((x, y)) => st.ui.interactive_rect().inflate(70.0).contains(x, y),
            None => false,
        };
        let urgent = st.ui.animating()
            || st.ui.drag_hover
            || st.ui.box_open.active()
            || st.ui.msg_preview_active()
            || st.snap.is_some()
            || st.center_anim.is_some()
            || st.window_drag.is_some();
        let cap_ms: u64 = 2000;
        if st.capture_interval_ms != cap_ms {
            st.capture_interval_ms = cap_ms;
            st.capture.set_interval(cap_ms);
        }

        // 新的背景捕获帧
        if let Ok(guard) = st.capture.latest.lock() {
            if let Some(frame) = guard.as_ref() {
                if frame.seq != st.backdrop_seq {
                    st.backdrop_seq = frame.seq;
                    st.lum = frame.lum;
                    st.lums = frame.lums;
                    st.pending_backdrop = Some(frame.clone());
                    st.wants_redraw = true;
                }
            }
        }

        // 时间分钟变化、光标移动、下载进度、暂存动画提示 → 重绘
        let (hh, mm, _, _, _) = ui::local_time_parts();
        let clock_key = format!("{:02}:{:02}", hh, mm);
        if clock_key != st.clock_key {
            st.clock_key = clock_key;
            st.wants_redraw = true;
        }
        if cursor != st.last_cursor_local {
            st.last_cursor_local = cursor;
            st.wants_redraw = true;
        }
        if st.downloads.iter().any(|d| d.active) {
            st.wants_redraw = true;
        }
        if st.ui.weather_fx_animating() {
            st.wants_redraw = true;
        }
        if st.ui.drag_hover || st.ui.box_open.active() || st.drag_out_at.is_some() {
            st.wants_redraw = true;
        }
        if st
            .ui
            .stash_tease_until
            .map(|t| t > now_inst)
            .unwrap_or(false)
        {
            st.wants_redraw = true;
        }

        // 下一次唤醒间隔：动画 60fps，空闲 30Hz 轮询光标
        let delay = if st.ui.animating()
            || st
                .ui
                .music_animating(now_unix, st.media_snapshot.playing)
            || st.ui.weather_fx_animating()
            || st.ui.breath_active()
            || st.drag_out_at.is_some()
            || st.snap.is_some()
            || st.center_anim.is_some()
            || st.window_press.is_some()
            || st.window_drag.is_some()
        {
            Duration::from_millis(16)
        } else {
            Duration::from_millis(30)
        };
        el.set_control_flow(ControlFlow::WaitUntil(Instant::now() + delay));

        if st.wants_redraw {
            st.wants_redraw = false;
            st.render();
        }
    }

    fn handle_mouse_press(&mut self, el: &ActiveEventLoop) {
        let Some(st) = &mut self.state else { return };
        // 刷新一次光标本地坐标
        let (gx, gy) = platform::cursor_pos();
        let lx = (gx - st.window_pos.0) as f32 / st.scale.max(0.25);
        let ly = (gy - st.window_pos.1) as f32 / st.scale.max(0.25);
        st.cursor_local = Some((lx, ly));
        st.mouse_down = true;
        // 节点选择浮层打开时：菜单项照常命中，其余点击只负责关闭浮层
        if st.ui.node_menu_visible() {
            if let Some(act) = st.ui.hit_test(lx, ly) {
                match act {
                    Action::ClashPickNode(_) | Action::ClashTestDelay | Action::ClashMenuClose => {
                        self.handle_action(el, act);
                    }
                    Action::Nav(_) => {
                        // 底部 Tab 栏在面板内始终可见：单击直接切 Tab 并收起节点选择面板
                        st.ui.close_node_menu();
                        self.handle_action(el, act);
                    }
                    _ => {
                        st.ui.close_node_menu();
                        st.wants_redraw = true;
                    }
                }
            } else {
                st.ui.close_node_menu();
                st.wants_redraw = true;
            }
            return;
        }
        if st.ui.expanded_target {
            if let Some(act) = st.ui.hit_test(lx, ly) {
                match act {
                    Action::ActivateStash(id) => {
                        // 先记录按下，移动超过阈值则拖出，松手未移动则点击打开 / 复制
                        st.stash_pending = Some((id, lx, ly));
                        st.wants_redraw = true;
                    }
                    Action::VolumeSlider => {
                        let (vr, _) = st.ui.control_slider_rects();
                        if lx - vr.x < vr.h * 0.9 {
                            st.controls.toggle_mute();
                            sync_controls(st);
                        } else {
                            st.slider_drag = Some(SliderDrag::Volume);
                            apply_slider_value(st, SliderDrag::Volume, lx);
                        }
                        st.wants_redraw = true;
                    }
                    Action::BrightnessSlider => {
                        let (_, br) = st.ui.control_slider_rects();
                        if lx - br.x >= br.h * 0.9 && st.controls_state.brightness.is_some() {
                            st.slider_drag = Some(SliderDrag::Brightness);
                            apply_slider_value(st, SliderDrag::Brightness, lx);
                        }
                    }
                    other => self.handle_action(el, other),
                }
            } else if st.ui.interactive_rect().contains(lx, ly) {
                // 面板空白处按下并拖动：收起为胶囊后跟随光标移动，松手吸附到最近边缘
                st.window_press = Some(WindowPress { gx, gy, open_msg: false });
                st.ui.drag_hold = true;
                st.wants_redraw = true;
            }
        } else if let Some(act) = st.ui.hit_test(lx, ly) {
            // 收起态暂存小箱子中的条目：同样支持按住拖出 / 点击打开
            match act {
                Action::ActivateStash(id) => {
                    st.stash_pending = Some((id, lx, ly));
                    st.wants_redraw = true;
                }
                Action::MediaPlayPause => {
                    // 收起态音乐胶囊右侧的播放 / 暂停键可直接点击，不触发面板展开
                    self.handle_action(el, act);
                }
                _ => {}
            }
        } else if st.ui.body_rect().inflate(10.0).contains(lx, ly)
            || st
                .ui
                .split_clock_rect(st.ui.body_rect())
                .map(|r| r.inflate(4.0).contains(lx, ly))
                .unwrap_or(false)
        {
            // 收起态胶囊：按下先记为待定拖动，松手未移动才算点击（展开或打开微信）
            st.window_press = Some(WindowPress {
                gx,
                gy,
                open_msg: st.ui.msg_clickable(lx, ly, &st.downloads),
            });
            st.ui.drag_hold = true;
            st.wants_redraw = true;
        }
    }
}

fn screen_along_len(st: &State, edge: Edge) -> f32 {
    if edge.horizontal() {
        st.screen_w.max(1) as f32
    } else {
        st.screen_h.max(1) as f32
    }
}

fn window_along_origin(pos: (i32, i32), edge: Edge) -> i32 {
    if edge.horizontal() { pos.0 } else { pos.1 }
}

/// 给定本体在屏幕沿边方向上的全局中心坐标，计算贴边时窗口应放的左上角。
fn anchored_origin(
    edge: Edge,
    along_global_px: f32,
    screen_w: i32,
    screen_h: i32,
    win_w: i32,
    win_h: i32,
) -> (i32, i32) {
    let max_x = (screen_w - win_w).max(0);
    let max_y = (screen_h - win_h).max(0);
    let c = along_global_px.round() as i32;
    match edge {
        Edge::Top => ((c - win_w / 2).clamp(0, max_x), 0),
        Edge::Bottom => ((c - win_w / 2).clamp(0, max_x), max_y),
        Edge::Left => (0, (c - win_h / 2).clamp(0, max_y)),
        Edge::Right => (max_x, (c - win_h / 2).clamp(0, max_y)),
    }
}

/// 收起态胶囊（含当前车票存根）在窗口画布内沿吸附边允许的中点范围（避免整体被窗口裁掉）。
fn compact_along_range(st: &State, edge: Edge) -> (f32, f32) {
    let stub = st.ui.island_stub_extent();
    let (half, win_len) = if edge.horizontal() {
        (((st.ui.compact_w + stub) * 0.5).max(1.0), WIN_W)
    } else {
        (((st.ui.compact_h + stub) * 0.5).max(1.0), WIN_H)
    };
    let lo = half + 3.0;
    let hi = (win_len - half - 3.0).max(lo);
    (lo, hi)
}

fn move_drag_window(st: &mut State, drag: &mut WindowDrag, gx: i32, gy: i32, now: Instant) {
    let scale = st.scale.max(0.25);
    let dt = now.duration_since(drag.last_t).as_secs_f32();
    if dt > 0.001 {
        let ivx = (gx - drag.last_gx) as f32 / dt;
        let ivy = (gy - drag.last_gy) as f32 / dt;
        drag.vx = (drag.vx * 0.45 + ivx.clamp(-4500.0, 4500.0) * 0.55).clamp(-4500.0, 4500.0);
        drag.vy = (drag.vy * 0.45 + ivy.clamp(-4500.0, 4500.0) * 0.55).clamp(-4500.0, 4500.0);
        drag.last_gx = gx;
        drag.last_gy = gy;
        drag.last_t = now;
    }
    // 拖动时让整座灵动岛（主岛 + 车票存根）完整留在屏幕内，拖动中点取视觉总外框中点
    let ir = st.ui.island_rect();
    let stub = st.ui.island_stub_extent();
    let compact_visual_w = st.ui.compact_w + if st.ui.edge.horizontal() { stub } else { 0.0 };
    let compact_visual_h = st.ui.compact_h + if st.ui.edge.horizontal() { 0.0 } else { stub };
    let half_w = ((ir.w * 0.5).min(compact_visual_w * 0.5).max(1.0) * scale)
        .min(st.screen_w as f32 * 0.5);
    let half_h = ((ir.h * 0.5).min(compact_visual_h * 0.5).max(1.0) * scale)
        .min(st.screen_h as f32 * 0.5);
    let target_cx = (gx as f32 + drag.grab_dx).clamp(half_w, (st.screen_w as f32 - half_w).max(half_w));
    let target_cy = (gy as f32 + drag.grab_dy).clamp(half_h, (st.screen_h as f32 - half_h).max(half_h));
    let max_x = (st.screen_w - st.window_size.0).max(0);
    let max_y = (st.screen_h - st.window_size.1).max(0);
    let nx = ((target_cx - st.window_size.0 as f32 * 0.5).round() as i32).clamp(0, max_x);
    let ny = ((target_cy - st.window_size.1 as f32 * 0.5).round() as i32).clamp(0, max_y);
    move_window_to(st, nx, ny);
    st.ui.body_free = true;
    st.ui.body_gap = 0.0;
    st.ui.body_free_center = ((target_cx - nx as f32) / scale, (target_cy - ny as f32) / scale);
}

fn finish_window_drag(st: &mut State, drag: WindowDrag) {
    st.window_drag = None;
    st.window_press = None;
    st.ui.drag_hold = true;
    let scale = st.scale.max(0.25);
    let r = st.ui.island_rect();
    let left = st.window_pos.0 as f32 + r.x * scale;
    let top = st.window_pos.1 as f32 + r.y * scale;
    let right = left + r.w * scale;
    let bottom = top + r.h * scale;
    let g_top = (top / scale).max(0.0);
    let g_bottom = ((st.screen_h as f32 - bottom) / scale).max(0.0);
    let g_left = (left / scale).max(0.0);
    let g_right = ((st.screen_w as f32 - right) / scale).max(0.0);
    let gaps = [g_top, g_bottom, g_left, g_right];
    let edges = [Edge::Top, Edge::Bottom, Edge::Left, Edge::Right];
    let weights = [1.0, 1.0, 1.35, 1.35];
    let mut best = 0usize;
    let mut best_score = f32::MAX;
    for i in 0..4 {
        let s = gaps[i] * weights[i];
        if s < best_score {
            best_score = s;
            best = i;
        }
    }
    let edge = edges[best];
    let along_global = if edge.horizontal() {
        left + r.w * scale * 0.5
    } else {
        top + r.h * scale * 0.5
    };
    let origin = anchored_origin(
        edge,
        along_global,
        st.screen_w,
        st.screen_h,
        st.window_size.0,
        st.window_size.1,
    );
    move_window_to(st, origin.0, origin.1);
    let origin_along = window_along_origin(st.window_pos, edge) as f32;
    let raw = (along_global - origin_along) / scale;
    let (lo, hi) = compact_along_range(st, edge);
    let target = raw.clamp(lo, hi);

    let mut along = Spring::new(raw, 240.0, 0.74);
    along.v = match edge {
        Edge::Top | Edge::Bottom => drag.vx / scale,
        Edge::Left | Edge::Right => drag.vy / scale,
    }
    .clamp(-3000.0, 3000.0)
        * 0.6;
    along.to(target, 240.0, 0.74);

    let gap0 = gaps[best].max(-4.0);
    let mut gap = Spring::new(gap0, 300.0, 0.38);
    let v_toward = match edge {
        Edge::Top => -drag.vy,
        Edge::Bottom => drag.vy,
        Edge::Left => -drag.vx,
        Edge::Right => drag.vx,
    } / scale;
    gap.v = (-v_toward).clamp(-3000.0, 3000.0) * 0.55;
    gap.to(0.0, 300.0, 0.38);

    st.ui.edge = edge;
    st.ui.body_free = false;
    st.ui.body_along = raw;
    st.ui.body_gap = gap0;
    st.ui.lock_hover_until_leave();
    st.snap = Some(SnapAnim { edge, along, gap });
    st.wants_redraw = true;
}

fn screen_along_max_origin(st: &State, edge: Edge) -> i32 {
    if edge.horizontal() {
        (st.screen_w - st.window_size.0).max(0)
    } else {
        (st.screen_h - st.window_size.1).max(0)
    }
}

/// 把灵动岛沿当前吸附边平滑滑到这条边的正中间：以整座灵动岛（主岛 + 车票存根）的
/// 视觉中点对齐屏幕中点；移动整个窗口，结束后把新的 pos 写回配置（不改动「回原点」的 home_pos/home_edge）。
fn snap_to_edge_center(st: &mut State) {
    let edge = st.ui.edge;
    let scale = st.scale.max(0.25);
    let ir = st.ui.island_rect();
    let local_center = if edge.horizontal() { ir.cx() } else { ir.cy() };
    let len = screen_along_len(st, edge).max(1.0);
    let target_global = len * 0.5;
    let max_origin = screen_along_max_origin(st, edge);
    let target_origin =
        ((target_global - local_center * scale).round() as i32).clamp(0, max_origin);
    let cur_origin = window_along_origin(st.window_pos, edge);

    st.window_press = None;
    st.window_drag = None;
    st.snap = None;
    st.center_anim = None;
    st.ui.dismiss_stash_box();
    st.ui.close_node_menu();
    st.ui.edge = edge;
    st.ui.body_free = false;
    st.ui.body_gap = 0.0;
    st.ui.drag_hold = true;
    st.ui.lock_hover_until_leave();
    st.wants_redraw = true;

    if (cur_origin - target_origin).abs() <= 1 {
        // 已经在正中间：直接落定并保存
        st.ui.drag_hold = false;
        let actual_global = target_origin as f32 + local_center * scale;
        st.config.pos = (actual_global as f64 / len as f64).clamp(0.0, 1.0);
        st.config.edge = edge.as_str().to_string();
        st.config.save(&st.data_dir);
        return;
    }

    let mut along = Spring::new(cur_origin as f32, 220.0, 0.70);
    along.to(target_origin as f32, 220.0, 0.70);
    st.center_anim = Some(CenterSnap {
        edge,
        local_center,
        screen_len: len,
        along,
        target_origin,
    });
}

fn go_home(st: &mut State) {
    st.center_anim = None;
    if st.ui.pinned {
        st.ui.pinned = false;
        st.config.pinned = false;
    }
    st.ui.dismiss_stash_box();
    st.ui.begin_collapse();
    st.window_press = None;
    st.window_drag = None;
    st.ui.drag_hold = false;
    let scale = st.scale.max(0.25);
    let home_frac = st.config.home_pos.unwrap_or(st.config.pos).clamp(0.0, 1.0) as f32;
    let home_edge = Edge::parse(st.config.home_edge.as_deref().unwrap_or("bottom"));
    let len = screen_along_len(st, home_edge).max(1.0);
    let home_global = home_frac * len;
    let same_edge = st.ui.edge == home_edge
        && !st.ui.body_free
        && st.snap.is_none()
        && st.window_drag.is_none();
    // 同一吸附边：窗口立即以原点为中心摆好，胶囊从当前位置沿边弹簧滑回原点
    // 不同吸附边：窗口直接定位到原点边，胶囊直接出现（旧版同款行为）
    let start_global = if same_edge {
        let ir = st.ui.island_rect();
        let local_center = if home_edge.horizontal() { ir.cx() } else { ir.cy() };
        window_along_origin(st.window_pos, home_edge) as f32 + local_center * scale
    } else {
        home_global
    };
    let origin = anchored_origin(
        home_edge,
        home_global,
        st.screen_w,
        st.screen_h,
        st.window_size.0,
        st.window_size.1,
    );
    move_window_to(st, origin.0, origin.1);
    let origin_along = window_along_origin(st.window_pos, home_edge) as f32;
    let (lo, hi) = compact_along_range(st, home_edge);
    let raw = ((start_global - origin_along) / scale).clamp(lo, hi);
    let target = ((home_global - origin_along) / scale).clamp(lo, hi);
    st.ui.edge = home_edge;
    st.ui.body_free = false;
    st.ui.body_gap = 0.0;
    st.ui.drag_hold = false;
    if same_edge && (raw - target).abs() > 0.5 {
        let mut along = Spring::new(raw, 240.0, 0.74);
        along.to(target, 240.0, 0.74);
        let mut gap = Spring::new(0.0, 300.0, 0.38);
        gap.to(0.0, 300.0, 0.38);
        st.ui.body_along = raw;
        st.snap = Some(SnapAnim {
            edge: home_edge,
            along,
            gap,
        });
    } else {
        st.snap = None;
        st.ui.body_along = target;
        let actual_global = origin_along + target * scale;
        st.config.pos = (actual_global as f64 / len as f64).clamp(0.0, 1.0);
        st.config.edge = home_edge.as_str().to_string();
        st.config.save(&st.data_dir);
    }
    st.ui.lock_hover_until_leave();
    st.wants_redraw = true;
}

fn move_window_to(st: &mut State, x: i32, y: i32) {
    if (x, y) == st.window_pos {
        return;
    }
    platform::move_window(st.hwnd, x, y);
    st.window_pos = (x, y);
    st.capture
        .region
        .set(x, y, st.window_size.0, st.window_size.1);
}

fn sync_controls(st: &mut State) {
    st.controls_state = st.controls.snapshot();
    st.controls_ver = st.controls.version();
}

/// 捕获设置变更：规整字段，同步给界面并写回 config.json。
fn sync_capture(st: &mut State) {
    st.config.capture.normalize();
    st.ui.capture_cfg = st.config.capture.clone();
    st.config.save(&st.data_dir);
    st.wants_redraw = true;
}

fn apply_slider_value(st: &mut State, kind: SliderDrag, lx: f32) {
    let (vol_r, bri_r) = st.ui.control_slider_rects();
    match kind {
        SliderDrag::Volume => {
            let v = ((lx - vol_r.x) / vol_r.w.max(1.0)).clamp(0.0, 1.0);
            let changed = (v - st.controls_state.volume).abs() > 0.002;
            if !changed && !st.controls_state.muted {
                return;
            }
            let was_muted = st.controls_state.muted;
            st.controls.set_volume(v);
            // 调大音量时顺便取消静音，避免滑块动了却没有声音
            if v > 0.001 && was_muted {
                st.controls.set_muted(false);
            }
            sync_controls(st);
            st.wants_redraw = true;
        }
        SliderDrag::Brightness => {
            if st.controls_state.brightness.is_none() {
                return;
            }
            let v = ((lx - bri_r.x) / bri_r.w.max(1.0)).clamp(0.0, 1.0);
            if let Some(cur) = st.controls_state.brightness {
                if (v - cur).abs() <= 0.002 {
                    return;
                }
            }
            st.controls.set_brightness(v);
            sync_controls(st);
            st.wants_redraw = true;
        }
    }
}

fn toggle_wifi(st: &mut State) {
    if st.controls_state.wifi_available {
        st.controls.toggle_wifi();
        sync_controls(st);
        st.wants_redraw = true;
    } else {
        controls::open_settings("network-wifi");
        if st.ui.pinned {
            st.ui.pinned = false;
            st.config.pinned = false;
            st.config.save(&st.data_dir);
        }
        st.ui.begin_collapse();
        st.wants_redraw = true;
    }
}

fn toggle_bt(st: &mut State) {
    if st.controls_state.bt_available {
        st.controls.toggle_bt();
        sync_controls(st);
        st.wants_redraw = true;
    } else {
        controls::open_settings("bluetooth");
        if st.ui.pinned {
            st.ui.pinned = false;
            st.config.pinned = false;
            st.config.save(&st.data_dir);
        }
        st.ui.begin_collapse();
        st.wants_redraw = true;
    }
}

fn toggle_sysproxy(st: &mut State) {
    // 只有 Clash/mihomo 正在运行，或系统代理当前开着（允许关闭）时才响应
    if st.controls_state.clash_running || st.controls_state.sysproxy_on {
        st.controls.toggle_sysproxy();
        sync_controls(st);
        st.wants_redraw = true;
    }
}

fn activate_stash(st: &mut State, id: u64) {
    if let Some(item) = st.stash.items.iter().find(|i| i.id == id).cloned() {
        if item.kind == "file" {
            let p = PathBuf::from(&item.path);
            if p.exists() {
                if item.is_dir {
                    let _ = std::process::Command::new("explorer").arg(&p).spawn();
                } else {
                    let _ = std::process::Command::new("explorer")
                        .arg(format!("/select,{}", p.display()))
                        .spawn();
                }
            }
        } else if !item.text.is_empty() {
            copy_to_clipboard(&item.text);
        }
    }
    st.stash_pending = None;
    st.wants_redraw = true;
}

impl State {
    fn render(&mut self) {
        let t0 = Instant::now();
        let now_unix = model::now_unix();
        let scene: Scene = self.ui.build_scene(
            now_unix,
            &self.downloads,
            &self.stash.items,
            self.lum,
            &self.lums,
            self.scale,
            &self.media_snapshot,
            self.lyrics.as_ref(),
            self.cover.as_ref(),
            &self.controls_state,
        );
        let _ = self.pending_backdrop.take();
        let bg = None;
        let mut render_ms = 0.0f32;
        let t1 = Instant::now();
        match self.renderer.render(&scene, bg.as_ref()) {
            Ok(out) => {
                render_ms = t1.elapsed().as_secs_f32() * 1000.0;
                platform::present_layered(self.hwnd, out.width, out.height, &out.pixels);
            }
            Err(e) => eprintln!("[render] {e}"),
        }
        if perf_enabled() {
            static PERF_START: std::sync::OnceLock<Instant> = std::sync::OnceLock::new();
            let since = PERF_START.get_or_init(Instant::now).elapsed().as_millis();
            eprintln!(
                "[perf] ts={since}ms gpu_readback={:.2}ms present_total={:.2}ms anim={}",
                render_ms,
                t0.elapsed().as_secs_f32() * 1000.0,
                self.ui.animating()
            );
        }
    }
}

fn perf_enabled() -> bool {
    static PERF: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *PERF.get_or_init(|| std::env::var_os("WISLAND_RS_PERF").is_some())
}

fn demo_media() -> bool {
    static DEMO: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *DEMO.get_or_init(|| std::env::var_os("WISLAND_RS_DEMO_MEDIA").is_some())
}

static DEMO_MEDIA_START: std::sync::OnceLock<f64> = std::sync::OnceLock::new();

fn demo_cover() -> gfx::CoverData {
    static COVER: std::sync::OnceLock<gfx::CoverData> = std::sync::OnceLock::new();
    COVER
        .get_or_init(|| {
            let n = 160u32;
            let mut rgba = Vec::with_capacity((n * n * 4) as usize);
            for y in 0..n {
                for x in 0..n {
                    let fx = x as f32 / n as f32;
                    let fy = y as f32 / n as f32;
                    let r = 58.0 + 74.0 * fy + 38.0 * (fx * 5.2).sin();
                    let g = 96.0 + 60.0 * (1.0 - fy) + 26.0 * (fx * 4.1 + 0.8).sin();
                    let b = 186.0 + 42.0 * fx - 34.0 * fy;
                    // 中央圆形柔光
                    let dx = fx - 0.5;
                    let dy = fy - 0.46;
                    let d = (dx * dx + dy * dy).sqrt();
                    let halo = ((0.30 - d) * 3.8).clamp(0.0, 1.0);
                    rgba.push((r + halo * 60.0).clamp(0.0, 255.0) as u8);
                    rgba.push((g + halo * 48.0).clamp(0.0, 255.0) as u8);
                    rgba.push((b + halo * 34.0).clamp(0.0, 255.0) as u8);
                    rgba.push(255);
                }
            }
            gfx::CoverData {
                id: 990001,
                w: n,
                h: n,
                rgba: Arc::new(rgba),
                glow: [132, 158, 255],
            }
        })
        .clone()
}

fn demo_lyrics() -> lyrics::Lyrics {
    static LYR: std::sync::OnceLock<lyrics::Lyrics> = std::sync::OnceLock::new();
    LYR.get_or_init(|| {
        let lines = vec![
            (0.0, "晚风把云吹成了海".to_string()),
            (10.0, "路灯把影子拉得很长".to_string()),
            (20.0, "我把没说完的话折成纸船".to_string()),
            (30.0, "顺着夜色慢慢漂向远方".to_string()),
            (40.0, "窗台的月光轻轻落在指尖".to_string()),
            (50.0, "沿着没有尽头的街道慢慢走过整个夏天直到星光落下来把沿途的风声和霓虹都写进没有寄出的信里".to_string()),
            (62.0, "沿途的霓虹都在为我作伴".to_string()),
            (72.0, "等风再起时 就把想念寄给你".to_string()),
            (82.0, "晚风把云吹成了海".to_string()),
            (92.0, "路灯把影子拉得很长".to_string()),
            (102.0, "我把没说完的话折成纸船".to_string()),
            (112.0, "顺着夜色慢慢漂向远方".to_string()),
        ];
        let trans = vec![
            (40.0, "Moonlight rests softly on my fingertips".to_string()),
            (50.0, "Walking down the endless street through summer until the stars fall".to_string()),
        ];
        lyrics::Lyrics::new(lines, trans).expect("demo lyrics")
    })
    .clone()
}

impl ApplicationHandler for App {
    fn resumed(&mut self, el: &ActiveEventLoop) {
        if self.state.is_some() {
            return;
        }
        // 初始化 OLE（拖出与接收文件拖放都依赖 STA）
        unsafe {
            let _ = windows::Win32::System::Ole::OleInitialize(None);
        }
        updater::cleanup_old_exe();
        let dir = model::data_dir();
        let config = Config::load(&dir);
        let stash = Stash::load(&dir);

        // 屏幕尺寸（物理像素）
        let monitor = el.primary_monitor().or_else(|| el.available_monitors().next());
        let (sw, sh, scale) = match monitor {
            Some(m) => {
                let size = m.size();
                let sc = m.scale_factor() as f32;
                (size.width as i32, size.height as i32, sc)
            }
            None => (1920, 1080, 1.0),
        };
        let win_w = (WIN_W * scale).round() as i32;
        let win_h = (WIN_H * scale).round() as i32;
        let edge = Edge::parse(&config.edge);
        let along_len = if edge.horizontal() { sw as f32 } else { sh as f32 };
        let along_global = config.pos.clamp(0.0, 1.0) as f32 * along_len;
        let (wx, wy) = anchored_origin(edge, along_global, sw, sh, win_w, win_h);

        let attrs = Window::default_attributes()
            .with_title("Wisland")
            .with_decorations(false)
            .with_transparent(true)
            .with_resizable(false)
            .with_window_level(WindowLevel::AlwaysOnTop)
            .with_skip_taskbar(true)
            .with_inner_size(PhysicalSize::new(win_w.max(1) as u32, win_h.max(1) as u32))
            .with_position(PhysicalPosition::new(wx, wy));

        let window = match el.create_window(attrs) {
            Ok(w) => Arc::new(w),
            Err(e) => {
                eprintln!("[wisland] 创建窗口失败: {e}");
                el.exit();
                return;
            }
        };

        // 取 HWND
        let hwnd = {
            use winit::raw_window_handle::{HasWindowHandle, RawWindowHandle};
            match window.window_handle() {
                Ok(h) => match h.as_raw() {
                    RawWindowHandle::Win32(w) => platform::raw_hwnd(w.hwnd.get() as isize),
                    _ => {
                        eprintln!("[wisland] 非 Win32 窗口句柄");
                        el.exit();
                        return;
                    }
                },
                Err(e) => {
                    eprintln!("[wisland] 获取窗口句柄失败: {e}");
                    el.exit();
                    return;
                }
            }
        };

        platform::enable_layered(hwnd);
        eprintln!(
            "[wisland] hwnd={:x} pos=({wx},{wy}) size=({win_w},{win_h})",
            hwnd.0 as usize
        );

        let renderer = match pollster::block_on(Renderer::new(window.clone(), el)) {
            Ok(r) => r,
            Err(e) => {
                eprintln!("[wisland] 渲染器初始化失败: {e}");
                el.exit();
                return;
            }
        };

        let downloads_shared = Arc::new(Mutex::new(Downloads::default()));
        let monitor = DownloadMonitor::start(downloads_shared.clone());
        let capture = platform::BackdropCapture::start(hwnd, wx, wy, win_w, win_h);

        // 系统托盘
        let tray = build_tray();

        // 初始隐藏外部置顶干扰 & 应用点击穿透
        platform::keep_topmost(hwnd);

        let mut ui = Ui::new(config.pinned);
        ui.autostart = autostart::is_enabled();
        ui.weather_fx_enabled = config.weather_fx;
        ui.capture_cfg = config.capture.clone();
        ui.edge = edge;
        {
            let origin_along = window_along_origin((wx, wy), edge) as f32;
            let raw = (along_global - origin_along) / scale.max(0.25);
            let half = if edge.horizontal() {
                (ui.compact_w * 0.5).max(1.0)
            } else {
                ui.compact_h * 0.5
            };
            let win_len = if edge.horizontal() { WIN_W } else { WIN_H };
            let lo = half + 2.0;
            let hi = (win_len - half - 2.0).max(lo);
            ui.body_along = raw.clamp(lo, hi);
        }
        let (hh, mm, _, _, _) = ui::local_time_parts();
        let media = media::MediaHandle::start();
        let lyrics_service = lyrics::LyricsService::start(media.shared.clone(), true);
        // 只有显式开启 weather_manual 才使用固定坐标/地名；默认自动跟随当前位置
        let (w_lat, w_lon, w_place) = if config.weather_manual {
            (
                config.weather_lat,
                config.weather_lon,
                config.weather_place.clone(),
            )
        } else {
            (None, None, None)
        };
        let weather_service = weather::WeatherService::start(w_lat, w_lon, w_place);
        let media_snapshot = media
            .shared
            .lock()
            .map(|g| g.snapshot.clone())
            .unwrap_or_default();
        let cover = media.shared.lock().ok().and_then(|g| g.cover.clone());

        let controls = controls::ControlsHandle::start();
        let controls_state = controls.snapshot();
        let controls_ver = controls.version();
        let demo_wechat = std::env::var("WISLAND_RS_DEMO_WECHAT")
            .map(|v| v == "1")
            .unwrap_or(false);
        let wechat = wechat::WeChatHandle::start(!demo_wechat);

        self.state = Some(State {
            media,
            lyrics_service,
            weather_service,
            media_snapshot,
            cover,
            lyrics: None,
            media_sig: String::new(),
            media_was_playing: false,
            media_prev_key: String::new(),
            compact_prev_view: None,
            compact_back_at: None,
            _window: window,
            hwnd,
            renderer,
            ui,
            stash,
            config,
            data_dir: dir,
            downloads_shared,
            _monitor: monitor,
            downloads: Vec::new(),
            capture,
            capture_interval_ms: 700,
            pending_backdrop: None,
            backdrop_seq: 0,
            lum: 0.25,
            lums: [0.25; 24],
            cursor_local: None,
            last_cursor_local: None,
            scale,
            last_tick: Instant::now(),
            last_topmost: Instant::now(),
            last_repaint: Instant::now(),
            click_through: false,
            wants_redraw: true,
            window_pos: (wx, wy),
            window_size: (win_w, win_h),
            screen_w: sw,
            screen_h: sh,
            window_press: None,
            window_drag: None,
            snap: None,
            center_anim: None,
            clock_key: format!("{:02}:{:02}", hh, mm),
            dl_sig: String::new(),
            stash_sig: String::new(),
            drag_paths_count: 0,
            mouse_down: false,
            stash_pending: None,
            drag_out_at: None,
            controls,
            controls_state,
            controls_ver,
            slider_drag: None,
            wechat,
            demo_wechat,
            demo_wechat_at: Instant::now(),
            demo_wechat_sent: false,
            update_rx: None,
            capture_status: Arc::new(Mutex::new("尚未执行捕获".to_string())),
            _tray: tray,
        });

        // 启动首帧
        self.update(el);
    }

    fn window_event(
        &mut self,
        el: &ActiveEventLoop,
        _window_id: WindowId,
        event: WindowEvent,
    ) {
        let Some(st) = &mut self.state else { return };
        match event {
            WindowEvent::CloseRequested => {
                st.config.save(&st.data_dir);
                st.stash.flush(model::now_unix());
                wisland_log("退出：窗口收到 CloseRequested");
                el.exit();
            }
            WindowEvent::Resized(size) => {
                st.renderer.resize(size.width, size.height);
                st.scale = size.width as f32 / WIN_W;
                st.capture
                    .region
                    .set(st.window_pos.0, st.window_pos.1, size.width as i32, size.height as i32);
                st.wants_redraw = true;
            }
            WindowEvent::ScaleFactorChanged { scale_factor, .. } => {
                st.scale = scale_factor as f32;
                st.wants_redraw = true;
            }
            WindowEvent::RedrawRequested => {
                st.render();
            }
            WindowEvent::MouseWheel { delta, .. } => {
                // 收起态滚轮切换 时钟 / 音乐 两视图
                let dy = match delta {
                    winit::event::MouseScrollDelta::LineDelta(_, y) => y,
                    winit::event::MouseScrollDelta::PixelDelta(p) => p.y as f32 / 40.0,
                };
                if dy.abs() > 0.01 && st.ui.node_menu_visible() {
                    // 节点选择浮层：滚轮上下滚动列表
                    let total = st.controls_state.clash_nodes.len().min(60);
                    st.ui.scroll_node_menu(if dy < 0.0 { 1 } else { -1 }, total);
                    st.wants_redraw = true;
                } else if dy.abs() > 0.01
                    && st.ui.expanded_target
                    && st.ui.page == ui::Page::Controls
                    && st.ui.capture_settings_open
                {
                    // 捕获设置：滚轮翻页查看超出内容
                    st.ui.scroll_capture_settings(if dy < 0.0 { 1 } else { -1 });
                    st.wants_redraw = true;
                } else if dy.abs() > 0.01
                    && !st.ui.expanded_target
                    && !st.ui.drag_hover
                    && !st.ui.box_open.active()
                    && !st.ui.msg_preview_active()
                {
                    st.ui.switch_compact_view(dy < 0.0);
                    st.wants_redraw = true;
                }
            }
            WindowEvent::MouseInput {
                state: ElementState::Pressed,
                button: winit::event::MouseButton::Left,
                ..
            } => {
                self.handle_mouse_press(el);
            }
            WindowEvent::MouseInput {
                state: ElementState::Released,
                button: winit::event::MouseButton::Left,
                ..
            } => {
                st.mouse_down = false;
                st.slider_drag = None;
                if let Some(drag) = st.window_drag.take() {
                    finish_window_drag(st, drag);
                } else if let Some(wp) = st.window_press.take() {
                    st.ui.drag_hold = false;
                    if wp.open_msg {
                        // 点击微信消息预览：打开收到消息的账号主面板并清掉未读提示，再收起预览
                        if let Some((id, name)) = st.ui.msg_target() {
                            wechat::open_wechat_account(&id, &name);
                        } else {
                            wechat::open_wechat();
                        }
                        st.wechat.clear_unread();
                        st.ui.clear_wechat_unread();
                        st.ui.dismiss_msg_preview();
                    } else {
                        st.ui.dismiss_stash_box();
                        st.ui.begin_expand(Instant::now());
                    }
                    st.wants_redraw = true;
                }
                if let Some((id, _, _)) = st.stash_pending.take() {
                    activate_stash(st, id);
                }
            }
            WindowEvent::HoveredFile(_) => {
                st.drag_paths_count += 1;
                let n = st.drag_paths_count;
                st.ui.on_files_hovered(n, Instant::now());
                st.wants_redraw = true;
            }
            WindowEvent::HoveredFileCancelled => {
                st.drag_paths_count = 0;
                st.ui.on_files_left();
                st.wants_redraw = true;
            }
            WindowEvent::DroppedFile(path) => {
                let added = st.stash.add_paths([path]);
                if added > 0 {
                    st.ui.on_files_dropped();
                    st.drag_paths_count = 0;
                    st.wants_redraw = true;
                }
            }
            _ => {}
        }
    }

    fn about_to_wait(&mut self, el: &ActiveEventLoop) {
        self.update(el);
    }
}

fn build_tray() -> Option<TrayIcon> {
    let toggle = MenuItem::with_id("toggle", "展开 / 收起 Wisland", true, None);
    let quit = MenuItem::with_id("quit", "退出 Wisland", true, None);
    let menu = Menu::with_items(&[&toggle, &quit]).ok()?;
    let icon = make_tray_icon()?;
    TrayIconBuilder::new()
        .with_menu(Box::new(menu))
        .with_tooltip("Wisland · Create 灵动岛")
        .with_icon(icon)
        .build()
        .ok()
}

fn make_tray_icon() -> Option<tray_icon::Icon> {
    let n = 32usize;
    let rgba = ticket_icon_rgba(n);
    tray_icon::Icon::from_rgba(rgba, n as u32, n as u32).ok()
}

/// 托盘 / 任务栏图标：收起态灵动岛（车票）色块版，无文字。
/// 与 `assets/wisland.ico` 使用同一套几何和 Create 色板：
/// 深色外沿 + 紫铜存根（奶油内线）+ 羊皮纸主岛（铜边、奶油内线），拼接线上下各一个小凹口。
fn ticket_icon_rgba(n: usize) -> Vec<u8> {
    const BLACK: [f32; 3] = [16.0, 12.0, 10.0];
    const COPPER: [f32; 3] = [135.0, 90.0, 77.0];
    const CREAM: [f32; 3] = [251.0, 243.0, 223.0];
    const PAPER: [f32; 3] = [228.0, 204.0, 169.0];
    // 256 单位画布上的车票几何
    let (x0, x1, y0, y1) = (10.0f32, 246.0f32, 74.0f32, 182.0f32);
    let seam = 82.0f32;
    let rn = 11.0f32;
    let cx = (x0 + x1) * 0.5;
    let cy = (y0 + y1) * 0.5;
    let hw = (x1 - x0) * 0.5;
    let hh = (y1 - y0) * 0.5;
    let rr = 27.0f32;
    let round_rect_sdf = |x: f32, y: f32| -> f32 {
        let qx = (x - cx).abs() - (hw - rr);
        let qy = (y - cy).abs() - (hh - rr);
        let ax = qx.max(0.0);
        let ay = qy.max(0.0);
        (ax * ax + ay * ay).sqrt() + qx.max(qy).min(0.0) - rr
    };
    let ss = 4usize;
    let sn = n * ss;
    let mut out = vec![0u8; n * n * 4];
    for py in 0..n {
        for px in 0..n {
            let mut sum = [0.0f32; 3];
            let mut count = 0u32;
            for sy in 0..ss {
                for sx in 0..ss {
                    let x = ((px * ss + sx) as f32 + 0.5) * (256.0 / sn as f32);
                    let y = ((py * ss + sy) as f32 + 0.5) * (256.0 / sn as f32);
                    let mut d = round_rect_sdf(x, y);
                    // 拼接线上下两个内凹小圆缺口
                    d = d.max(-((x - seam).hypot(y - y0) - rn));
                    d = d.max(-((x - seam).hypot(y - y1) - rn));
                    if d > 0.0 {
                        continue;
                    }
                    let depth = -d;
                    let col = if depth < 6.0 {
                        BLACK
                    } else if x < seam {
                        if (11.0..14.0).contains(&depth) {
                            CREAM
                        } else {
                            COPPER
                        }
                    } else if depth < 11.0 {
                        COPPER
                    } else if depth < 14.0 {
                        CREAM
                    } else {
                        PAPER
                    };
                    sum[0] += col[0];
                    sum[1] += col[1];
                    sum[2] += col[2];
                    count += 1;
                }
            }
            let i = (py * n + px) * 4;
            if count > 0 {
                let f = count as f32;
                out[i] = (sum[0] / f).round() as u8;
                out[i + 1] = (sum[1] / f).round() as u8;
                out[i + 2] = (sum[2] / f).round() as u8;
                out[i + 3] = ((count as f32 / (ss * ss) as f32) * 255.0).round() as u8;
            }
        }
    }
    out
}

fn copy_to_clipboard(text: &str) {
    use std::io::Write;
    use std::process::Stdio;
    if let Ok(mut child) = std::process::Command::new("cmd")
        .args(["/C", "clip"])
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
    {
        if let Some(mut stdin) = child.stdin.take() {
            let _ = stdin.write_all(text.as_bytes());
        }
        let _ = child.wait();
    }
}

fn main() {
    install_panic_logger();
    wisland_log("启动");
    let event_loop = match EventLoop::new() {
        Ok(e) => e,
        Err(e) => {
            wisland_log(&format!("创建事件循环失败: {e}"));
            eprintln!("[wisland] 创建事件循环失败: {e}");
            return;
        }
    };
    event_loop.set_control_flow(ControlFlow::Wait);
    let mut app = App { state: None };
    if let Err(e) = event_loop.run_app(&mut app) {
        wisland_log(&format!("事件循环异常退出: {e}"));
        eprintln!("[wisland] 事件循环异常退出: {e}");
    }
    wisland_log("事件循环结束");
}
#[cfg(test)]
mod tray_icon_tests {
    use super::*;

    #[test]
    fn tray_icon_is_textless_ticket_blocks() {
        let rgba = ticket_icon_rgba(32);
        assert_eq!(rgba.len(), 32 * 32 * 4);
        let px = |x: usize, y: usize| {
            let i = (y * 32 + x) * 4;
            [rgba[i], rgba[i + 1], rgba[i + 2], rgba[i + 3]]
        };
        assert_eq!(px(0, 0)[3], 0, "画布外应透明，不再有旧版深色方底");
        assert_eq!(px(5, 16), [135, 90, 77, 255], "左侧应为紫铜存根色块");
        assert_eq!(px(21, 16), [228, 204, 169, 255], "右侧应为羊皮纸主岛色块");
        assert_eq!(px(10, 9)[3], 0, "拼接线顶部应留出内凹缺口");
    }
}
