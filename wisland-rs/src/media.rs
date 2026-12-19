// 媒体会话：Windows SMTC + 网易云音乐本地日志 + 专辑封面。
// 逻辑迁移自 Python 版 wisland/services/media.py 与 netease.py。
use crate::gfx::CoverData;
use serde_json::Value;
use std::fs::File;
use std::io::{Read, Seek, SeekFrom};
use std::path::PathBuf;
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, Mutex, OnceLock};
use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use windows::Foundation::TimeSpan;
use windows::Media::Control::{
    GlobalSystemMediaTransportControlsSession,
    GlobalSystemMediaTransportControlsSessionManager,
    GlobalSystemMediaTransportControlsSessionMediaProperties,
    GlobalSystemMediaTransportControlsSessionPlaybackStatus as PlaybackStatus,
};
use windows::Storage::Streams::DataReader;
use windows::Win32::Foundation::CloseHandle;
use windows::Win32::System::Threading::{OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION};
use windows::Win32::System::WinRT::{RoInitialize, RO_INIT_MULTITHREADED};
use windows::Win32::UI::Input::KeyboardAndMouse::{
    keybd_event, KEYBD_EVENT_FLAGS, KEYEVENTF_EXTENDEDKEY, KEYEVENTF_KEYUP,
};

const POLL_INTERVAL: Duration = Duration::from_millis(700);
const VK_MEDIA_NEXT: u8 = 0xB0;
const VK_MEDIA_PREV: u8 = 0xB1;
const VK_MEDIA_PLAY_PAUSE: u8 = 0xB3;
const COVER_SIZE: u32 = 160;

const PRIORITY: &[&str] = &[
    "cloudmusic",
    "qqmusic",
    "spotify",
    "chrome",
    "zen",
    "msedge",
    "firefox",
    "bilibili",
];

#[allow(dead_code)]
#[derive(Clone, Debug, Default)]
pub struct MediaSnapshot {
    pub has_session: bool,
    pub app_id: String,
    pub app_name: String,
    pub title: String,
    pub artist: String,
    pub album: String,
    pub playing: bool,
    pub position: f64,
    pub duration: f64,
    pub stamp: f64,
    pub can_prev: bool,
    pub can_next: bool,
    pub song_id: String,
    pub source: String,
}

impl MediaSnapshot {
    pub fn position_at(&self, now: f64) -> f64 {
        let mut p = self.position;
        if self.playing {
            p += (now - self.stamp).max(0.0);
        }
        if self.duration > 0.0 {
            p = p.min(self.duration).max(0.0);
        } else {
            p = p.max(0.0);
        }
        p
    }

    pub fn track_key(&self) -> String {
        crate::lyrics::media_key(&self.song_id, &self.title, &self.artist, &self.album, self.duration)
    }
}

pub struct MediaShared {
    pub snapshot: MediaSnapshot,
    pub cover: Option<CoverData>,
}

#[derive(Clone, Copy, Debug)]
pub enum MediaCommand {
    PlayPause,
    Next,
    Prev,
    Seek(f64),
}

pub struct MediaHandle {
    pub shared: Arc<Mutex<MediaShared>>,
    tx: Sender<MediaCommand>,
}

impl MediaHandle {
    pub fn start() -> Self {
        let shared = Arc::new(Mutex::new(MediaShared {
            snapshot: MediaSnapshot {
                stamp: crate::model::now_unix(),
                ..Default::default()
            },
            cover: None,
        }));
        let (tx, rx) = mpsc::channel::<MediaCommand>();
        let shared2 = shared.clone();
        thread::Builder::new()
            .name("wisland-media".into())
            .spawn(move || worker(shared2, rx))
            .ok();
        Self { shared, tx }
    }

    pub fn send(&self, cmd: MediaCommand) {
        let _ = self.tx.send(cmd);
    }
}

pub fn mono_now() -> f64 {
    static START: OnceLock<Instant> = OnceLock::new();
    START.get_or_init(Instant::now).elapsed().as_secs_f64()
}

fn worker(shared: Arc<Mutex<MediaShared>>, rx: Receiver<MediaCommand>) {
    unsafe {
        let _ = RoInitialize(RO_INIT_MULTITHREADED);
    }
    let agent = ureq::AgentBuilder::new()
        .timeout_connect(Duration::from_secs(4))
        .timeout_read(Duration::from_secs(8))
        .timeout(Duration::from_secs(8))
        .build();
    let mut mgr: Option<GlobalSystemMediaTransportControlsSessionManager> = None;
    let mut session: Option<GlobalSystemMediaTransportControlsSession> = None;
    let mut netease = NeteaseLog::new();
    let mut last_poll: Option<Instant> = None;
    let mut last_track_key: Option<String> = None;
    let mut cover_tries = 0u32;

    loop {
        let mut force = false;
        match rx.recv_timeout(Duration::from_millis(100)) {
            Ok(cmd) => {
                run_command(cmd, &session);
                // 命令后稍等播放器更新状态再轮询
                thread::sleep(Duration::from_millis(120));
                force = true;
                // 清空多余命令
            }
            Err(mpsc::RecvTimeoutError::Timeout) => {}
            Err(mpsc::RecvTimeoutError::Disconnected) => break,
        }
        while let Ok(cmd) = rx.try_recv() {
            run_command(cmd, &session);
            force = true;
        }

        let due = last_poll
            .map(|t| t.elapsed() >= POLL_INTERVAL)
            .unwrap_or(true);
        if !(force || due) {
            continue;
        }
        last_poll = Some(Instant::now());

        if mgr.is_none() {
            mgr = GlobalSystemMediaTransportControlsSessionManager::RequestAsync()
                .ok()
                .and_then(|op| op.join().ok());
        }

        // 1) 收集 SMTC 会话
        let mut sessions: Vec<GlobalSystemMediaTransportControlsSession> = Vec::new();
        let mut infos: Vec<(String, bool)> = Vec::new();
        if let Some(m) = &mgr {
            if let Ok(view) = m.GetSessions() {
                for s in view {
                    let aid = s
                        .SourceAppUserModelId()
                        .map(|h| h.to_string())
                        .unwrap_or_default();
                    let playing = s
                        .GetPlaybackInfo()
                        .ok()
                        .and_then(|i| i.PlaybackStatus().ok())
                        .map(|st| st == PlaybackStatus::Playing)
                        .unwrap_or(false);
                    sessions.push(s);
                    infos.push((aid, playing));
                }
            }
        }
        let chosen_idx = (0..sessions.len())
            .min_by_key(|&i| {
                let (aid, playing) = &infos[i];
                let low = aid.to_lowercase();
                let rank = PRIORITY
                    .iter()
                    .position(|p| low.contains(p))
                    .unwrap_or(PRIORITY.len()) as u32;
                (if *playing { 0u8 } else { 1u8 }, rank)
            });
        let smtc: Option<(GlobalSystemMediaTransportControlsSession, String, bool)> =
            chosen_idx.map(|i| (sessions[i].clone(), infos[i].0.clone(), infos[i].1));

        // 2) 网易云本地日志优先（默认不向 SMTC 提供进度）
        netease.poll();
        let ne = netease.snapshot();
        if let Some(ne) = ne {
            let smtc_aid = smtc
                .as_ref()
                .map(|(_, a, _)| a.to_lowercase())
                .unwrap_or_default();
            let smtc_playing = smtc.as_ref().map(|(_, _, p)| *p).unwrap_or(false);
            if smtc.is_none() || smtc_aid.contains("cloudmusic") || (ne.playing && !smtc_playing) {
                session = if smtc_aid.contains("cloudmusic") {
                    smtc.as_ref().map(|(s, _, _)| s.clone())
                } else {
                    None
                };
                let now = crate::model::now_unix();
                let snap = MediaSnapshot {
                    has_session: true,
                    app_id: "cloudmusic.exe".into(),
                    app_name: "网易云音乐".into(),
                    title: ne.title.clone(),
                    artist: ne.artist.clone(),
                    album: ne.album.clone(),
                    playing: ne.playing,
                    position: ne.position,
                    duration: ne.duration,
                    stamp: now,
                    can_prev: true,
                    can_next: true,
                    song_id: ne.song_id.clone(),
                    source: "netease".into(),
                };
                let key = format!("netease:{}", ne.song_id);
                if last_track_key.as_deref() != Some(key.as_str()) {
                    last_track_key = Some(key);
                    cover_tries = 0;
                    set_cover(&shared, None);
                    if !ne.cover.is_empty() {
                        let cover_url = ne.cover.clone();
                        let agent2 = agent.clone();
                        let shared2 = shared.clone();
                        let want_id = ne.song_id.clone();
                        thread::spawn(move || {
                            if let Some(data) = download_netease_cover(&agent2, &cover_url) {
                                let still = shared2
                                    .lock()
                                    .map(|g| g.snapshot.song_id == want_id && g.snapshot.source == "netease")
                                    .unwrap_or(false);
                                if still {
                                    set_cover_locked(&shared2, Some(data));
                                }
                            }
                        });
                    }
                }
                publish(&shared, snap);
                continue;
            }
        }

        // 3) SMTC 回退
        let Some((s, app_id, smtc_playing)) = smtc else {
            session = None;
            last_track_key = None;
            cover_tries = 0;
            set_cover(&shared, None);
            let snap = MediaSnapshot {
                stamp: crate::model::now_unix(),
                ..Default::default()
            };
            publish(&shared, snap);
            continue;
        };
        session = Some(s.clone());
        let props = s.TryGetMediaPropertiesAsync().ok().and_then(|op| op.join().ok());
        let title = props
            .as_ref()
            .and_then(|p| p.Title().ok())
            .map(|h| h.to_string())
            .unwrap_or_default();
        let artist = props
            .as_ref()
            .and_then(|p| p.Artist().ok())
            .map(|h| h.to_string())
            .unwrap_or_default();
        let album = props
            .as_ref()
            .and_then(|p| p.AlbumTitle().ok())
            .map(|h| h.to_string())
            .unwrap_or_default();
        let (playing, can_prev, can_next) = match s.GetPlaybackInfo() {
            Ok(info) => {
                let playing = info
                    .PlaybackStatus()
                    .map(|st| st == PlaybackStatus::Playing)
                    .unwrap_or(smtc_playing);
                let (mut prev, mut next) = (false, false);
                if let Ok(ctrl) = info.Controls() {
                    prev = ctrl.IsPreviousEnabled().unwrap_or(false);
                    next = ctrl.IsNextEnabled().unwrap_or(false);
                }
                (playing, prev, next)
            }
            Err(_) => (smtc_playing, false, false),
        };
        let (mut pos, dur) = match s.GetTimelineProperties() {
            Ok(tl) => {
                let zero = TimeSpan { Duration: 0 };
                let start = secs(tl.StartTime().unwrap_or(zero));
                let end = secs(tl.EndTime().unwrap_or(zero));
                let dur = (end - start).max(0.0);
                let mut pos = secs(tl.Position().unwrap_or(zero)) - start;
                if playing {
                    if let Ok(updated) = tl.LastUpdatedTime() {
                        let now_ticks = now_filetime_ticks();
                        let age = ((now_ticks - updated.UniversalTime).max(0)) as f64 / 1e7;
                        if age < 6.0 * 3600.0 {
                            pos += age;
                        }
                    }
                }
                (pos, dur)
            }
            Err(_) => (0.0, 0.0),
        };
        if dur > 0.0 {
            pos = pos.clamp(0.0, dur);
        } else {
            pos = pos.max(0.0);
        }
        let snap = MediaSnapshot {
            has_session: true,
            app_id: app_id.clone(),
            app_name: friendly_name(&app_id),
            title: title.clone(),
            artist: artist.clone(),
            album: album.clone(),
            playing,
            position: pos,
            duration: dur,
            stamp: crate::model::now_unix(),
            can_prev,
            can_next,
            song_id: String::new(),
            source: "smtc".into(),
        };

        let key = format!("smtc:{app_id}|{title}|{artist}|{album}");
        if last_track_key.as_deref() != Some(key.as_str()) {
            last_track_key = Some(key);
            cover_tries = 0;
            set_cover(&shared, None);
            let img = read_smtc_cover(&props);
            if let Some(data) = img {
                set_cover(&shared, Some(data));
                cover_tries = 0;
            } else if !title.is_empty() {
                cover_tries = 1;
            }
        } else if cover_tries > 0 && cover_tries < 6 && !title.is_empty() {
            // 浏览器等常常在标题之后才给出缩略图，重试几次
            cover_tries += 1;
            if let Some(data) = read_smtc_cover(&props) {
                set_cover(&shared, Some(data));
                cover_tries = 0;
            }
        }
        publish(&shared, snap);
    }
}

fn secs(t: TimeSpan) -> f64 {
    t.Duration as f64 / 1e7
}

fn now_filetime_ticks() -> i64 {
    // Windows FILETIME 以 1601-01-01 起算的 100ns 为单位
    let unix_ticks = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos() / 100)
        .unwrap_or(0) as i64;
    unix_ticks + 116_444_736_000_000_000i64
}

fn friendly_name(app_id: &str) -> String {
    let low = app_id.to_lowercase();
    for (k, name) in [
        ("cloudmusic", "网易云音乐"),
        ("bilibili", "哔哩哔哩"),
        ("chrome", "Chrome"),
        ("zen", "Zen"),
        ("msedge", "Edge"),
        ("firefox", "Firefox"),
        ("spotify", "Spotify"),
        ("qqmusic", "QQ音乐"),
    ] {
        if low.contains(k) {
            return name.to_string();
        }
    }
    let mut s = app_id.to_string();
    for sep in ['!', '\\', '/'] {
        if let Some(i) = s.rfind(sep) {
            s = s[i + 1..].to_string();
        }
    }
    if s.to_lowercase().ends_with(".exe") {
        s.truncate(s.len() - 4);
    }
    if s.is_empty() {
        "媒体".into()
    } else {
        s
    }
}

fn run_command(cmd: MediaCommand, session: &Option<GlobalSystemMediaTransportControlsSession>) {
    match cmd {
        MediaCommand::PlayPause => {
            let mut ok = false;
            if let Some(s) = session {
                ok = s
                    .TryTogglePlayPauseAsync()
                    .ok()
                    .and_then(|op| op.join().ok())
                    .unwrap_or(false);
            }
            if !ok {
                media_key(VK_MEDIA_PLAY_PAUSE);
            }
        }
        MediaCommand::Next => {
            let mut ok = false;
            if let Some(s) = session {
                ok = s
                    .TrySkipNextAsync()
                    .ok()
                    .and_then(|op| op.join().ok())
                    .unwrap_or(false);
            }
            if !ok {
                media_key(VK_MEDIA_NEXT);
            }
        }
        MediaCommand::Prev => {
            let mut ok = false;
            if let Some(s) = session {
                ok = s
                    .TrySkipPreviousAsync()
                    .ok()
                    .and_then(|op| op.join().ok())
                    .unwrap_or(false);
            }
            if !ok {
                media_key(VK_MEDIA_PREV);
            }
        }
        MediaCommand::Seek(seconds) => {
            if let Some(s) = session {
                let start = s
                    .GetTimelineProperties()
                    .ok()
                    .and_then(|t| t.StartTime().ok())
                    .map(secs)
                    .unwrap_or(0.0);
                let ticks = ((seconds.max(0.0) + start) * 1e7) as i64;
                if let Ok(op) = s.TryChangePlaybackPositionAsync(ticks) {
                    let _ = op.join();
                }
            }
        }
    }
}

fn media_key(vk: u8) {
    unsafe {
        keybd_event(vk, 0, KEYEVENTF_EXTENDEDKEY, 0);
        keybd_event(
            vk,
            0,
            KEYBD_EVENT_FLAGS(KEYEVENTF_EXTENDEDKEY.0 | KEYEVENTF_KEYUP.0),
            0,
        );
    }
}

fn publish(shared: &Arc<Mutex<MediaShared>>, snap: MediaSnapshot) {
    match shared.lock() {
        Ok(mut g) => {
            g.snapshot = snap;
        }
        Err(_) => {}
    }
}

fn set_cover(shared: &Arc<Mutex<MediaShared>>, cover: Option<CoverData>) {
    set_cover_locked(shared, cover);
}

fn set_cover_locked(shared: &Arc<Mutex<MediaShared>>, cover: Option<CoverData>) {
    if let Ok(mut g) = shared.lock() {
        g.cover = cover;
    }
}

fn read_smtc_cover(
    props: &Option<GlobalSystemMediaTransportControlsSessionMediaProperties>,
) -> Option<CoverData> {
    let p = props.as_ref()?;
    let thumb = p.Thumbnail().ok()?;
    let stream = thumb.OpenReadAsync().ok()?.join().ok()?;
    let size = stream.Size().ok()?;
    if size == 0 || size > 20 * 1024 * 1024 {
        return None;
    }
    let reader = DataReader::CreateDataReader(&stream).ok()?;
    let _ = reader.LoadAsync(size as u32).ok()?.join().ok()?;
    let mut buf = vec![0u8; size as usize];
    reader.ReadBytes(&mut buf).ok()?;
    let _ = reader.Close();
    let _ = stream.Close();
    decode_cover(&buf)
}

fn download_netease_cover(agent: &ureq::Agent, url: &str) -> Option<CoverData> {
    let u = url.replacen("http://", "https://", 1);
    let sep = if u.contains('?') { "&" } else { "?" };
    let full = format!("{u}{sep}param=240y240");
    let resp = agent.get(&full).call().ok()?;
    if !(200..300).contains(&resp.status()) {
        return None;
    }
    let mut buf = Vec::new();
    let mut reader = resp.into_reader();
    let mut chunk = [0u8; 8192];
    loop {
        let n = reader.read(&mut chunk).ok()?;
        if n == 0 {
            break;
        }
        buf.extend_from_slice(&chunk[..n]);
        if buf.len() > 8 * 1024 * 1024 {
            return None;
        }
    }
    decode_cover(&buf)
}

fn decode_cover(bytes: &[u8]) -> Option<CoverData> {
    let img = image::load_from_memory(bytes).ok()?;
    let rgba = img.to_rgba8();
    let (w, h) = rgba.dimensions();
    if w == 0 || h == 0 {
        return None;
    }
    let side = w.min(h);
    let x0 = (w - side) / 2;
    let y0 = (h - side) / 2;
    let cropped = image::imageops::crop_imm(&rgba, x0, y0, side, side).to_image();
    let resized = image::imageops::resize(
        &cropped,
        COVER_SIZE,
        COVER_SIZE,
        image::imageops::FilterType::Lanczos3,
    );
    let raw = resized.into_raw();
    // 估算封面的主色，供主页悬停柔光使用
    let mut sum = [0u64; 3];
    let mut count = 0u64;
    for px in raw.chunks_exact(4) {
        if px[3] < 32 {
            continue;
        }
        sum[0] += px[0] as u64;
        sum[1] += px[1] as u64;
        sum[2] += px[2] as u64;
        count += 1;
    }
    let glow = if count > 0 {
        let avg = [
            sum[0] as f32 / count as f32,
            sum[1] as f32 / count as f32,
            sum[2] as f32 / count as f32,
        ];
        let gray = (avg[0] + avg[1] + avg[2]) / 3.0;
        let mut g = [0.0f32; 3];
        for i in 0..3 {
            g[i] = ((gray + (avg[i] - gray) * 1.35) * 1.08).clamp(0.0, 255.0);
        }
        let mx = g[0].max(g[1]).max(g[2]);
        if mx < 170.0 && mx > 1.0 {
            let k = 170.0 / mx;
            for v in &mut g {
                *v = (*v * k).min(255.0);
            }
        }
        [g[0] as u8, g[1] as u8, g[2] as u8]
    } else {
        [128, 190, 255]
    };
    static SEQ: OnceLock<Mutex<u64>> = OnceLock::new();
    let id = {
        let m = SEQ.get_or_init(|| Mutex::new(0));
        let mut g = m.lock().unwrap_or_else(|e| e.into_inner());
        *g += 1;
        *g
    };
    Some(CoverData {
        id,
        w: COVER_SIZE,
        h: COVER_SIZE,
        rgba: Arc::new(raw),
        glow,
    })
}

// ───────────────────────── 网易云本地日志 ─────────────────────────

const PRELOAD_BYTES: u64 = 4 * 1024 * 1024;
const MAX_CARRY: usize = 1024 * 1024;

struct NeTrack {
    id: String,
    title: String,
    artist: String,
    album: String,
    duration: f64,
    cover: String,
}

struct NeSnapshot {
    song_id: String,
    title: String,
    artist: String,
    album: String,
    duration: f64,
    cover: String,
    playing: bool,
    position: f64,
}

fn decode_table() -> &'static ([u8; 256], u8) {
    static T: OnceLock<([u8; 256], u8)> = OnceLock::new();
    T.get_or_init(|| {
        let mut dec = [0u8; 256];
        let mut inv = [0u8; 256];
        for b in 0..=255usize {
            let f = ((((b >> 4) ^ (((b & 15) + 8) % 16)) % 16) * 16
                + (b >> 6) * 4
                + ((!(b >> 4)) & 3))
                & 0xFF;
            dec[b] = f as u8;
            inv[f] = b as u8;
        }
        (dec, inv[0x0A])
    })
}

struct NeteaseLog {
    path: PathBuf,
    offset: i64,
    carry: Vec<u8>,
    track: Option<NeTrack>,
    playing: bool,
    pos: f64,
    anchor: f64,
    anchored: bool,
    pid: u32,
}

impl NeteaseLog {
    fn new() -> Self {
        let base = std::env::var_os("LOCALAPPDATA")
            .map(PathBuf::from)
            .unwrap_or_default();
        Self {
            path: base.join("NetEase").join("CloudMusic").join("cloudmusic.elog"),
            offset: -1,
            carry: Vec::new(),
            track: None,
            playing: false,
            pos: 0.0,
            anchor: 0.0,
            anchored: false,
            pid: 0,
        }
    }

    fn reset(&mut self) {
        self.track = None;
        self.playing = false;
        self.pos = 0.0;
        self.anchor = 0.0;
        self.anchored = false;
        self.pid = 0;
    }

    fn poll(&mut self) {
        let size = match std::fs::metadata(&self.path) {
            Ok(m) => m.len() as i64,
            Err(_) => {
                self.offset = -1;
                self.reset();
                return;
            }
        };
        if self.offset < 0 || size < self.offset {
            self.reset();
            let start = (size - PRELOAD_BYTES as i64).max(0) as u64;
            self.carry.clear();
            self.read_range(start, size as u64, start > 0);
        } else if size > self.offset {
            self.read_range(self.offset as u64, size as u64, false);
        }
        self.offset = size;
    }

    fn read_range(&mut self, start: u64, end: u64, skip_partial: bool) {
        let Ok(mut f) = File::open(&self.path) else {
            return;
        };
        if f.seek(SeekFrom::Start(start)).is_err() {
            return;
        }
        let mut buf = Vec::with_capacity((end.saturating_sub(start)) as usize);
        if f.take(end.saturating_sub(start)).read_to_end(&mut buf).is_err() {
            return;
        }
        let (dec, nl) = decode_table();
        let nl = *nl;
        if skip_partial {
            if let Some(i) = buf.iter().position(|&b| b == nl) {
                buf.drain(..=i);
            } else {
                return;
            }
        }
        let mut data = std::mem::take(&mut self.carry);
        data.extend_from_slice(&buf);
        let Some(cut) = data.iter().rposition(|&b| b == nl) else {
            if data.len() > MAX_CARRY {
                data.drain(..data.len() - MAX_CARRY);
            }
            self.carry = data;
            return;
        };
        let rest = data.split_off(cut + 1);
        self.carry = if rest.len() > MAX_CARRY {
            rest[rest.len() - MAX_CARRY..].to_vec()
        } else {
            rest
        };
        let decoded: Vec<u8> = data.iter().map(|&b| dec[b as usize]).collect();
        let text = String::from_utf8_lossy(&decoded);
        for line in text.split('\n') {
            self.handle_line(line);
        }
    }

    fn now_pos(&self, at: f64) -> f64 {
        if self.playing {
            self.pos + (at - self.anchor).max(0.0)
        } else {
            self.pos
        }
    }

    fn handle_line(&mut self, line: &str) {
        if !line.starts_with('[') || (!line.contains("【playing】") && !line.contains("exit")) {
            return;
        }
        let head = &line[1..];
        let parts: Vec<&str> = head.splitn(6, ':').collect();
        if parts.len() < 5 {
            return;
        }
        let Ok(pid) = parts[0].parse::<u32>() else {
            return;
        };
        let Ok(tick_ms) = parts[3].parse::<u64>() else {
            return;
        };
        let at = event_mono(tick_ms);
        if line.contains("exitApp") {
            self.reset();
            return;
        }
        if line.contains("exited") {
            if let Some(p) = parse_pid_after_process(line) {
                if self.pid != 0 && p == self.pid {
                    self.reset();
                    return;
                }
            }
        }
        if line.contains("\"checkPlayPrivilege\"") || line.contains("\"playOneTrackInPlayingList\"") {
            if let Some(t) = parse_track(&extract_json(line)) {
                let same = self
                    .track
                    .as_ref()
                    .map(|cur| cur.id == t.id)
                    .unwrap_or(false);
                if !same {
                    self.track = Some(t);
                    self.pid = pid;
                    self.playing = line.contains("\"playOneTrackInPlayingList\"");
                    self.pos = 0.0;
                    self.anchor = at;
                    self.anchored = false;
                } else if let Some(cur) = self.track.as_mut() {
                    if cur.title.is_empty() {
                        if !t.title.is_empty() {
                            cur.title = t.title;
                        }
                        if !t.artist.is_empty() {
                            cur.artist = t.artist;
                        }
                        if !t.album.is_empty() {
                            cur.album = t.album;
                        }
                        if t.duration > 0.0 {
                            cur.duration = t.duration;
                        }
                        if !t.cover.is_empty() {
                            cur.cover = t.cover;
                        }
                    }
                }
            }
            return;
        }
        if let Some(pos) = parse_number_after(line, "\"setPlayingPosition\"", true) {
            self.pos = pos.max(0.0);
            self.anchor = at;
            self.anchored = true;
            return;
        }
        if let Some(state) = parse_native_state(line) {
            let cur = self.now_pos(at);
            self.playing = state == 1;
            self.pos = cur;
            self.anchor = at;
            self.anchored = true;
            return;
        }
        if line.contains("\"native") && line.contains("load") && line.contains("完成") {
            let json = extract_json(line);
            let sid = json
                .get("songId")
                .map(value_to_string)
                .unwrap_or_default();
            let same = self
                .track
                .as_ref()
                .map(|t| t.id == sid)
                .unwrap_or(false);
            if same && self.playing && !self.anchored {
                self.pos = 0.0;
                self.anchor = at;
            } else if !sid.is_empty() && !same {
                self.track = Some(NeTrack {
                    id: sid,
                    title: String::new(),
                    artist: String::new(),
                    album: String::new(),
                    duration: 0.0,
                    cover: String::new(),
                });
                self.playing = true;
                self.pos = 0.0;
                self.anchor = at;
                self.anchored = false;
                self.pid = pid;
            }
        }
    }

    fn snapshot(&mut self) -> Option<NeSnapshot> {
        let t = self.track.as_ref()?;
        if t.title.is_empty() {
            return None;
        }
        if self.pid != 0 && !pid_alive(self.pid) {
            self.reset();
            return None;
        }
        let mut pos = self.now_pos(mono_now());
        if t.duration > 0.0 {
            pos = pos.min(t.duration);
        }
        Some(NeSnapshot {
            song_id: t.id.clone(),
            title: t.title.clone(),
            artist: t.artist.clone(),
            album: t.album.clone(),
            duration: t.duration,
            cover: t.cover.clone(),
            playing: self.playing,
            position: pos.max(0.0),
        })
    }
}

fn event_mono(tick_ms: u64) -> f64 {
    let ticks_now = unsafe { windows::Win32::System::SystemInformation::GetTickCount64() };
    let elapsed = (ticks_now.saturating_sub(tick_ms) as f64) / 1000.0;
    mono_now() - elapsed.min(1.0e10)
}

fn extract_json(line: &str) -> Value {
    let Some(a) = line.find('{') else {
        return Value::Null;
    };
    let Some(b) = line.rfind('}') else {
        return Value::Null;
    };
    if b <= a {
        return Value::Null;
    }
    serde_json::from_str::<Value>(&line[a..=b]).unwrap_or(Value::Null)
}

fn value_to_string(v: &Value) -> String {
    match v {
        Value::String(s) => s.clone(),
        Value::Number(n) => n.to_string(),
        _ => String::new(),
    }
}

fn parse_track(v: &Value) -> Option<NeTrack> {
    if !v.is_object() {
        return None;
    }
    let t = v.get("track").filter(|x| x.is_object()).unwrap_or(v);
    let id = t.get("id").map(value_to_string).unwrap_or_default();
    if id.is_empty() {
        return None;
    }
    let title = t
        .get("name")
        .or_else(|| t.get("title"))
        .map(value_to_string)
        .unwrap_or_default();
    let album_v = t.get("album").filter(|x| x.is_object());
    let album = album_v
        .and_then(|a| a.get("name"))
        .map(value_to_string)
        .unwrap_or_default();
    let cover = album_v
        .and_then(|a| a.get("picUrl"))
        .map(value_to_string)
        .unwrap_or_default();
    let artist = t
        .get("artists")
        .and_then(|a| a.as_array())
        .map(|arr| {
            arr.iter()
                .filter_map(|a| a.get("name").map(value_to_string))
                .filter(|s| !s.is_empty())
                .collect::<Vec<_>>()
                .join(" / ")
        })
        .unwrap_or_default();
    let duration = t.get("duration").and_then(|x| x.as_f64()).unwrap_or(0.0) / 1000.0;
    Some(NeTrack {
        id,
        title,
        artist,
        album,
        duration,
        cover,
    })
}

fn parse_number_after(line: &str, needle: &str, need_comma: bool) -> Option<f64> {
    let i = line.find(needle)? + needle.len();
    let rest = &line[i..];
    let bytes = rest.as_bytes();
    let mut j = 0usize;
    let mut saw_sep = !need_comma;
    while j < bytes.len() {
        let c = bytes[j] as char;
        if c.is_whitespace() || c == '"' {
            j += 1;
            continue;
        }
        if (c == ',' || c == ':' || c == '=') && !saw_sep {
            saw_sep = true;
            j += 1;
            continue;
        }
        break;
    }
    if !saw_sep {
        return None;
    }
    let tail = &rest[j..];
    let mut end = 0usize;
    for (k, ch) in tail.char_indices() {
        if (ch.is_ascii_digit() || (k == 0 && ch == '-')) || ch == '.' {
            end = k + ch.len_utf8();
        } else {
            break;
        }
    }
    if end == 0 {
        return None;
    }
    tail[..end].parse::<f64>().ok()
}

fn parse_native_state(line: &str) -> Option<i32> {
    let start = line.find("\"native")?;
    let rest = &line[start + 1..];
    let st = rest.find("state\"")?;
    let after = &rest[st + 6..];
    let num = parse_number_after(after, "", true).or_else(|| {
        // after 现在紧跟 , 1 或 ,2 之类，直接解析第一个整数
        let s = after.trim_start();
        let s = s.strip_prefix(',').unwrap_or(s).trim_start();
        let digits: String = s.chars().take_while(|c| c.is_ascii_digit()).collect();
        digits.parse::<i32>().ok().map(|n| n as f64)
    })?;
    Some(num as i32)
}

fn parse_pid_after_process(line: &str) -> Option<u32> {
    let i = line.find("Process ")? + "Process ".len();
    let digits: String = line[i..].chars().take_while(|c| c.is_ascii_digit()).collect();
    digits.parse::<u32>().ok()
}

fn pid_alive(pid: u32) -> bool {
    if pid == 0 {
        return false;
    }
    unsafe {
        match OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid) {
            Ok(h) => {
                let alive = !h.is_invalid();
                if alive {
                    let _ = CloseHandle(h);
                }
                alive
            }
            Err(_) => false,
        }
    }
}