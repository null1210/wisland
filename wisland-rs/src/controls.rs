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
    pub bt_on: bool,
    pub bt_available: bool,
    /// Windows 系统代理（Internet Settings ProxyEnable）是否开启
    pub sysproxy_on: bool,
    /// 是否检测到 Clash Verge / mihomo 系客户端正在运行
    pub clash_running: bool,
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
            bt_on: false,
            bt_available: false,
            sysproxy_on: false,
            clash_running: false,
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
    use windows::Devices::Bluetooth::BluetoothAdapter;
    use windows::Devices::Radios::{Radio, RadioKind, RadioState};
    use windows::Win32::System::WinRT::{RO_INIT_MULTITHREADED, RoInitialize};

    struct RadioInfo {
        wifi_available: bool,
        wifi_on: bool,
        bt_available: bool,
        bt_on: bool,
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
            bt_available: false,
            bt_on: false,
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
                    "radio initial wifi={}/{} bt={}/{}",
                    info.wifi_available, info.wifi_on, info.bt_available, info.bt_on
                ));
                publish(&state, &version, |s| {
                    s.wifi_available = info.wifi_available;
                    s.wifi_on = info.wifi_on;
                    s.bt_available = info.bt_available;
                    s.bt_on = info.bt_on;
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
                    "radio poll wifi={}/{} bt={}/{}",
                    info.wifi_available, info.wifi_on, info.bt_available, info.bt_on
                ));
                publish(state, version, |s| {
                    s.wifi_available = info.wifi_available;
                    s.wifi_on = info.wifi_on;
                    s.bt_available = info.bt_available;
                    s.bt_on = info.bt_on;
                });
            }
            Err(e) => debug_log(format!("radio poll failed: {e:?}")),
        }
    }
}

fn radio_thread(state: Arc<Mutex<ControlsState>>, version: Arc<AtomicU64>, rx: mpsc::Receiver<RadioCmd>) {
    radio::run(state, version, rx);
}

// ───────────────────────────── 系统代理（Clash Verge） ─────────────────────────────

fn parse_proxy_port(text: &str) -> Option<u16> {
    let mut mixed: Option<u16> = None;
    let mut plain: Option<u16> = None;
    for raw in text.lines() {
        if raw.starts_with(' ') || raw.starts_with('\t') || raw.trim_start().starts_with('#') {
            continue;
        }
        let line = raw.split('#').next().unwrap_or("").trim();
        let parse = |prefix: &str| -> Option<u16> {
            line.strip_prefix(prefix)
                .and_then(|v| v.trim().parse::<u16>().ok())
                .filter(|p| *p > 0)
        };
        if let Some(p) = parse("mixed-port:") {
            mixed = Some(p);
        } else if let Some(p) = parse("port:") {
            plain = Some(p);
        }
    }
    mixed.or(plain)
}

fn clash_proxy_port() -> u16 {
    let mut dirs: Vec<std::path::PathBuf> = Vec::new();
    if let Ok(p) = std::env::var("APPDATA") {
        dirs.push(std::path::PathBuf::from(p).join("io.github.clash-verge-rev.clash-verge-rev"));
        dirs.push(std::path::PathBuf::from(std::env::var("APPDATA").unwrap_or_default()).join("mihomo-party"));
    }
    if let Ok(p) = std::env::var("LOCALAPPDATA") {
        dirs.push(std::path::PathBuf::from(p).join("io.github.clash-verge-rev.clash-verge-rev"));
    }
    if let Ok(p) = std::env::var("USERPROFILE") {
        dirs.push(std::path::PathBuf::from(p).join(".config").join("clash"));
    }
    for dir in dirs {
        for file in ["config.yaml", "clash-verge.yaml", "config.yml", "verge.yaml"] {
            if let Ok(text) = std::fs::read_to_string(dir.join(file)) {
                if let Some(p) = parse_proxy_port(&text) {
                    return p;
                }
            }
        }
    }
    7897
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

    pub fn write_enabled(enable: bool, port: u16) -> bool {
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
            if enable && ok {
                let name_server = wide("ProxyServer");
                let server = wide(&format!("127.0.0.1:{port}"));
                let server_bytes = std::slice::from_raw_parts(
                    server.as_ptr() as *const u8,
                    server.len() * std::mem::size_of::<u16>(),
                );
                ok = RegSetValueExW(
                    hkey,
                    PCWSTR(name_server.as_ptr()),
                    None,
                    REG_SZ,
                    Some(server_bytes),
                ) == ERROR_SUCCESS;
            }
            let _ = RegCloseKey(hkey);
            if ok {
                notify_wininet();
            }
            ok
        }
    }
}

fn clash_pipe_present() -> bool {
    if let Ok(rd) = std::fs::read_dir(r"\\.\pipe") {
        for entry in rd.flatten() {
            let name = entry.file_name().to_string_lossy().to_ascii_lowercase();
            if name.starts_with("verge-mihomo") && !name.starts_with("clash-verge-service") {
                return true;
            }
        }
    }
    false
}

fn local_port_open(port: u16) -> bool {
    use std::net::{SocketAddr, TcpStream};
    let addr = SocketAddr::from(([127, 0, 0, 1], port));
    TcpStream::connect_timeout(&addr, Duration::from_millis(120)).is_ok()
}

fn publish_proxy_state(
    state: &Arc<Mutex<ControlsState>>,
    version: &Arc<AtomicU64>,
    enabled: bool,
    running: bool,
) {
    publish(state, version, |s| {
        s.sysproxy_on = enabled;
        s.clash_running = running;
    });
}

fn proxy_thread(
    state: Arc<Mutex<ControlsState>>,
    version: Arc<AtomicU64>,
    rx: mpsc::Receiver<ProxyCmd>,
) {
    let mut port = clash_proxy_port();
    let mut port_at = Instant::now();
    let mut last_poll = Instant::now();
    let poll = |port: u16| {
        let enabled = sysproxy::read_enabled();
        let running = clash_pipe_present() || local_port_open(port);
        debug_log(format!(
            "proxy poll enabled={enabled} clash_running={running} port={port}"
        ));
        publish_proxy_state(&state, &version, enabled, running);
    };
    poll(port);

    loop {
        match rx.recv_timeout(Duration::from_millis(600)) {
            Ok(ProxyCmd::Set(enable)) => {
                if port_at.elapsed() >= Duration::from_secs(10) {
                    port = clash_proxy_port();
                    port_at = Instant::now();
                }
                let ok = sysproxy::write_enabled(enable, port);
                debug_log(format!("proxy set enable={enable} port={port} -> {ok}"));
                let real = sysproxy::read_enabled();
                let running = clash_pipe_present() || local_port_open(port);
                publish_proxy_state(&state, &version, real, running);
                last_poll = Instant::now();
            }
            Ok(ProxyCmd::Refresh) => {
                port = clash_proxy_port();
                port_at = Instant::now();
                poll(port);
                last_poll = Instant::now();
            }
            Err(mpsc::RecvTimeoutError::Timeout) => {}
            Err(mpsc::RecvTimeoutError::Disconnected) => return,
        }
        if last_poll.elapsed() >= Duration::from_secs(3) {
            if port_at.elapsed() >= Duration::from_secs(15) {
                port = clash_proxy_port();
                port_at = Instant::now();
            }
            poll(port);
            last_poll = Instant::now();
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
    fn monitors_do_not_crash() {
        let groups = enum_physical();
        let _count: usize = groups.iter().map(|g| g.len()).sum();
        destroy_physical(&groups);
    }
}