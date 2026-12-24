//! 系统控制服务：主音量 / 静音、屏幕亮度、WLAN / 蓝牙开关。
//! 所有阻塞型系统调用都放在后台工作线程，UI 线程只做参数投递和状态读取。

use std::ffi::c_void;
use std::future::IntoFuture;
use std::os::windows::process::CommandExt;
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, mpsc};
use std::time::{Duration, Instant};

#[derive(Clone, Debug, PartialEq)]
pub struct ControlsState {
    pub volume: f32,
    pub muted: bool,
    pub audio_ready: bool,
    /// 0..1；None 表示本机不支持亮度控制（或首次探测尚未完成）
    pub brightness: Option<f32>,
    /// 亮度后台首次探测是否完成
    pub brightness_ready: bool,
    pub wifi_on: bool,
    pub wifi_available: bool,
    /// 当前已连接的 Wi-Fi 名称（SSID）；未连接或读取失败时为空
    pub wifi_ssid: String,
    /// 当前 Wi-Fi 信号强度（0–100%）
    pub wifi_signal: Option<u8>,
    pub bt_on: bool,
    pub bt_available: bool,
    /// 当前已连接的蓝牙设备名称（多个用「、」分隔）
    pub bt_device: String,
    /// Windows 系统代理（Internet Settings ProxyEnable）是否开启
    pub sysproxy_on: bool,
    /// 是否检测到代理客户端正在运行（API 态或仅系统代理的降级态）
    pub clash_running: bool,
    /// Clash/mihomo 控制 API 是否可用（模式 / 节点 / TUN 能力）
    pub clash_api: bool,
    /// 代理客户端显示名：Clash Verge / Mihomo Party / v2rayN ...
    pub clash_client: String,
    /// rule / global / direct
    pub clash_mode: String,
    pub clash_tun: bool,
    /// 实时速率（B/s）
    pub clash_up: f64,
    pub clash_down: f64,
    /// 当前策略组、当前节点、组内节点列表
    pub clash_group: String,
    pub clash_node: String,
    pub clash_nodes: Vec<String>,
    /// 当前节点最后已知延迟（ms）
    pub clash_delay: Option<u32>,
    /// 系统代理服务器地址（ProxyServer，如 127.0.0.1:7897）
    pub clash_srv: String,
    /// 连接失败原因（调试 / 降级展示）
    pub clash_error: String,
}

impl Default for ControlsState {
    fn default() -> Self {
        Self {
            volume: 0.0,
            muted: false,
            audio_ready: false,
            brightness: None,
            brightness_ready: false,
            wifi_on: false,
            wifi_available: false,
            wifi_ssid: String::new(),
            wifi_signal: None,
            bt_on: false,
            bt_available: false,
            bt_device: String::new(),
            sysproxy_on: false,
            clash_running: false,
            clash_api: false,
            clash_client: String::new(),
            clash_mode: String::new(),
            clash_tun: false,
            clash_up: 0.0,
            clash_down: 0.0,
            clash_group: String::new(),
            clash_node: String::new(),
            clash_nodes: Vec::new(),
            clash_delay: None,
            clash_srv: String::new(),
            clash_error: String::new(),
        }
    }
}

#[derive(Clone)]
pub struct ControlsHandle {
    state: Arc<Mutex<ControlsState>>,
    version: Arc<AtomicU64>,
    audio_tx: mpsc::Sender<AudioCmd>,
    bright_tx: mpsc::Sender<BrightCmd>,
    radio_tx: mpsc::Sender<RadioCmd>,
    proxy_tx: mpsc::Sender<ProxyCmd>,
}

enum AudioCmd {
    SetVolume(f32),
    SetMuted(bool),
    Refresh,
}

enum BrightCmd {
    Set(u8),
    Refresh,
}

enum RadioCmd {
    SetWifi(bool),
    SetBt(bool),
    Refresh,
}

enum ProxyCmd {
    Set(bool),
    Refresh,
    SetMode(String),
    SetTun(bool),
    SelectNode { group: String, name: String },
    TestDelay(String),
    OpenApp,
}

impl ControlsHandle {
    pub fn start() -> Self {
        let state = Arc::new(Mutex::new(ControlsState::default()));
        let version = Arc::new(AtomicU64::new(1));
        let (audio_tx, audio_rx) = mpsc::channel();
        let (bright_tx, bright_rx) = mpsc::channel();
        let (radio_tx, radio_rx) = mpsc::channel();
        let (proxy_tx, proxy_rx) = mpsc::channel();

        {
            let state = state.clone();
            let version = version.clone();
            std::thread::Builder::new()
                .name("wisland-audio".into())
                .spawn(move || audio_thread(state, version, audio_rx))
                .ok();
        }
        {
            let state = state.clone();
            let version = version.clone();
            std::thread::Builder::new()
                .name("wisland-brightness".into())
                .spawn(move || brightness_thread(state, version, bright_rx))
                .ok();
        }
        {
            let state = state.clone();
            let version = version.clone();
            std::thread::Builder::new()
                .name("wisland-radio".into())
                .spawn(move || radio_thread(state, version, radio_rx))
                .ok();
        }
        {
            let state = state.clone();
            let version = version.clone();
            std::thread::Builder::new()
                .name("wisland-proxy".into())
                .spawn(move || proxy_thread(state, version, proxy_rx))
                .ok();
        }

        Self {
            state,
            version,
            audio_tx,
            bright_tx,
            radio_tx,
            proxy_tx,
        }
    }

    pub fn version(&self) -> u64 {
        self.version.load(Ordering::Relaxed)
    }

    pub fn snapshot(&self) -> ControlsState {
        self.state.lock().map(|s| s.clone()).unwrap_or_default()
    }

    fn edit(&self, f: impl FnOnce(&mut ControlsState)) {
        let mut changed = false;
        if let Ok(mut s) = self.state.lock() {
            let before = s.clone();
            f(&mut s);
            changed = *s != before;
        }
        if changed {
            self.version.fetch_add(1, Ordering::Relaxed);
        }
    }

    pub fn set_volume(&self, v: f32) {
        let v = round3(v.clamp(0.0, 1.0));
        self.edit(|s| s.volume = v);
        let _ = self.audio_tx.send(AudioCmd::SetVolume(v));
    }

    pub fn set_muted(&self, muted: bool) {
        self.edit(|s| s.muted = muted);
        let _ = self.audio_tx.send(AudioCmd::SetMuted(muted));
    }

    pub fn toggle_mute(&self) {
        let muted = self.state.lock().map(|s| !s.muted).unwrap_or(true);
        self.set_muted(muted);
    }

    pub fn set_brightness(&self, v: f32) {
        let v = round3(v.clamp(0.0, 1.0));
        self.edit(|s| s.brightness = Some(v));
        let _ = self.bright_tx.send(BrightCmd::Set((v * 100.0).round() as u8));
    }

    pub fn toggle_wifi(&self) {
        let on = self.state.lock().map(|s| !s.wifi_on).unwrap_or(false);
        self.edit(|s| s.wifi_on = on);
        let _ = self.radio_tx.send(RadioCmd::SetWifi(on));
    }

    pub fn toggle_bt(&self) {
        let on = self.state.lock().map(|s| !s.bt_on).unwrap_or(false);
        self.edit(|s| s.bt_on = on);
        let _ = self.radio_tx.send(RadioCmd::SetBt(on));
    }

    pub fn toggle_sysproxy(&self) {
        let on = self.state.lock().map(|s| !s.sysproxy_on).unwrap_or(false);
        self.edit(|s| s.sysproxy_on = on);
        let _ = self.proxy_tx.send(ProxyCmd::Set(on));
    }

    pub fn set_clash_mode(&self, mode: &str) {
        if !matches!(mode, "rule" | "global" | "direct") {
            return;
        }
        let mode_s = mode.to_string();
        self.edit(|s| {
            if s.clash_api {
                s.clash_mode = mode_s.clone();
            }
        });
        let _ = self.proxy_tx.send(ProxyCmd::SetMode(mode_s));
    }

    pub fn set_clash_tun(&self, enable: bool) {
        self.edit(|s| {
            if s.clash_api {
                s.clash_tun = enable;
            }
        });
        let _ = self.proxy_tx.send(ProxyCmd::SetTun(enable));
    }

    pub fn toggle_clash_tun(&self) {
        let on = self.state.lock().map(|s| s.clash_tun).unwrap_or(false);
        self.set_clash_tun(!on);
    }

    pub fn select_clash_node(&self, group: &str, name: &str) {
        let group_s = group.to_string();
        let name_s = name.to_string();
        self.edit(|s| {
            if s.clash_api && !name_s.is_empty() {
                s.clash_node = name_s.clone();
                s.clash_delay = None;
            }
        });
        let _ = self.proxy_tx.send(ProxyCmd::SelectNode {
            group: group_s,
            name: name_s,
        });
    }

    pub fn test_clash_delay(&self, name: &str) {
        if !name.is_empty() {
            let _ = self.proxy_tx.send(ProxyCmd::TestDelay(name.to_string()));
        }
    }

    pub fn open_clash_app(&self) {
        let _ = self.proxy_tx.send(ProxyCmd::OpenApp);
    }

    pub fn refresh(&self) {
        let _ = self.audio_tx.send(AudioCmd::Refresh);
        let _ = self.bright_tx.send(BrightCmd::Refresh);
        let _ = self.radio_tx.send(RadioCmd::Refresh);
        let _ = self.proxy_tx.send(ProxyCmd::Refresh);
    }
}

fn round3(v: f32) -> f32 {
    (v * 1000.0).round() / 1000.0
}

fn debug_enabled() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| std::env::var_os("WISLAND_RS_DEBUG_CONTROLS").is_some())
}

fn debug_log(msg: impl AsRef<str>) {
    if debug_enabled() {
        eprintln!("[controls] {}", msg.as_ref());
    }
}

fn publish(state: &Arc<Mutex<ControlsState>>, version: &Arc<AtomicU64>, f: impl FnOnce(&mut ControlsState)) {
    let mut changed = false;
    if let Ok(mut s) = state.lock() {
        let before = s.clone();
        f(&mut s);
        changed = *s != before;
    }
    // 只有真实状态变化才推进版本号，避免后台轮询触发无意义重绘
    if changed {
        version.fetch_add(1, Ordering::Relaxed);
    }
}

/// 打开 Windows 设置页（WLAN / 蓝牙不可用时兜底）。
pub fn open_settings(page: &str) {
    use windows::core::PCWSTR;
    use windows::Win32::UI::Shell::ShellExecuteW;
    use windows::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;

    let verb: Vec<u16> = "open\0".encode_utf16().collect();
    let uri: Vec<u16> = format!("ms-settings:{page}\0").encode_utf16().collect();
    unsafe {
        let _ = ShellExecuteW(
            None,
            PCWSTR(verb.as_ptr()),
            PCWSTR(uri.as_ptr()),
            PCWSTR::null(),
            PCWSTR::null(),
            SW_SHOWNORMAL,
        );
    }
}

// ───────────────────────────── 音量 ─────────────────────────────

mod audio {
    use super::*;
    use windows::Win32::Media::Audio::Endpoints::IAudioEndpointVolume;
    use windows::Win32::Media::Audio::{IMMDeviceEnumerator, MMDeviceEnumerator, eMultimedia, eRender};
    use windows::Win32::System::Com::{
        CLSCTX_ALL, COINIT_MULTITHREADED, CoCreateInstance, CoInitializeEx,
    };

    struct Endpoint {
        vol: IAudioEndpointVolume,
    }

    unsafe fn acquire() -> Option<Endpoint> {
        let enumerator: IMMDeviceEnumerator =
            unsafe { CoCreateInstance(&MMDeviceEnumerator, None::<&windows::core::IUnknown>, CLSCTX_ALL) }.ok()?;
        let device = unsafe { enumerator.GetDefaultAudioEndpoint(eRender, eMultimedia) }.ok()?;
        let vol: IAudioEndpointVolume = unsafe { device.Activate(CLSCTX_ALL, None) }.ok()?;
        Some(Endpoint { vol })
    }

    pub fn run(
        state: Arc<Mutex<ControlsState>>,
        version: Arc<AtomicU64>,
        rx: mpsc::Receiver<AudioCmd>,
    ) {
        unsafe {
            let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
        }
        let mut ep: Option<Endpoint> = unsafe { acquire() };
        if let Some(e) = &ep {
            debug_log("audio endpoint acquired");
            // 启动后立刻回填一次真实音量，避免首次进入控制页短暂显示「不支持」
            match unsafe { e.vol.GetMasterVolumeLevelScalar() } {
                Ok(v) => {
                    let muted = unsafe { e.vol.GetMute() }.map(|m| m.as_bool()).unwrap_or(false);
                    publish(&state, &version, |s| {
                        s.volume = round3(v.clamp(0.0, 1.0));
                        s.muted = muted;
                        s.audio_ready = true;
                    });
                }
                Err(_) => {
                    ep = None;
                }
            }
        } else {
            debug_log("audio endpoint unavailable at startup");
        }
        let mut last_check = Instant::now();

        loop {
            let mut refresh = false;
            let first = rx.recv_timeout(Duration::from_millis(300));
            let mut next = match first {
                Ok(c) => Some(c),
                Err(mpsc::RecvTimeoutError::Timeout) => None,
                Err(mpsc::RecvTimeoutError::Disconnected) => return,
            };
            if next.is_some() || last_check.elapsed() >= Duration::from_secs(3) {
                refresh = true;
                last_check = Instant::now();
            }
            // 拖动滑块会快速投递多条命令：一帧内全部处理完，再统一回读一次
            while let Some(cmd) = next {
                if ep.is_none() {
                    ep = unsafe { acquire() };
                }
                match cmd {
                    AudioCmd::SetVolume(v) => {
                        if let Some(e) = &ep {
                            if unsafe { e.vol.SetMasterVolumeLevelScalar(v, std::ptr::null()) }.is_err() {
                                ep = None;
                            }
                        }
                    }
                    AudioCmd::SetMuted(m) => {
                        if let Some(e) = &ep {
                            if unsafe { e.vol.SetMute(m, std::ptr::null()) }.is_err() {
                                ep = None;
                            }
                        }
                    }
                    AudioCmd::Refresh => refresh = true,
                }
                next = rx.try_recv().ok();
            }

            if refresh || ep.is_none() {
                // 端点断开或默认设备变化时重新获取
                if ep.is_none() {
                    ep = unsafe { acquire() };
                }
                let mut new_device: Option<Endpoint> = None;
                if let Some(e) = &ep {
                    match unsafe { e.vol.GetMasterVolumeLevelScalar() } {
                        Ok(v) => {
                            let muted = unsafe { e.vol.GetMute() }.map(|m| m.as_bool()).unwrap_or(false);
                            publish(&state, &version, |s| {
                                s.volume = round3(v.clamp(0.0, 1.0));
                                s.muted = muted;
                                s.audio_ready = true;
                            });
                        }
                        Err(_) => {
                            // 尝试重新拿默认端点（设备切换中）
                            new_device = unsafe { acquire() };
                        }
                    }
                }
                if let Some(ne) = new_device {
                    ep = Some(ne);
                } else if ep.is_none() {
                    publish(&state, &version, |s| s.audio_ready = false);
                }
            }
        }
    }
}

fn audio_thread(state: Arc<Mutex<ControlsState>>, version: Arc<AtomicU64>, rx: mpsc::Receiver<AudioCmd>) {
    audio::run(state, version, rx);
}

// ───────────────────────────── 亮度 ─────────────────────────────

#[repr(C)]
#[derive(Clone, Copy)]
struct NativeRect {
    left: i32,
    top: i32,
    right: i32,
    bottom: i32,
}

#[repr(C)]
struct MonitorInfo {
    cb_size: u32,
    rc_monitor: NativeRect,
    rc_work: NativeRect,
    flags: u32,
    device: [u16; 32],
}

#[repr(C)]
#[derive(Clone, Copy)]
struct PhysicalMonitor {
    handle: *mut c_void,
    description: [u16; 128],
}

type MonitorEnumProc = unsafe extern "system" fn(*mut c_void, *mut c_void, *mut NativeRect, isize) -> i32;

#[link(name = "user32")]
unsafe extern "system" {
    fn EnumDisplayMonitors(
        hdc: *mut c_void,
        clip: *const NativeRect,
        callback: Option<MonitorEnumProc>,
        data: isize,
    ) -> i32;
    fn GetMonitorInfoW(monitor: *mut c_void, info: *mut MonitorInfo) -> i32;
}

#[link(name = "dxva2")]
unsafe extern "system" {
    fn GetNumberOfPhysicalMonitorsFromHMONITOR(monitor: *mut c_void, count: *mut u32) -> i32;
    fn GetPhysicalMonitorsFromHMONITOR(
        monitor: *mut c_void,
        count: u32,
        array: *mut PhysicalMonitor,
    ) -> i32;
    fn DestroyPhysicalMonitors(count: u32, array: *const PhysicalMonitor) -> i32;
    fn GetMonitorBrightness(
        monitor: *mut c_void,
        min: *mut u32,
        current: *mut u32,
        max: *mut u32,
    ) -> i32;
    fn SetMonitorBrightness(monitor: *mut c_void, value: u32) -> i32;
    fn GetVCPFeatureAndVCPFeatureReply(
        monitor: *mut c_void,
        code: u8,
        code_type: *mut u32,
        current: *mut u32,
        max: *mut u32,
    ) -> i32;
    fn SetVCPFeature(monitor: *mut c_void, code: u8, value: u32) -> i32;
}

unsafe extern "system" fn collect_monitor(
    monitor: *mut c_void,
    _hdc: *mut c_void,
    _rect: *mut NativeRect,
    data: isize,
) -> i32 {
    if data != 0 {
        let list = unsafe { &mut *(data as *mut Vec<*mut c_void>) };
        list.push(monitor);
    }
    1
}

fn active_monitors() -> Vec<*mut c_void> {
    let mut list: Vec<*mut c_void> = Vec::new();
    unsafe {
        EnumDisplayMonitors(
            std::ptr::null_mut(),
            std::ptr::null(),
            Some(collect_monitor),
            &mut list as *mut _ as isize,
        );
    }
    list
}

fn enum_physical() -> Vec<Vec<PhysicalMonitor>> {
    let mut groups: Vec<Vec<PhysicalMonitor>> = Vec::new();
    for monitor in active_monitors() {
        unsafe {
            let mut info = MonitorInfo {
                cb_size: std::mem::size_of::<MonitorInfo>() as u32,
                rc_monitor: NativeRect { left: 0, top: 0, right: 0, bottom: 0 },
                rc_work: NativeRect { left: 0, top: 0, right: 0, bottom: 0 },
                flags: 0,
                device: [0; 32],
            };
            let _ = GetMonitorInfoW(monitor, &mut info);
            let mut count = 0u32;
            if GetNumberOfPhysicalMonitorsFromHMONITOR(monitor, &mut count) == 0 || count == 0 {
                continue;
            }
            let mut arr = vec![
                PhysicalMonitor {
                    handle: std::ptr::null_mut(),
                    description: [0u16; 128],
                };
                count as usize
            ];
            if GetPhysicalMonitorsFromHMONITOR(monitor, count, arr.as_mut_ptr()) != 0 {
                groups.push(arr);
            }
        }
    }
    groups
}

fn destroy_physical(groups: &[Vec<PhysicalMonitor>]) {
    unsafe {
        for g in groups {
            if !g.is_empty() {
                let _ = DestroyPhysicalMonitors(g.len() as u32, g.as_ptr());
            }
        }
    }
}

fn ddc_get(pm: &PhysicalMonitor) -> Option<u32> {
    if pm.handle.is_null() {
        return None;
    }
    unsafe {
        let (mut min, mut cur, mut max) = (0u32, 0u32, 0u32);
        if GetMonitorBrightness(pm.handle, &mut min, &mut cur, &mut max) != 0 && max > min {
            return Some(((cur.saturating_sub(min)) as f32 / (max - min) as f32 * 100.0).round() as u32);
        }
        let mut code_type = 0u32;
        let (mut cur, mut max) = (0u32, 0u32);
        if GetVCPFeatureAndVCPFeatureReply(pm.handle, 0x10, &mut code_type, &mut cur, &mut max) != 0
            && max > 0
        {
            return Some((cur as f32 / max as f32 * 100.0).round() as u32);
        }
    }
    None
}

fn ddc_set_one(pm: &PhysicalMonitor, value: u32) -> bool {
    if pm.handle.is_null() {
        return false;
    }
    unsafe {
        let (mut min, mut cur, mut max) = (0u32, 0u32, 0u32);
        if GetMonitorBrightness(pm.handle, &mut min, &mut cur, &mut max) != 0 && max > min {
            let raw = min + ((value.saturating_mul(max - min)) as f32 / 100.0).round() as u32;
            if SetMonitorBrightness(pm.handle, raw) != 0 {
                return true;
            }
        }
        SetVCPFeature(pm.handle, 0x10, value) != 0
    }
}

fn ddc_read() -> Option<f32> {
    let groups = enum_physical();
    let mut vals: Vec<f32> = Vec::new();
    for g in &groups {
        for pm in g {
            if let Some(v) = ddc_get(pm) {
                vals.push(v.min(100) as f32 / 100.0);
            }
        }
    }
    destroy_physical(&groups);
    if vals.is_empty() {
        None
    } else {
        Some(round3(vals.iter().sum::<f32>() / vals.len() as f32))
    }
}

fn ddc_write(v: u8) -> bool {
    let groups = enum_physical();
    let mut ok = false;
    for g in &groups {
        for pm in g {
            if ddc_set_one(pm, v as u32) {
                ok = true;
            }
        }
    }
    destroy_physical(&groups);
    ok
}

fn hidden_powershell(script: &str) -> Option<String> {
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    let out = Command::new("powershell")
        .args(["-NoProfile", "-NonInteractive", "-Command", script])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .creation_flags(CREATE_NO_WINDOW)
        .output()
        .ok()?;
    if !out.status.success() {
        return None;
    }
    Some(String::from_utf8_lossy(&out.stdout).into_owned())
}

fn wmi_read() -> Option<f32> {
    let out = hidden_powershell(
        r#"(Get-CimInstance -Namespace root/wmi WmiMonitorBrightness -ErrorAction Stop | Select-Object -First 1).CurrentBrightness"#,
    )?;
    let v: f32 = out.trim().parse().ok()?;
    Some(round3((v / 100.0).clamp(0.0, 1.0)))
}

fn wmi_write(v: u8) -> bool {
    let script = format!(
        "Get-CimInstance -Namespace root/wmi WmiMonitorBrightnessMethods | Invoke-CimMethod -MethodName WmiSetBrightness -Arguments @{{Timeout=0;Brightness={v}}}"
    );
    hidden_powershell(&script).is_some()
}

fn read_brightness() -> (Option<f32>, bool) {
    if let Some(v) = ddc_read() {
        debug_log(format!("brightness ddc read {:.2}", v));
        return (Some(v), true);
    }
    if let Some(v) = wmi_read() {
        debug_log(format!("brightness wmi read {:.2}", v));
        return (Some(v), false);
    }
    debug_log("brightness unavailable");
    (None, false)
}

fn write_brightness(use_ddc: bool, v: u8) -> bool {
    if use_ddc {
        ddc_write(v)
    } else {
        wmi_write(v)
    }
}

fn brightness_thread(
    state: Arc<Mutex<ControlsState>>,
    version: Arc<AtomicU64>,
    rx: mpsc::Receiver<BrightCmd>,
) {
    let (mut initial, mut use_ddc) = read_brightness();
    publish(&state, &version, |s| {
        s.brightness = initial;
        s.brightness_ready = true;
    });

    let mut pending: Option<u8> = None;
    let mut due: Option<Instant> = None;
    let mut last_probe = Instant::now();
    loop {
        let wait = due
            .map(|d| d.saturating_duration_since(Instant::now()))
            .unwrap_or_else(|| Duration::from_secs(3600));
        let wait = wait.min(Duration::from_millis(200));
        match rx.recv_timeout(wait) {
            Ok(BrightCmd::Set(v)) => {
                pending = Some(v);
                due = Some(Instant::now() + Duration::from_millis(130));
            }
            Ok(BrightCmd::Refresh) => {
                let (v, ddc) = read_brightness();
                initial = v;
                use_ddc = ddc;
                if pending.is_none() {
                    publish(&state, &version, |s| {
                        s.brightness = v;
                        s.brightness_ready = true;
                    });
                }
            }
            Err(mpsc::RecvTimeoutError::Timeout) => {}
            Err(mpsc::RecvTimeoutError::Disconnected) => return,
        }
        // 开机刚启动时 WMI/显示器可能还没就绪：读不到亮度就隔几秒再探测一次
        if initial.is_none() && pending.is_none() && last_probe.elapsed() >= Duration::from_secs(3) {
            last_probe = Instant::now();
            let (v, ddc) = read_brightness();
            if v.is_some() {
                initial = v;
                use_ddc = ddc;
                publish(&state, &version, |s| {
                    s.brightness = v;
                    s.brightness_ready = true;
                });
            }
        }
        if let (Some(v), Some(t)) = (pending, due) {
            if Instant::now() >= t {
                pending = None;
                due = None;
                if initial.is_none() {
                    // 启动时没读到亮度（例如外接屏稍后接入），先再探测一次
                    let (probe, ddc) = read_brightness();
                    if probe.is_some() {
                        use_ddc = ddc;
                    }
                }
                let ok = write_brightness(use_ddc, v);
                debug_log(format!("brightness set {v}% via {} -> {ok}", if use_ddc { "ddc" } else { "wmi" }));
                if !ok {
                    // 写入失败时回读真实值，避免 UI 与系统不一致
                    let (real, _) = read_brightness();
                    publish(&state, &version, |s| {
                        s.brightness = real;
                        s.brightness_ready = true;
                    });
                }
            }
        }
    }
}

// ───────────────────────────── WLAN / 蓝牙 ─────────────────────────────

mod radio {
    use super::*;
    use windows::Devices::Bluetooth::{BluetoothAdapter, BluetoothConnectionStatus, BluetoothDevice};
    use windows::Devices::Enumeration::DeviceInformation;
    use windows::Devices::Radios::{Radio, RadioKind, RadioState};
    use windows::Networking::Connectivity::NetworkInformation;
    use windows::Win32::System::WinRT::{RO_INIT_MULTITHREADED, RoInitialize};

    struct RadioInfo {
        wifi_available: bool,
        wifi_on: bool,
        wifi_ssid: String,
        wifi_signal: Option<u8>,
        bt_available: bool,
        bt_on: bool,
        bt_device: String,
    }

    /// 读取当前已连接 Wi-Fi 的名称与信号。优先走 WinRT 连接配置（不算位置访问，
    /// 不会像 netsh wlan 那样让任务栏闪定位图标）。
    fn read_wifi_link() -> (String, Option<u8>) {
        let Ok(profile) = NetworkInformation::GetInternetConnectionProfile() else {
            return (String::new(), None);
        };
        if !profile.IsWlanConnectionProfile().unwrap_or(false) {
            return (String::new(), None);
        }
        let ssid = profile
            .ProfileName()
            .map(|s| s.to_string_lossy().trim().to_string())
            .unwrap_or_default();
        if ssid.is_empty() {
            return (String::new(), None);
        }
        let signal = profile
            .GetSignalBars()
            .ok()
            .and_then(|r| r.Value().ok())
            .map(|bars| (bars.min(5) as u8 * 20).min(100));
        (ssid, signal)
    }

    /// 读取当前处于“已连接”状态的蓝牙设备名（耳机 / 鼠标 / 键盘等）。
    fn read_bt_connected() -> String {
        fn keep(names: &mut Vec<String>, raw: &str) {
            let name = raw.trim();
            if name.is_empty()
                || name.contains("蓝牙枚举")
                || name.contains("Bluetooth")
                || names.iter().any(|v| v == name)
            {
                return;
            }
            names.push(name.to_string());
        }
        let mut names: Vec<String> = Vec::new();
        // 首选 AQS 条件直接筛出已连接设备；随后用全部已配对设备逐台核验连接状态兜底
        if let Ok(selector) = BluetoothDevice::GetDeviceSelectorFromConnectionStatus(
            BluetoothConnectionStatus::Connected,
        ) {
            if let Ok(op) = DeviceInformation::FindAllAsyncAqsFilter(&selector) {
                if let Ok(list) = pollster::block_on(op.into_future()) {
                    if let Ok(n) = list.Size() {
                        for i in 0..n {
                            if let Ok(dev) = list.GetAt(i) {
                                if let Ok(raw) = dev.Name() {
                                    keep(&mut names, &raw.to_string_lossy());
                                }
                            }
                        }
                    }
                }
            }
        }
        if names.is_empty() {
            if let Ok(selector) = BluetoothDevice::GetDeviceSelector() {
                if let Ok(op) = DeviceInformation::FindAllAsyncAqsFilter(&selector) {
                    if let Ok(list) = pollster::block_on(op.into_future()) {
                        if let Ok(n) = list.Size() {
                            for i in 0..n.min(24) {
                                let Ok(dev) = list.GetAt(i) else { continue };
                                let Ok(id) = dev.Id() else { continue };
                                let Ok(op_bd) = BluetoothDevice::FromIdAsync(&id) else {
                                    continue;
                                };
                                let Ok(bd) = pollster::block_on(op_bd.into_future()) else {
                                    continue;
                                };
                                if bd.ConnectionStatus().ok() != Some(BluetoothConnectionStatus::Connected) {
                                    continue;
                                }
                                if let Ok(raw) = dev.Name() {
                                    keep(&mut names, &raw.to_string_lossy());
                                }
                                if names.len() >= 3 {
                                    break;
                                }
                            }
                        }
                    }
                }
            }
        }
        names.truncate(3);
        names.join("、")
    }

    fn read_radios() -> windows::core::Result<RadioInfo> {
        static ACCESS_ONCE: std::sync::Once = std::sync::Once::new();
        ACCESS_ONCE.call_once(|| {
            if let Ok(op) = Radio::RequestAccessAsync() {
                let res = pollster::block_on(op.into_future());
                debug_log(format!("radio access request: {:?}", res));
            }
        });
        let mut info = RadioInfo {
            wifi_available: false,
            wifi_on: false,
            wifi_ssid: String::new(),
            wifi_signal: None,
            bt_available: false,
            bt_on: false,
            bt_device: String::new(),
        };
        let list = pollster::block_on(Radio::GetRadiosAsync()?.into_future())?;
        let n = list.Size()?;
        for i in 0..n {
            let r = list.GetAt(i)?;
            let kind = r.Kind()?;
            let on = r.State()? == RadioState::On;
            if kind == RadioKind::WiFi {
                info.wifi_available = true;
                info.wifi_on |= on;
            } else if kind == RadioKind::Bluetooth {
                info.bt_available = true;
                info.bt_on |= on;
            }
        }
        // 某些驱动下 GetRadiosAsync 不返回蓝牙，改从默认蓝牙适配器取
        if !info.bt_available {
            if let Ok(op) = BluetoothAdapter::GetDefaultAsync() {
                if let Ok(adapter) = pollster::block_on(op.into_future()) {
                    if let Ok(op) = adapter.GetRadioAsync() {
                        if let Ok(r) = pollster::block_on(op.into_future()) {
                            info.bt_available = true;
                            info.bt_on = r.State().map(|s| s == RadioState::On).unwrap_or(false);
                        }
                    }
                }
            }
        }
        if info.wifi_on {
            let (ssid, signal) = read_wifi_link();
            info.wifi_ssid = ssid;
            info.wifi_signal = signal;
        }
        if info.bt_on {
            info.bt_device = read_bt_connected();
        }
        Ok(info)
    }

    fn set_radio_state(kind: RadioKind, on: bool) -> windows::core::Result<bool> {
        let list = pollster::block_on(Radio::GetRadiosAsync()?.into_future())?;
        let n = list.Size()?;
        let mut changed = false;
        for i in 0..n {
            let r = list.GetAt(i)?;
            if r.Kind()? == kind {
                let target = if on { RadioState::On } else { RadioState::Off };
                let _ = pollster::block_on(r.SetStateAsync(target)?.into_future());
                changed = true;
            }
        }
        if !changed && kind == RadioKind::Bluetooth {
            if let Ok(op) = BluetoothAdapter::GetDefaultAsync() {
                if let Ok(adapter) = pollster::block_on(op.into_future()) {
                    if let Ok(rad) = pollster::block_on(adapter.GetRadioAsync()?.into_future()) {
                        let target = if on { RadioState::On } else { RadioState::Off };
                        let _ = pollster::block_on(rad.SetStateAsync(target)?.into_future());
                        changed = true;
                    }
                }
            }
        }
        Ok(changed)
    }

    pub fn run(
        state: Arc<Mutex<ControlsState>>,
        version: Arc<AtomicU64>,
        rx: mpsc::Receiver<RadioCmd>,
    ) {
        unsafe {
            let _ = RoInitialize(RO_INIT_MULTITHREADED);
        }
        match read_radios() {
            Ok(info) => {
                debug_log(format!(
                    "radio initial wifi={}/{} ssid={:?} signal={:?} bt={}/{} device={:?}",
                    info.wifi_available,
                    info.wifi_on,
                    info.wifi_ssid,
                    info.wifi_signal,
                    info.bt_available,
                    info.bt_on,
                    info.bt_device
                ));
                publish(&state, &version, |s| {
                    s.wifi_available = info.wifi_available;
                    s.wifi_on = info.wifi_on;
                    s.wifi_ssid = info.wifi_ssid;
                    s.wifi_signal = info.wifi_signal;
                    s.bt_available = info.bt_available;
                    s.bt_on = info.bt_on;
                    s.bt_device = info.bt_device;
                });
            }
            Err(e) => debug_log(format!("radio initial read failed: {e:?}")),
        }

        let mut last_poll = Instant::now();
        loop {
            let wait = Duration::from_millis(500);
            match rx.recv_timeout(wait) {
                Ok(RadioCmd::SetWifi(on)) => {
                    match set_radio_state(RadioKind::WiFi, on) {
                        Ok(ok) => debug_log(format!("radio set wifi={on} changed={ok}")),
                        Err(e) => debug_log(format!("radio set wifi failed: {e:?}")),
                    }
                    std::thread::sleep(Duration::from_millis(650));
                    poll(&state, &version);
                    last_poll = Instant::now();
                }
                Ok(RadioCmd::SetBt(on)) => {
                    match set_radio_state(RadioKind::Bluetooth, on) {
                        Ok(ok) => debug_log(format!("radio set bt={on} changed={ok}")),
                        Err(e) => debug_log(format!("radio set bt failed: {e:?}")),
                    }
                    std::thread::sleep(Duration::from_millis(650));
                    poll(&state, &version);
                    last_poll = Instant::now();
                }
                Ok(RadioCmd::Refresh) => {
                    poll(&state, &version);
                    last_poll = Instant::now();
                }
                Err(mpsc::RecvTimeoutError::Timeout) => {}
                Err(mpsc::RecvTimeoutError::Disconnected) => return,
            }
            if last_poll.elapsed() >= Duration::from_secs(5) {
                poll(&state, &version);
                last_poll = Instant::now();
            }
        }
    }

    fn poll(state: &Arc<Mutex<ControlsState>>, version: &Arc<AtomicU64>) {
        match read_radios() {
            Ok(info) => {
                debug_log(format!(
                    "radio poll wifi={}/{} ssid={:?} signal={:?} bt={}/{} device={:?}",
                    info.wifi_available,
                    info.wifi_on,
                    info.wifi_ssid,
                    info.wifi_signal,
                    info.bt_available,
                    info.bt_on,
                    info.bt_device
                ));
                publish(state, version, |s| {
                    s.wifi_available = info.wifi_available;
                    s.wifi_on = info.wifi_on;
                    s.wifi_ssid = info.wifi_ssid;
                    s.wifi_signal = info.wifi_signal;
                    s.bt_available = info.bt_available;
                    s.bt_on = info.bt_on;
                    s.bt_device = info.bt_device;
                });
            }
            Err(e) => debug_log(format!("radio poll failed: {e:?}")),
        }
    }
}

fn radio_thread(state: Arc<Mutex<ControlsState>>, version: Arc<AtomicU64>, rx: mpsc::Receiver<RadioCmd>) {
    radio::run(state, version, rx);
}

// ───────────────────────────── 系统代理（Rclash / Clash 系） ─────────────────────────────

/// 读取 yaml 顶层标量（忽略缩进子项与注释），用于 Clash 客户端配置解析。
fn yaml_scalar(text: &str, key: &str) -> Option<String> {
    for raw in text.lines() {
        if raw.starts_with(' ') || raw.starts_with('\t') {
            continue;
        }
        let line = raw.split('#').next().unwrap_or("").trim();
        let Some(rest) = line.strip_prefix(key) else {
            continue;
        };
        let Some(val) = rest.trim_start().strip_prefix(':') else {
            continue;
        };
        let mut v = val.trim();
        if (v.starts_with('"') && v.ends_with('"') && v.len() >= 2)
            || (v.starts_with('\'') && v.ends_with('\'') && v.len() >= 2)
        {
            v = &v[1..v.len() - 1];
        }
        let v = v.trim();
        if v.is_empty() {
            return None;
        }
        return Some(v.to_string());
    }
    None
}

fn config_int_assign(text: &str, key: &str) -> Option<u16> {
    for raw in text.lines() {
        let line = raw.split('#').next().unwrap_or("").trim();
        let Some(rest) = line.strip_prefix(key) else {
            continue;
        };
        let Some(val) = rest.trim_start().strip_prefix('=') else {
            continue;
        };
        let v = val.trim().trim_matches(|c| c == '"' || c == '\'');
        if let Ok(p) = v.parse::<u16>() {
            if p > 0 {
                return Some(p);
            }
        }
    }
    None
}

fn parse_proxy_port(text: &str) -> Option<u16> {
    yaml_scalar(text, "mixed-port")
        .and_then(|v| v.parse::<u16>().ok())
        .filter(|p| *p > 0)
        .or_else(|| {
            yaml_scalar(text, "port")
                .and_then(|v| v.parse::<u16>().ok())
                .filter(|p| *p > 0)
        })
        // Rclash preferences.toml：managed_mixed_port = 7897
        .or_else(|| config_int_assign(text, "managed_mixed_port"))
}

/// 代理客户端配置与默认目录（对齐旧版 services/clash.py）。
#[derive(Clone, Default)]
struct ClashCfg {
    secret: String,
    controller: String,
    pipe_cfg: String,
    port: u16,
    client_hint: String,
}

const CLASH_CLIENTS: &[(&str, &str, &[&str], &[&str])] = &[
    // Rclash：配置在 %APPDATA%\Rclash\runtime\runtime_config.yaml，核心为 concord.exe，
    // 控制 API 使用随机 external-controller 端口 + 每次启动生成的 secret。
    (
        "Rclash",
        "rclash_app.exe",
        &["%APPDATA%\\Rclash", "%LOCALAPPDATA%\\Rclash"],
        &[
            "runtime\\runtime_config.yaml",
            "runtime\\runtime_config.last_good.yaml",
            "runtime\\config.yaml",
            "preferences.toml",
        ],
    ),
    (
        "Clash Verge",
        "clash-verge.exe",
        &["%APPDATA%\\io.github.clash-verge-rev.clash-verge-rev", "%LOCALAPPDATA%\\io.github.clash-verge-rev.clash-verge-rev"],
        &["config.yaml", "clash-verge.yaml", "verge.yaml"],
    ),
    (
        "Clash for Windows",
        "clash for windows.exe",
        &["%USERPROFILE%\\.config\\clash"],
        &["config.yaml"],
    ),
    (
        "Mihomo Party",
        "mihomo-party.exe",
        &["%APPDATA%\\mihomo-party"],
        &["config.yaml", "config.yml"],
    ),
    (
        "Clash Nyanpasu",
        "clash-nyanpasu.exe",
        &["%APPDATA%\\moe.elaina.clash.nyanpasu"],
        &["config.yaml"],
    ),
    ("FlClash", "flclash.exe", &["%APPDATA%\\FlClash"], &["config.yaml"]),
];

fn expand_env_path(p: &str) -> std::path::PathBuf {
    let mut out = p.to_string();
    for var in ["APPDATA", "LOCALAPPDATA", "USERPROFILE"] {
        if let Ok(v) = std::env::var(var) {
            out = out.replace(&format!("%{var}%"), &v);
        }
    }
    std::path::PathBuf::from(out)
}

fn config_mtime(path: &std::path::Path) -> u64 {
    path.metadata()
        .ok()
        .and_then(|m| m.modified().ok())
        .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

fn load_clash_config() -> ClashCfg {
    // 同一台机器上可能留有旧 Clash Verge 配置和 Rclash 配置：选最近更新的客户端配置，
    // 同一客户端内按文件优先级依次补齐，避免旧客户端覆盖 Rclash 的动态控制端口。
    let mut best: Option<(u64, ClashCfg)> = None;
    for (who, _exe, dirs, files) in CLASH_CLIENTS {
        let mut cand = ClashCfg {
            client_hint: (*who).to_string(),
            ..Default::default()
        };
        let mut newest = 0u64;
        let mut any = false;
        for d in *dirs {
            let dir = expand_env_path(d);
            if !dir.is_dir() {
                continue;
            }
            for f in *files {
                let path = dir.join(f);
                let Ok(text) = std::fs::read_to_string(&path) else {
                    continue;
                };
                let mut used = false;
                if let Some(s) = yaml_scalar(&text, "secret") {
                    if cand.secret.is_empty() {
                        cand.secret = s;
                    }
                    used = true;
                }
                if let Some(s) = yaml_scalar(&text, "external-controller") {
                    if cand.controller.is_empty() {
                        cand.controller = s;
                    }
                    used = true;
                }
                if let Some(s) = yaml_scalar(&text, "external-controller-pipe") {
                    if cand.pipe_cfg.is_empty() {
                        cand.pipe_cfg = s;
                    }
                    used = true;
                }
                if cand.port == 0 {
                    if let Some(p) = parse_proxy_port(&text) {
                        cand.port = p;
                        used = true;
                    }
                }
                if used {
                    any = true;
                    newest = newest.max(config_mtime(&path));
                }
            }
        }
        if any && best.as_ref().map(|(t, _)| newest > *t).unwrap_or(true) {
            best = Some((newest, cand));
        }
    }
    let mut c = best.map(|(_, cfg)| cfg).unwrap_or_default();
    if c.port == 0 {
        c.port = 7897;
    }
    c
}

mod sysproxy {
    use std::ffi::c_void;
    use windows::Win32::Foundation::ERROR_SUCCESS;
    use windows::Win32::System::Registry::{
        HKEY, HKEY_CURRENT_USER, KEY_READ, KEY_SET_VALUE, REG_DWORD, REG_SZ, REG_VALUE_TYPE,
        RegCloseKey, RegOpenKeyExW, RegQueryValueExW, RegSetValueExW,
    };
    use windows::core::PCWSTR;

    const INET_KEY: &str = r"Software\Microsoft\Windows\CurrentVersion\Internet Settings";

    #[derive(Clone, Debug, Default, PartialEq)]
    pub struct ProxySnapshot {
        pub enabled: bool,
        pub server: String,
        pub override_raw: String,
    }

    #[link(name = "wininet")]
    unsafe extern "system" {
        fn InternetSetOptionW(
            hinternet: *mut c_void,
            dwoption: u32,
            lpbuffer: *mut c_void,
            dwbufferlength: u32,
        ) -> i32;
    }

    fn wide(s: &str) -> Vec<u16> {
        s.encode_utf16().chain(std::iter::once(0)).collect()
    }

    fn notify_wininet() {
        unsafe {
            // INTERNET_OPTION_SETTINGS_CHANGED = 39, INTERNET_OPTION_REFRESH = 37
            InternetSetOptionW(std::ptr::null_mut(), 39, std::ptr::null_mut(), 0);
            InternetSetOptionW(std::ptr::null_mut(), 37, std::ptr::null_mut(), 0);
        }
    }

    pub fn read_enabled() -> bool {
        unsafe {
            let mut hkey = HKEY::default();
            let key = wide(INET_KEY);
            if RegOpenKeyExW(HKEY_CURRENT_USER, PCWSTR(key.as_ptr()), None, KEY_READ, &mut hkey)
                != ERROR_SUCCESS
            {
                return false;
            }
            let name = wide("ProxyEnable");
            let mut val: u32 = 0;
            let mut size = std::mem::size_of::<u32>() as u32;
            let mut ty = REG_VALUE_TYPE::default();
            let res = RegQueryValueExW(
                hkey,
                PCWSTR(name.as_ptr()),
                None,
                Some(&mut ty),
                Some(&mut val as *mut u32 as *mut u8),
                Some(&mut size),
            );
            let _ = RegCloseKey(hkey);
            res == ERROR_SUCCESS && ty == REG_DWORD && val != 0
        }
    }

    fn read_sz_raw(name: &str) -> String {
        unsafe {
            let mut hkey = HKEY::default();
            let key = wide(INET_KEY);
            if RegOpenKeyExW(HKEY_CURRENT_USER, PCWSTR(key.as_ptr()), None, KEY_READ, &mut hkey)
                != ERROR_SUCCESS
            {
                return String::new();
            }
            let name = wide(name);
            let mut ty = REG_VALUE_TYPE::default();
            let mut size: u32 = 0;
            let mut res = RegQueryValueExW(
                hkey,
                PCWSTR(name.as_ptr()),
                None,
                Some(&mut ty),
                None,
                Some(&mut size),
            );
            let mut out = String::new();
            if res == ERROR_SUCCESS && ty == REG_SZ && size >= 2 {
                let mut buf = vec![0u16; (size as usize) / 2 + 1];
                res = RegQueryValueExW(
                    hkey,
                    PCWSTR(name.as_ptr()),
                    None,
                    Some(&mut ty),
                    Some(buf.as_mut_ptr() as *mut u8),
                    Some(&mut size),
                );
                if res == ERROR_SUCCESS {
                    let len = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
                    out = String::from_utf16_lossy(&buf[..len]);
                }
            }
            let _ = RegCloseKey(hkey);
            out
        }
    }

    /// 读取 ProxyServer（如 127.0.0.1:7897）；旧版系统代理磁贴开启时直接显示它。
    pub fn read_server() -> String {
        read_sz_raw("ProxyServer")
    }

    pub fn read_snapshot() -> ProxySnapshot {
        ProxySnapshot {
            enabled: read_enabled(),
            server: read_server(),
            override_raw: read_sz_raw("ProxyOverride"),
        }
    }

    /// 写回注册表；server/override 传 None 表示保留原值（兼容旧版只开关 ProxyEnable 的行为）。
    fn write_raw(enable: bool, server: Option<&str>, override_raw: Option<&str>) -> bool {
        unsafe {
            let mut hkey = HKEY::default();
            let key = wide(INET_KEY);
            let want = KEY_READ | KEY_SET_VALUE;
            if RegOpenKeyExW(HKEY_CURRENT_USER, PCWSTR(key.as_ptr()), None, want, &mut hkey)
                != ERROR_SUCCESS
            {
                return false;
            }
            let name_enable = wide("ProxyEnable");
            let val: u32 = if enable { 1 } else { 0 };
            let bytes = val.to_ne_bytes();
            let mut ok = RegSetValueExW(
                hkey,
                PCWSTR(name_enable.as_ptr()),
                None,
                REG_DWORD,
                Some(&bytes),
            ) == ERROR_SUCCESS;
            if ok {
                if let Some(server) = server {
                    let name_server = wide("ProxyServer");
                    let wide_val = wide(server);
                    let server_bytes = std::slice::from_raw_parts(
                        wide_val.as_ptr() as *const u8,
                        wide_val.len() * std::mem::size_of::<u16>(),
                    );
                    ok = RegSetValueExW(
                        hkey,
                        PCWSTR(name_server.as_ptr()),
                        None,
                        REG_SZ,
                        Some(server_bytes),
                    ) == ERROR_SUCCESS;
                }
            }
            if ok {
                if let Some(override_raw) = override_raw {
                    let name_override = wide("ProxyOverride");
                    let wide_val = wide(override_raw);
                    let override_bytes = std::slice::from_raw_parts(
                        wide_val.as_ptr() as *const u8,
                        wide_val.len() * std::mem::size_of::<u16>(),
                    );
                    ok = RegSetValueExW(
                        hkey,
                        PCWSTR(name_override.as_ptr()),
                        None,
                        REG_SZ,
                        Some(override_bytes),
                    ) == ERROR_SUCCESS;
                }
            }
            let _ = RegCloseKey(hkey);
            if ok {
                notify_wininet();
            }
            ok
        }
    }

    pub fn write_enabled(enable: bool, port: u16) -> bool {
        if enable {
            write_raw(true, Some(&format!("127.0.0.1:{port}")), None)
        } else {
            write_raw(false, None, None)
        }
    }

    /// 对齐 Rclash Windows apply_proxy：同时写入服务器与合并后的绕过列表。
    pub fn apply_proxy(host: &str, port: u16, bypass: &[String]) -> bool {
        let server = format!("{host}:{port}");
        let override_raw = bypass.join(";");
        write_raw(true, Some(&server), Some(&override_raw))
    }

    /// 对齐 Rclash restore_snapshot（Windows 单 NIC 快照）。
    pub fn restore_proxy_values(enabled: bool, server: &str, override_raw: &str) -> bool {
        write_raw(enabled, Some(server), Some(override_raw))
    }
}

/// Rclash 的 CrashSafeSystemProxy 在 runtime 目录维护 sysproxy_backup.json + sysproxy_dirty.lock，
/// 并在 preferences.toml 记录 sysproxy_enabled。只改注册表会让 Rclash 的快照/恢复错误覆盖外部开关，
/// 所以检测到 Rclash 时同步写这三处，让 Rclash 自身的退出清理与崩溃恢复保持同一份状态。
mod rclash_sysproxy {
    use super::sysproxy;
    use serde_json::{Value, json};
    use std::collections::HashSet;
    use std::net::Ipv4Addr;
    use std::path::{Path, PathBuf};
    use std::time::{SystemTime, UNIX_EPOCH};

    const DEFAULT_BYPASS: &[&str] = &[
        "localhost",
        "127.0.0.1",
        "::1",
        "*.local",
        "10.0.0.0/8",
        "172.16.0.0/12",
        "192.168.0.0/16",
    ];

    struct RclashPaths {
        prefs: PathBuf,
        runtime: PathBuf,
        backup: PathBuf,
        lock: PathBuf,
    }

    fn now_secs() -> u64 {
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_secs())
            .unwrap_or(0)
    }

    fn locate() -> Option<RclashPaths> {
        for dir in ["%APPDATA%\\Rclash", "%LOCALAPPDATA%\\Rclash"] {
            let dir = super::expand_env_path(dir);
            let prefs = dir.join("preferences.toml");
            if prefs.is_file() {
                let runtime = dir.join("runtime");
                return Some(RclashPaths {
                    prefs,
                    backup: runtime.join("sysproxy_backup.json"),
                    lock: runtime.join("sysproxy_dirty.lock"),
                    runtime,
                });
            }
        }
        None
    }

    pub fn is_active(cfg: &super::ClashCfg, procs: &HashSet<String>) -> bool {
        cfg.client_hint == "Rclash"
            || procs.iter().any(|p| {
                matches!(
                    p.to_ascii_lowercase().as_str(),
                    "rclash_app.exe" | "rclash_service.exe"
                )
            })
    }

    fn atomic_write(path: &Path, bytes: &[u8]) -> bool {
        if let Some(parent) = path.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        let tmp = path.with_file_name(format!(
            "{}.wisland.tmp",
            path.file_name().and_then(|n| n.to_str()).unwrap_or("tmp")
        ));
        let _ = std::fs::remove_file(&tmp);
        if std::fs::write(&tmp, bytes).is_err() {
            return false;
        }
        if std::fs::rename(&tmp, path).is_ok() {
            return true;
        }
        let ok = std::fs::write(path, bytes).is_ok();
        let _ = std::fs::remove_file(&tmp);
        ok
    }

    /// 读取 preferences.toml 顶层字符串数组（如 sysproxy_bypass），保留 TOML 里的 `\` 转义。
    fn parse_toml_string_array(text: &str, key: &str) -> Option<Vec<String>> {
        let lines: Vec<&str> = text.lines().collect();
        for (i, raw) in lines.iter().enumerate() {
            let line = raw.trim_start();
            if line.starts_with('[') {
                break;
            }
            let Some(rest) = line.strip_prefix(key) else {
                continue;
            };
            let Some(after_eq) = rest.trim_start().strip_prefix('=') else {
                continue;
            };
            let mut block = after_eq.to_string();
            let mut j = i;
            while !block.contains(']') && j + 1 < lines.len() {
                j += 1;
                block.push('\n');
                block.push_str(lines[j]);
            }
            let inner = &block[..block.find(']')?];
            let mut out = Vec::new();
            let mut chars = inner.chars().peekable();
            while let Some(c) = chars.next() {
                if c == '"' {
                    let mut s = String::new();
                    while let Some(ch) = chars.next() {
                        match ch {
                            '\\' => {
                                if let Some(esc) = chars.next() {
                                    match esc {
                                        'n' => s.push('\n'),
                                        't' => s.push('\t'),
                                        'r' => s.push('\r'),
                                        '\\' => s.push('\\'),
                                        '"' => s.push('"'),
                                        other => {
                                            s.push('\\');
                                            s.push(other);
                                        }
                                    }
                                }
                            }
                            '"' => break,
                            other => s.push(other),
                        }
                    }
                    out.push(s);
                } else if c == '\'' {
                    let mut s = String::new();
                    for ch in chars.by_ref() {
                        if ch == '\'' {
                            break;
                        }
                        s.push(ch);
                    }
                    out.push(s);
                }
            }
            return Some(out);
        }
        None
    }

    /// 只改顶层 sysproxy_enabled，不重排或解析其余 TOML（保留注释/表顺序/换行风格）。
    fn write_prefs_enabled(prefs: &Path, enabled: bool) -> bool {
        let Ok(text) = std::fs::read_to_string(prefs) else {
            return false;
        };
        let replacement = format!("sysproxy_enabled = {enabled}");
        let mut out = String::with_capacity(text.len() + 32);
        let mut replaced = false;
        let mut in_section = false;
        for raw in text.split_inclusive('\n') {
            let body = raw.trim_end_matches(['\r', '\n']);
            let trimmed = body.trim_start();
            if !in_section && trimmed.starts_with('[') {
                in_section = true;
            }
            if !in_section && trimmed.starts_with("sysproxy_enabled") {
                if trimmed
                    .strip_prefix("sysproxy_enabled")
                    .is_some_and(|rest| rest.trim_start().starts_with('='))
                {
                    let nl = if raw.ends_with("\r\n") {
                        "\r\n"
                    } else if raw.ends_with('\n') {
                        "\n"
                    } else {
                        ""
                    };
                    out.push_str(&replacement);
                    out.push_str(nl);
                    replaced = true;
                    continue;
                }
            }
            out.push_str(raw);
        }
        if !replaced {
            let mut with_line = String::with_capacity(out.len() + replacement.len() + 2);
            let mut inserted = false;
            let mut in_sec = false;
            for raw in out.split_inclusive('\n') {
                let trimmed = raw.trim_start();
                if !inserted && !in_sec && trimmed.starts_with('[') {
                    with_line.push_str(&replacement);
                    with_line.push('\n');
                    inserted = true;
                }
                if trimmed.starts_with('[') {
                    in_sec = true;
                }
                with_line.push_str(raw);
            }
            if !inserted {
                if !with_line.is_empty() && !with_line.ends_with('\n') {
                    with_line.push('\n');
                }
                with_line.push_str(&replacement);
                with_line.push('\n');
            }
            out = with_line;
        }
        atomic_write(prefs, out.as_bytes())
    }

    fn json_string_array(v: Option<&Value>) -> Vec<String> {
        v.and_then(|x| x.as_array())
            .map(|arr| {
                arr.iter()
                    .filter_map(|x| x.as_str().map(str::to_owned))
                    .collect()
            })
            .unwrap_or_default()
    }

    fn backup_interfaces(path: &Path) -> Option<Vec<Value>> {
        let raw = std::fs::read_to_string(path).ok()?;
        let value: Value = serde_json::from_str(&raw).ok()?;
        Some(
            value
                .get("interfaces")?
                .as_array()?
                .iter()
                .cloned()
                .collect(),
        )
    }

    fn backup_original_bypass(path: &Path) -> Option<Vec<String>> {
        let interfaces = backup_interfaces(path)?;
        Some(json_string_array(
            interfaces.first().and_then(|nic| nic.get("bypass_domains")),
        ))
    }

    fn restore_from_backup(path: &Path) -> Option<bool> {
        let interfaces = backup_interfaces(path)?;
        let Some(nic) = interfaces.first() else {
            return Some(sysproxy::write_enabled(false, 0));
        };
        let enabled = nic
            .get("http_enabled")
            .and_then(|v| v.as_bool())
            .unwrap_or(false);
        let host = nic
            .get("http_server")
            .and_then(|v| v.as_str())
            .unwrap_or("");
        let port = nic
            .get("http_port")
            .and_then(|v| v.as_u64())
            .unwrap_or(0) as u16;
        let server = if !host.is_empty() && port > 0 {
            format!("{host}:{port}")
        } else {
            String::new()
        };
        let bypass = json_string_array(nic.get("bypass_domains")).join(";");
        Some(sysproxy::restore_proxy_values(enabled, &server, &bypass))
    }

    fn expand_ipv4(rule: &str, add: &mut impl FnMut(String)) {
        let cidr = rule
            .split_once('/')
            .and_then(|(ip, bits)| Some((ip.parse::<Ipv4Addr>().ok()?, bits.parse::<u8>().ok()?)));
        let Some((ip, bits @ 0..=32)) = cidr else {
            add(rule.to_owned());
            return;
        };
        // 与 Rclash windows_bypass::expand_ipv4 一致：/8 只展开被覆盖的那个字节。
        let mut octets = ip.octets();
        let index = usize::from(bits.saturating_sub(1) / 8);
        let count = 1u16 << ((index + 1) * 8 - usize::from(bits));
        let first = u16::from(octets[index]) & !(count - 1);
        for value in first..first + count {
            octets[index] = value as u8;
            let [a, b, c, d] = octets;
            add(match index {
                0 => format!("{a}.*"),
                1 => format!("{a}.{b}.*"),
                2 => format!("{a}.{b}.{c}.*"),
                _ => format!("{a}.{b}.{c}.{d}"),
            });
        }
    }

    fn merge_bypass(configured: &[String], original: &[String], add_windows_defaults: bool) -> Vec<String> {
        let mut seen = HashSet::new();
        let mut result = Vec::new();
        let mut add = |rule: String| {
            if !rule.is_empty() && seen.insert(rule.to_ascii_lowercase()) {
                result.push(rule);
            }
        };
        for raw in original.iter().chain(configured.iter()) {
            for rule in raw.split(';') {
                let rule = rule.trim();
                if !rule.is_empty() {
                    expand_ipv4(rule, &mut add);
                }
            }
        }
        if add_windows_defaults {
            add("127.*".into());
            add("<local>".into());
        }
        result
    }

    fn is_local_proxy_server(server: &str, port: u16) -> bool {
        let Some((host, p)) = server.rsplit_once(':') else {
            return false;
        };
        let host = host.trim().trim_start_matches('[').trim_end_matches(']');
        matches!(host, "127.0.0.1" | "localhost" | "::1")
            && p.trim().parse::<u16>().ok() == Some(port)
    }

    fn enable(paths: &RclashPaths, port: u16) -> bool {
        let _ = std::fs::create_dir_all(&paths.runtime);
        let prefs_text = std::fs::read_to_string(&paths.prefs).unwrap_or_default();
        let default_bypass: Vec<String> = DEFAULT_BYPASS.iter().map(|s| s.to_string()).collect();
        let configured = parse_toml_string_array(&prefs_text, "sysproxy_bypass")
            .unwrap_or_else(|| default_bypass.clone());
        let add_windows_defaults = configured == default_bypass;

        let existing_backup = backup_original_bypass(&paths.backup);
        let has_existing = paths.lock.exists() && existing_backup.is_some();
        let mut rollback_snapshot = None;
        let original = if has_existing {
            existing_backup.unwrap_or_default()
        } else {
            let snap = sysproxy::read_snapshot();
            // 旧版 Wisland 只写注册表留下的“已开启但无备份”状态不能当成用户的原始开启态，
            // 否则关闭时会把代理恢复成开启；若当前指向本地代理端口，按关闭态记录快照。
            let captured_enabled =
                if snap.enabled && is_local_proxy_server(&snap.server, port) {
                    false
                } else {
                    snap.enabled
                };
            let (host, server_port) = snap
                .server
                .rsplit_once(':')
                .map(|(h, p)| (h.to_string(), p.parse::<u16>().unwrap_or(0)))
                .unwrap_or((snap.server.clone(), 0));
            let bypass_domains: Vec<String> = snap
                .override_raw
                .split(';')
                .map(str::to_owned)
                .collect();
            let backup = json!({
                "schema_version": 1,
                "captured_at_secs": now_secs(),
                "interfaces": [{
                    "interface_name": "HKCU-InternetSettings",
                    "http_enabled": captured_enabled,
                    "http_server": host,
                    "http_port": server_port,
                    "https_enabled": false,
                    "https_server": "",
                    "https_port": 0,
                    "socks_enabled": false,
                    "socks_server": "",
                    "socks_port": 0,
                    "bypass_domains": bypass_domains,
                }],
            });
            let Ok(bytes) = serde_json::to_vec_pretty(&backup) else {
                return false;
            };
            if !atomic_write(&paths.backup, &bytes) {
                return false;
            }
            rollback_snapshot = Some(snap);
            bypass_domains
        };

        let effective_bypass = merge_bypass(&configured, &original, add_windows_defaults);
        let lock = json!({
            "pid": std::process::id(),
            "host": "127.0.0.1",
            "port": port,
            "created_at_secs": now_secs(),
        });
        let Ok(lock_bytes) = serde_json::to_vec_pretty(&lock) else {
            if let Some(snap) = &rollback_snapshot {
                let _ = std::fs::remove_file(&paths.lock);
                let _ = std::fs::remove_file(&paths.backup);
                let _ = sysproxy::restore_proxy_values(snap.enabled, &snap.server, &snap.override_raw);
            }
            return false;
        };
        if !atomic_write(&paths.lock, &lock_bytes) {
            if let Some(snap) = &rollback_snapshot {
                let _ = std::fs::remove_file(&paths.lock);
                let _ = std::fs::remove_file(&paths.backup);
                let _ = sysproxy::restore_proxy_values(snap.enabled, &snap.server, &snap.override_raw);
            }
            return false;
        }
        if !sysproxy::apply_proxy("127.0.0.1", port, &effective_bypass) {
            if let Some(snap) = &rollback_snapshot {
                let _ = sysproxy::restore_proxy_values(snap.enabled, &snap.server, &snap.override_raw);
                let _ = std::fs::remove_file(&paths.lock);
                let _ = std::fs::remove_file(&paths.backup);
            }
            return false;
        }
        let _ = write_prefs_enabled(&paths.prefs, true);
        true
    }

    fn disable(paths: &RclashPaths, port: u16) -> bool {
        let ok = match restore_from_backup(&paths.backup) {
            Some(ok) => ok,
            None => sysproxy::write_enabled(false, port),
        };
        if ok {
            let _ = std::fs::remove_file(&paths.lock);
            let _ = std::fs::remove_file(&paths.backup);
            let _ = write_prefs_enabled(&paths.prefs, false);
        }
        ok
    }

    /// 仅在找到 Rclash 配置目录时返回 Some；false 表示写注册表/文件失败。
    pub fn set_enabled(turn_on: bool, port: u16) -> Option<bool> {
        let paths = locate()?;
        Some(if turn_on {
            enable(&paths, port)
        } else {
            disable(&paths, port)
        })
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        #[test]
        fn parse_bypass_array_handles_multiline() {
            let text = r#"schema_version = 2
sysproxy_enabled = false
sysproxy_bypass = [
    "localhost",
    "127.0.0.1",
    "::1",
    "10.0.0.0/8",
]
tun_enabled = false
"#;
            assert_eq!(
                parse_toml_string_array(text, "sysproxy_bypass"),
                Some(vec![
                    "localhost".to_string(),
                    "127.0.0.1".to_string(),
                    "::1".to_string(),
                    "10.0.0.0/8".to_string(),
                ])
            );
        }

        #[test]
        fn write_prefs_only_touches_sysproxy_enabled() {
            let dir = std::env::temp_dir().join(format!(
                "wisland-rclash-test-{}-{}",
                std::process::id(),
                now_secs()
            ));
            let _ = std::fs::create_dir_all(&dir);
            let prefs = dir.join("preferences.toml");
            let original = "schema_version = 2\nmanaged_mixed_port = 7897\nsysproxy_enabled = false\nsysproxy_bypass = [\n    \"localhost\",\n]\n\n[custom_theme.light]\n";
            std::fs::write(&prefs, original).unwrap();
            assert!(write_prefs_enabled(&prefs, true));
            let updated = std::fs::read_to_string(&prefs).unwrap();
            assert!(updated.contains("sysproxy_enabled = true\n"));
            assert!(updated.contains("managed_mixed_port = 7897\n"));
            assert!(updated.contains("    \"localhost\",\n"));
            assert!(updated.contains("[custom_theme.light]\n"));
            assert!(write_prefs_enabled(&prefs, false));
            let back = std::fs::read_to_string(&prefs).unwrap();
            assert!(back.contains("sysproxy_enabled = false\n"));
            let _ = std::fs::remove_dir_all(&dir);
        }

        #[test]
        fn merge_bypass_dedups_and_expands_private_ranges() {
            let original = [
                "*.ts.net",
                "<LOCAL>",
                "192.168.*",
                "10.*",
            ]
            .map(String::from);
            let configured: Vec<String> = DEFAULT_BYPASS.iter().map(|s| s.to_string()).collect();
            let rules = merge_bypass(&configured, &original, true);
            for rule in [
                "*.ts.net",
                "<local>",
                "127.*",
                "192.168.*",
                "10.*",
                "::1",
            ] {
                assert_eq!(
                    rules.iter().filter(|s| s.eq_ignore_ascii_case(rule)).count(),
                    1,
                    "rule {rule} in {rules:?}"
                );
            }
            assert!(rules.iter().any(|s| s == "172.16.*"));
            assert!(rules.iter().any(|s| s == "172.31.*"));
            assert!(!rules.iter().any(|s| s.contains('/')));
            assert!(!rules.iter().any(|s| s == "172.15.*" || s == "172.32.*"));
        }

        #[test]
        fn backup_json_matches_rclash_schema() {
            let dir = std::env::temp_dir().join(format!(
                "wisland-rclash-backup-{}-{}",
                std::process::id(),
                now_secs()
            ));
            let _ = std::fs::create_dir_all(&dir);
            let path = dir.join("sysproxy_backup.json");
            let doc = json!({
                "schema_version": 1,
                "captured_at_secs": 123,
                "interfaces": [{
                    "interface_name": "HKCU-InternetSettings",
                    "http_enabled": false,
                    "http_server": "127.0.0.1",
                    "http_port": 7890,
                    "https_enabled": false,
                    "https_server": "",
                    "https_port": 0,
                    "socks_enabled": false,
                    "socks_server": "",
                    "socks_port": 0,
                    "bypass_domains": ["localhost", "::1"],
                }],
            });
            std::fs::write(&path, serde_json::to_vec_pretty(&doc).unwrap()).unwrap();
            assert_eq!(
                backup_original_bypass(&path),
                Some(vec!["localhost".to_string(), "::1".to_string()])
            );
            let _ = std::fs::remove_dir_all(&dir);
        }
    }
}

const COMMON_PORTS: &[u16] = &[9090, 9097, 9091, 6170, 9095, 6756, 7890];
const SKIP_GROUPS: &[&str] = &["GLOBAL", "DIRECT", "REJECT", "REJECT-DROP", "PASS", "COMPATIBLE"];
const GROUP_TYPES: &[&str] = &["Selector", "URLTest", "Fallback", "LoadBalance", "Relay"];
const DELAY_URL: &str = "http://www.gstatic.com/generate_204";

fn find_pipe(configured: &str) -> Option<String> {
    let normalized = configured.replace('/', "\\");
    let base = normalized.rsplit('\\').next().unwrap_or("").to_string();
    let mut fallback: Option<String> = None;
    if let Ok(rd) = std::fs::read_dir(r"\\.\pipe") {
        for entry in rd.flatten() {
            let name = entry.file_name().to_string_lossy().to_string();
            if !base.is_empty() && name == base {
                return Some(format!(r"\\.\pipe\{name}"));
            }
            let lower = name.to_ascii_lowercase();
            if fallback.is_none()
                && lower.starts_with("verge-mihomo")
                && !lower.starts_with("clash-verge-service")
            {
                fallback = Some(format!(r"\\.\pipe\{name}"));
            }
        }
    }
    fallback
}

fn http_complete(buf: &[u8]) -> bool {
    let Some(pos) = buf.windows(4).position(|w| w == b"\r\n\r\n") else {
        return false;
    };
    let head = String::from_utf8_lossy(&buf[..pos]).to_ascii_lowercase();
    let body = &buf[pos + 4..];
    if head.contains("transfer-encoding: chunked") {
        return body.ends_with(b"0\r\n\r\n");
    }
    for line in head.lines() {
        if let Some(v) = line.strip_prefix("content-length:") {
            if let Ok(n) = v.trim().parse::<usize>() {
                return body.len() >= n;
            }
        }
    }
    let status_line = head.lines().next().unwrap_or("");
    let parts: Vec<&str> = status_line.split_whitespace().collect();
    matches!(parts.get(1).copied(), Some("204") | Some("304"))
}

fn dechunk(data: &[u8]) -> Vec<u8> {
    let mut out = Vec::new();
    let mut i = 0usize;
    while i + 2 <= data.len() {
        let Some(rel) = data[i..].windows(2).position(|w| w == b"\r\n") else {
            break;
        };
        let j = i + rel;
        let line = String::from_utf8_lossy(&data[i..j]);
        let hex = line.split(';').next().unwrap_or("").trim();
        let Ok(size) = usize::from_str_radix(hex, 16) else {
            break;
        };
        if size == 0 {
            break;
        }
        let start = j + 2;
        let end = (start + size).min(data.len());
        out.extend_from_slice(&data[start..end]);
        i = (end + 2).min(data.len());
    }
    out
}

fn parse_http_response(raw: &[u8]) -> Result<(u16, Vec<u8>), String> {
    let Some(pos) = raw.windows(4).position(|w| w == b"\r\n\r\n") else {
        return Err("响应不完整".into());
    };
    let head = String::from_utf8_lossy(&raw[..pos]);
    let mut lines = head.split("\r\n");
    let status_line = lines.next().unwrap_or("");
    let mut parts = status_line.split_whitespace();
    let _ver = parts.next();
    let status: u16 = parts
        .next()
        .and_then(|s| s.parse().ok())
        .ok_or_else(|| "响应格式错误".to_string())?;
    let mut chunked = false;
    let mut content_len: Option<usize> = None;
    for ln in lines {
        let Some((k, v)) = ln.split_once(':') else {
            continue;
        };
        let k = k.trim().to_ascii_lowercase();
        let v = v.trim();
        if k == "transfer-encoding" && v.to_ascii_lowercase().contains("chunked") {
            chunked = true;
        } else if k == "content-length" {
            content_len = v.parse().ok();
        }
    }
    let mut body = raw[pos + 4..].to_vec();
    if chunked {
        body = dechunk(&body);
    } else if let Some(n) = content_len {
        body.truncate(n.min(body.len()));
    }
    Ok((status, body))
}

/// 在 Windows 命名管道上手写 HTTP/1.1（mihomo external-controller-pipe）。
fn pipe_request(
    pipe: &str,
    method: &str,
    path: &str,
    secret: &str,
    body: Option<&[u8]>,
) -> Result<(u16, Vec<u8>), String> {
    use std::io::{Read, Write};
    let mut req = format!(
        "{method} {path} HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\nAccept: application/json\r\n"
    );
    if !secret.is_empty() {
        req.push_str(&format!("Authorization: Bearer {secret}\r\n"));
    }
    if let Some(b) = body {
        req.push_str("Content-Type: application/json\r\n");
        req.push_str(&format!("Content-Length: {}\r\n", b.len()));
    }
    req.push_str("\r\n");
    let mut data = req.into_bytes();
    if let Some(b) = body {
        data.extend_from_slice(b);
    }
    let mut file = None;
    for attempt in 0..6 {
        match std::fs::OpenOptions::new().read(true).write(true).open(pipe) {
            Ok(f) => {
                file = Some(f);
                break;
            }
            Err(e) => {
                let code = e.raw_os_error().unwrap_or(0);
                if code == 231 || code == 16 {
                    std::thread::sleep(Duration::from_millis(50 * (attempt + 1)));
                    continue;
                }
                return Err(format!("pipe open: {e}"));
            }
        }
    }
    let mut f = file.ok_or_else(|| "管道忙".to_string())?;
    f.write_all(&data).map_err(|e| format!("pipe write: {e}"))?;
    let mut buf = Vec::new();
    let mut chunk = [0u8; 65536];
    loop {
        match f.read(&mut chunk) {
            Ok(0) => break,
            Ok(n) => {
                buf.extend_from_slice(&chunk[..n]);
                if http_complete(&buf) {
                    break;
                }
            }
            Err(e) => {
                if buf.is_empty() {
                    return Err(format!("pipe read: {e}"));
                }
                break;
            }
        }
    }
    parse_http_response(&buf)
}

#[derive(Clone, Debug)]
enum ClashTransport {
    Pipe(String),
    Http(String),
}

fn url_encode(s: &str) -> String {
    let mut out = String::new();
    for b in s.as_bytes() {
        match *b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                out.push(*b as char)
            }
            _ => out.push_str(&format!("%{:02X}", b)),
        }
    }
    out
}

fn clash_request(
    t: &ClashTransport,
    secret: &str,
    method: &str,
    path: &str,
    body: Option<&serde_json::Value>,
) -> Result<serde_json::Value, String> {
    use std::io::Read;
    let body_bytes = body.map(|v| serde_json::to_vec(v).unwrap_or_default());
    let (status, data) = match t {
        ClashTransport::Pipe(pipe) => {
            pipe_request(pipe, method, path, secret, body_bytes.as_deref())?
        }
        ClashTransport::Http(base) => {
            let url = format!("{base}{path}");
            let agent = ureq::AgentBuilder::new()
                .timeout_connect(Duration::from_millis(500))
                .timeout(Duration::from_secs(3))
                .build();
            let mut req = agent.request(method, &url);
            if !secret.is_empty() {
                req = req.set("Authorization", &format!("Bearer {secret}"));
            }
            if body_bytes.is_some() {
                req = req.set("Content-Type", "application/json");
            }
            let res = match &body_bytes {
                Some(bytes) => req.send_bytes(bytes),
                None => req.call(),
            };
            match res {
                Ok(r) => {
                    let st = r.status();
                    let mut buf = Vec::new();
                    let _ = r.into_reader().read_to_end(&mut buf);
                    (st, buf)
                }
                Err(ureq::Error::Status(code, r)) => {
                    let mut buf = Vec::new();
                    let _ = r.into_reader().read_to_end(&mut buf);
                    (code, buf)
                }
                Err(e) => return Err(format!("HTTP 请求失败：{e}")),
            }
        }
    };
    if status == 401 {
        return Err("鉴权失败（secret）".into());
    }
    if status >= 400 {
        let msg = serde_json::from_slice::<serde_json::Value>(&data)
            .ok()
            .and_then(|v| v.get("message").and_then(|m| m.as_str()).map(|s| s.to_string()))
            .unwrap_or_default();
        return Err(format!("HTTP {status} {msg}").trim().to_string());
    }
    if data.is_empty() {
        return Ok(serde_json::Value::Null);
    }
    Ok(serde_json::from_slice(&data).unwrap_or(serde_json::Value::Null))
}

fn tcp_host_open(host: &str) -> bool {
    use std::net::{SocketAddr, TcpStream};
    let addr = host.trim_start_matches("http://").trim_end_matches('/');
    let Ok(sa) = addr.parse::<SocketAddr>() else {
        return false;
    };
    TcpStream::connect_timeout(&sa, Duration::from_millis(150)).is_ok()
}

fn normalize_controller(controller: &str) -> String {
    let mut host = controller.trim().to_string();
    if host.starts_with(':') {
        host = format!("127.0.0.1{host}");
    }
    host.replace("0.0.0.0", "127.0.0.1")
}

fn detect_clash_transport(cfg: &ClashCfg) -> Option<ClashTransport> {
    // 1) Verge 系命名管道最快，且不必先尝试可能超时的 HTTP 控制端口
    if let Some(pipe) = find_pipe(&cfg.pipe_cfg) {
        let t = ClashTransport::Pipe(pipe);
        if clash_request(&t, &cfg.secret, "GET", "/version", None).is_ok() {
            return Some(t);
        }
    }
    // 2) 配置里的 external-controller 或常见控制端口
    let mut bases: Vec<String> = Vec::new();
    if !cfg.controller.is_empty() {
        bases.push(format!("http://{}", normalize_controller(&cfg.controller)));
    }
    bases.push(format!("http://127.0.0.1:{}", cfg.port));
    for port in COMMON_PORTS {
        bases.push(format!("http://127.0.0.1:{port}"));
    }
    for base in bases {
        let host = base.trim_start_matches("http://").to_string();
        if !tcp_host_open(&host) {
            continue;
        }
        let t = ClashTransport::Http(base);
        if clash_request(&t, &cfg.secret, "GET", "/version", None).is_ok() {
            return Some(t);
        }
    }
    None
}

fn running_exes() -> std::collections::HashSet<String> {
    let mut names = std::collections::HashSet::new();
    let Ok(out) = Command::new("tasklist")
        .args(["/FO", "CSV", "/NH"])
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .creation_flags(0x08000000)
        .output()
    else {
        return names;
    };
    let text = String::from_utf8_lossy(&out.stdout);
    for line in text.lines() {
        let line = line.trim();
        if !line.starts_with('"') {
            continue;
        }
        let rest = &line[1..];
        if let Some(end) = rest.find('"') {
            let exe = rest[..end].trim().to_ascii_lowercase();
            if !exe.is_empty() {
                names.insert(exe);
            }
        }
    }
    names
}

fn process_match(procs: &std::collections::HashSet<String>) -> Option<String> {
    // Rclash 的界面进程是 rclash_app.exe，核心 sidecar 是 concord.exe；
    // 即使代理核心还没启动，只要界面/服务在运行也应识别为 Rclash。
    if procs.contains("rclash_app.exe")
        || procs.contains("rclash_service.exe")
        || procs.contains("concord.exe")
    {
        return Some("Rclash".to_string());
    }
    for (who, exe, _, _) in CLASH_CLIENTS {
        if procs.contains(*exe) {
            return Some((*who).to_string());
        }
    }
    let stems: std::collections::HashSet<String> = procs
        .iter()
        .map(|n| n.split('.').next().unwrap_or(n).to_string())
        .collect();
    for (who, exe, _, _) in CLASH_CLIENTS {
        if stems.contains(exe.split('.').next().unwrap_or(exe)) {
            return Some((*who).to_string());
        }
    }
    if procs.contains("v2rayn.exe") || procs.contains("v2ray.exe") {
        return Some("v2rayN".into());
    }
    None
}

fn guess_clash_client(
    procs: &std::collections::HashSet<String>,
    cfg: &ClashCfg,
    api: bool,
) -> String {
    if let Some(who) = process_match(procs) {
        return who;
    }
    if !cfg.client_hint.is_empty() {
        cfg.client_hint.clone()
    } else if api {
        "Mihomo".into()
    } else {
        String::new()
    }
}

#[derive(Clone, Default)]
struct ClashProxyInfo {
    group: String,
    node: String,
    nodes: Vec<String>,
    delay: Option<u32>,
}

fn last_delay(
    proxies: &serde_json::Map<String, serde_json::Value>,
    name: &str,
    depth: u8,
) -> Option<u32> {
    let p = proxies.get(name)?;
    if let Some(hist) = p.get("history").and_then(|v| v.as_array()) {
        if let Some(last) = hist.last() {
            if let Some(dl) = last.get("delay").and_then(|v| v.as_u64()) {
                if dl > 0 {
                    return Some(dl as u32);
                }
                let ty = p.get("type").and_then(|v| v.as_str()).unwrap_or("");
                if !GROUP_TYPES.contains(&ty) {
                    return None;
                }
            }
        }
    }
    if depth < 4 {
        if let Some(now) = p.get("now").and_then(|v| v.as_str()) {
            if !now.is_empty() {
                return last_delay(proxies, now, depth + 1);
            }
        }
    }
    None
}

fn fetch_proxies(
    t: &ClashTransport,
    secret: &str,
    mode: &str,
) -> Result<ClashProxyInfo, String> {
    let data = clash_request(t, secret, "GET", "/proxies", None)?;
    let proxies = data
        .get("proxies")
        .and_then(|v| v.as_object())
        .ok_or_else(|| "无代理数据".to_string())?;
    let glob = proxies.get("GLOBAL");
    let mut group = String::new();
    if mode == "global" && glob.is_some() {
        group = "GLOBAL".into();
    } else {
        let mut order: Vec<String> = Vec::new();
        if let Some(all) = glob.and_then(|g| g.get("all")).and_then(|v| v.as_array()) {
            for n in all {
                if let Some(s) = n.as_str() {
                    order.push(s.to_string());
                }
            }
        }
        if order.is_empty() {
            order.extend(proxies.keys().cloned());
        }
        for n in order {
            if SKIP_GROUPS.contains(&n.as_str()) {
                continue;
            }
            let ty = proxies
                .get(&n)
                .and_then(|p| p.get("type"))
                .and_then(|v| v.as_str())
                .unwrap_or("");
            if ty == "Selector" {
                group = n;
                break;
            }
        }
    }
    if group.is_empty() {
        return Ok(ClashProxyInfo::default());
    }
    let g = proxies.get(&group).and_then(|v| v.as_object());
    let node = g
        .and_then(|g| g.get("now"))
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .to_string();
    let nodes: Vec<String> = g
        .and_then(|g| g.get("all"))
        .and_then(|v| v.as_array())
        .map(|a| {
            a.iter()
                .filter_map(|v| v.as_str().map(|s| s.to_string()))
                .collect()
        })
        .unwrap_or_default();
    let delay = if node.is_empty() {
        None
    } else {
        last_delay(proxies, &node, 0)
    };
    Ok(ClashProxyInfo {
        group,
        node,
        nodes,
        delay,
    })
}

fn launch_clash_app() {
    let mut candidates: Vec<std::path::PathBuf> = Vec::new();
    // Rclash 优先（当前默认代理客户端），程序本体已迁到 DeskBox 常用/GitHub项目 下
    // 同时兼容仍在 LOCALAPPDATA / Program Files 的旧安装。
    if let Ok(home) = std::env::var("USERPROFILE") {
        candidates.push(
            std::path::PathBuf::from(&home)
                .join("DeskBox")
                .join("常用")
                .join("GitHub项目")
                .join("Rclash")
                .join("rclash_app.exe"),
        );
    }
    candidates.push(std::path::PathBuf::from(
        r"C:\Users\Plume\DeskBox\常用\GitHub项目\Rclash\rclash_app.exe",
    ));
    if let Ok(la) = std::env::var("LOCALAPPDATA") {
        candidates.push(
            std::path::PathBuf::from(&la)
                .join("Programs")
                .join("Rclash")
                .join("rclash_app.exe"),
        );
        candidates.push(
            std::path::PathBuf::from(&la)
                .join("Rclash")
                .join("rclash_app.exe"),
        );
    }
    if let Ok(pf) = std::env::var("ProgramFiles") {
        candidates.push(
            std::path::PathBuf::from(&pf)
                .join("Rclash")
                .join("rclash_app.exe"),
        );
    }
    if let Ok(pf) = std::env::var("ProgramFiles(x86)") {
        candidates.push(
            std::path::PathBuf::from(&pf)
                .join("Rclash")
                .join("rclash_app.exe"),
        );
    }
    // 保留旧 Clash Verge 兼容
    if let Ok(pf) = std::env::var("ProgramFiles") {
        candidates.push(
            std::path::PathBuf::from(&pf)
                .join("Clash Verge")
                .join("clash-verge.exe"),
        );
    }
    if let Ok(pf) = std::env::var("ProgramFiles(x86)") {
        candidates.push(
            std::path::PathBuf::from(&pf)
                .join("Clash Verge")
                .join("clash-verge.exe"),
        );
    }
    if let Ok(la) = std::env::var("LOCALAPPDATA") {
        candidates.push(
            std::path::PathBuf::from(&la)
                .join("Programs")
                .join("Clash Verge")
                .join("clash-verge.exe"),
        );
    }
    candidates.push(std::path::PathBuf::from(
        r"C:\Program Files\Clash Verge\clash-verge.exe",
    ));
    for p in candidates {
        if p.is_file() {
            let _ = Command::new(&p).spawn();
            return;
        }
    }
    let fallback = if expand_env_path("%APPDATA%\\Rclash").is_dir() {
        "rclash_app.exe"
    } else {
        "clash-verge.exe"
    };
    let _ = Command::new("cmd")
        .args(["/C", "start", "", fallback])
        .creation_flags(0x08000000)
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn();
}

fn proxy_thread(
    state: Arc<Mutex<ControlsState>>,
    version: Arc<AtomicU64>,
    rx: mpsc::Receiver<ProxyCmd>,
) {
    let mut cfg = load_clash_config();
    let mut cfg_at = Instant::now();
    let mut transport = detect_clash_transport(&cfg);
    let mut procs_at = Instant::now() - Duration::from_secs(10);
    let mut procs: std::collections::HashSet<String> = std::collections::HashSet::new();
    let mut last_totals: Option<(Instant, u64, u64)> = None;
    let mut proxy_info = ClashProxyInfo::default();
    let mut last_proxies_at = Instant::now() - Duration::from_secs(10);
    let mut last_mode = String::new();
    let mut last_poll = Instant::now() - Duration::from_secs(10);
    let mut last_ok = false;

    loop {
        let interval = if last_ok {
            Duration::from_secs(1)
        } else {
            Duration::from_secs(3)
        };
        let since_poll = last_poll.elapsed();
        let wait = if since_poll >= interval {
            Duration::from_millis(0)
        } else {
            (interval - since_poll).min(Duration::from_millis(250))
        };
        match rx.recv_timeout(wait) {
            Ok(cmd) => match cmd {
                ProxyCmd::Set(enable) => {
                    let port = cfg.port;
                    let rclash = if rclash_sysproxy::is_active(&cfg, &procs) {
                        rclash_sysproxy::set_enabled(enable, port)
                    } else {
                        None
                    };
                    let ok = match rclash {
                        Some(ok) => ok,
                        None => sysproxy::write_enabled(enable, port),
                    };
                    debug_log(format!(
                        "proxy set enable={enable} port={port} rclash={rclash:?} -> {ok}"
                    ));
                    let real = sysproxy::read_enabled();
                    let srv = sysproxy::read_server();
                    publish(&state, &version, |s| {
                        s.sysproxy_on = real;
                        s.clash_srv = srv;
                    });
                }
                ProxyCmd::Refresh => {
                    cfg = load_clash_config();
                    cfg_at = Instant::now();
                    transport = detect_clash_transport(&cfg);
                    last_poll = Instant::now() - Duration::from_secs(10);
                }
                ProxyCmd::SetMode(mode) => {
                    if let Some(t) = &transport {
                        let body = serde_json::json!({ "mode": mode });
                        if clash_request(t, &cfg.secret, "PATCH", "/configs", Some(&body)).is_ok() {
                            last_proxies_at = Instant::now() - Duration::from_secs(10);
                            last_poll = Instant::now() - Duration::from_secs(10);
                        }
                    }
                }
                ProxyCmd::SetTun(enable) => {
                    if let Some(t) = &transport {
                        let body = serde_json::json!({ "tun": { "enable": enable } });
                        if clash_request(t, &cfg.secret, "PATCH", "/configs", Some(&body)).is_ok() {
                            last_poll = Instant::now() - Duration::from_secs(10);
                        }
                    }
                }
                ProxyCmd::SelectNode { group, name } => {
                    if let Some(t) = &transport {
                        let path = format!("/proxies/{}", url_encode(&group));
                        let body = serde_json::json!({ "name": name });
                        if clash_request(t, &cfg.secret, "PUT", &path, Some(&body)).is_ok() {
                            last_proxies_at = Instant::now() - Duration::from_secs(10);
                            last_poll = Instant::now() - Duration::from_secs(10);
                        }
                    }
                }
                ProxyCmd::TestDelay(name) => {
                    if let Some(t) = transport.clone() {
                        let secret = cfg.secret.clone();
                        let st = state.clone();
                        let ver = version.clone();
                        std::thread::spawn(move || {
                            let path = format!(
                                "/proxies/{}/delay?timeout=3000&url={}",
                                url_encode(&name),
                                url_encode(DELAY_URL)
                            );
                            let dl = clash_request(&t, &secret, "GET", &path, None)
                                .ok()
                                .and_then(|v| v.get("delay").and_then(|d| d.as_u64()))
                                .map(|d| d as u32)
                                .filter(|d| *d > 0);
                            publish(&st, &ver, |s| {
                                if s.clash_node == name {
                                    s.clash_delay = dl;
                                }
                            });
                        });
                    }
                }
                ProxyCmd::OpenApp => {
                    launch_clash_app();
                }
            },
            Err(mpsc::RecvTimeoutError::Timeout) => {}
            Err(mpsc::RecvTimeoutError::Disconnected) => return,
        }

        if last_poll.elapsed() < interval {
            continue;
        }
        last_poll = Instant::now();

        if procs_at.elapsed() >= Duration::from_secs(8) {
            procs = running_exes();
            procs_at = Instant::now();
        }
        // 未连上核心时更勤快地重读配置：Rclash 每次启动核心都会写新的随机控制端口
        let cfg_interval = if transport.is_some() {
            Duration::from_secs(15)
        } else {
            Duration::from_secs(3)
        };
        if cfg_at.elapsed() >= cfg_interval {
            cfg = load_clash_config();
            cfg_at = Instant::now();
        }
        if transport.is_none() {
            transport = detect_clash_transport(&cfg);
        }
        let enabled = sysproxy::read_enabled();
        let srv = sysproxy::read_server();
        let mut success = false;

        if let Some(t) = transport.clone() {
            let poll_res = (|| -> Result<(String, bool, f64, f64, String, String, Vec<String>, Option<u32>), String> {
                let conf = clash_request(&t, &cfg.secret, "GET", "/configs", None)?;
                let mode = conf
                    .get("mode")
                    .and_then(|v| v.as_str())
                    .unwrap_or("")
                    .to_lowercase();
                let tun = conf
                    .get("tun")
                    .and_then(|v| v.get("enable"))
                    .and_then(|v| v.as_bool())
                    .unwrap_or(false);
                let conn = clash_request(&t, &cfg.secret, "GET", "/connections", None)
                    .unwrap_or(serde_json::Value::Null);
                let upt = conn.get("uploadTotal").and_then(|v| v.as_u64()).unwrap_or(0);
                let dnt = conn.get("downloadTotal").and_then(|v| v.as_u64()).unwrap_or(0);
                let now = Instant::now();
                let (mut up, mut down) = (0.0, 0.0);
                if let Some((pt, pu, pd)) = last_totals {
                    let dt = (now - pt).as_secs_f64().max(0.2);
                    if upt >= pu && dnt >= pd {
                        up = (upt - pu) as f64 / dt;
                        down = (dnt - pd) as f64 / dt;
                    }
                }
                last_totals = Some((now, upt, dnt));
                if now.duration_since(last_proxies_at).as_secs_f64() > 5.0 || last_mode != mode {
                    if let Ok(pi) = fetch_proxies(&t, &cfg.secret, &mode) {
                        proxy_info = pi;
                        last_proxies_at = now;
                        last_mode = mode.clone();
                    }
                }
                Ok((
                    mode,
                    tun,
                    up,
                    down,
                    proxy_info.group.clone(),
                    proxy_info.node.clone(),
                    proxy_info.nodes.clone(),
                    proxy_info.delay,
                ))
            })();
            match poll_res {
                Ok((mode, tun, up, down, group, node, nodes, delay)) => {
                    success = true;
                    last_ok = true;
                    let client = guess_clash_client(&procs, &cfg, true);
                    publish(&state, &version, |s| {
                        s.sysproxy_on = enabled;
                        s.clash_srv = srv.clone();
                        s.clash_running = true;
                        s.clash_api = true;
                        s.clash_client = client.clone();
                        s.clash_mode = mode;
                        s.clash_tun = tun;
                        s.clash_up = up;
                        s.clash_down = down;
                        s.clash_group = group;
                        s.clash_node = node;
                        s.clash_nodes = nodes;
                        s.clash_delay = delay;
                        s.clash_error.clear();
                    });
                }
                Err(e) => {
                    debug_log(format!("clash poll failed: {e}"));
                    transport = None;
                    last_totals = None;
                    proxy_info = ClashProxyInfo::default();
                    last_mode.clear();
                    last_proxies_at = Instant::now() - Duration::from_secs(10);
                }
            }
        }

        if !success {
            last_ok = false;
            let fallback = process_match(&procs);
            publish(&state, &version, |s| {
                s.sysproxy_on = enabled;
                s.clash_srv = srv.clone();
                s.clash_api = false;
                s.clash_up = 0.0;
                s.clash_down = 0.0;
                s.clash_tun = false;
                s.clash_mode.clear();
                s.clash_group.clear();
                s.clash_node.clear();
                s.clash_nodes.clear();
                s.clash_delay = None;
                match &fallback {
                    Some(c) => {
                        s.clash_running = true;
                        s.clash_client = c.clone();
                        s.clash_error.clear();
                    }
                    None => {
                        s.clash_running = false;
                        if s.clash_client.is_empty() {
                            s.clash_client = cfg.client_hint.clone();
                        }
                        s.clash_error = "代理客户端未运行".into();
                    }
                }
            });
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn clamp_and_flags_smoke() {
        let s = ControlsState::default();
        assert!(!s.audio_ready);
        assert!(s.brightness.is_none());
        assert!(s.volume >= 0.0 && s.volume <= 1.0);
    }

    #[test]
    fn proxy_port_parse_prefers_mixed_port() {
        assert_eq!(parse_proxy_port("mixed-port: 7897\nport: 7899\n"), Some(7897));
        assert_eq!(parse_proxy_port("port: 7899\n"), Some(7899));
        assert_eq!(parse_proxy_port("tun:\n  enable: false\n  port: 1\n"), None);
        assert_eq!(parse_proxy_port("mixed-port: 0\n"), None);
    }

    #[test]
    fn parse_rclash_runtime_and_preferences() {
        let runtime = "\
mixed-port: 7897
allow-lan: false
mode: rule
external-controller: 127.0.0.1:49675
secret: test-secret
tun:
  enable: false
";
        assert_eq!(parse_proxy_port(runtime), Some(7897));
        assert_eq!(
            yaml_scalar(runtime, "external-controller").as_deref(),
            Some("127.0.0.1:49675")
        );
        assert_eq!(yaml_scalar(runtime, "secret").as_deref(), Some("test-secret"));
        let prefs = "schema_version = 2\nmanaged_mixed_port = 7897\nsysproxy_enabled = false\n";
        assert_eq!(parse_proxy_port(prefs), Some(7897));
        assert_eq!(config_int_assign(prefs, "managed_mixed_port"), Some(7897));
    }

    #[test]
    fn monitors_do_not_crash() {
        let groups = enum_physical();
        let _count: usize = groups.iter().map(|g| g.len()).sum();
        destroy_physical(&groups);
    }
}