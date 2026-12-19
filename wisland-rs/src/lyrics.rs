// 歌词：优先使用网易云音乐（含翻译），缺少时间轴歌词时回退到 LRCLIB。
// 逻辑迁移自 Python 版 wisland/services/lyrics.py。
use crate::media::MediaShared;
use serde_json::Value;
use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::Duration;

const API: &str = "https://music.163.com/api";
const UA: &str = "Mozilla/5.0 (Windows NT 10.0; Win64; x64)";
const RETRY_DELAY: f64 = 15.0;
const MAX_TRIES: u32 = 3;

#[derive(Clone, Debug)]
pub struct Lyrics {
    pub times: Vec<f64>,
    pub lines: Vec<String>,
    pub trans: Vec<String>,
}

impl Lyrics {
    pub fn new(lines: Vec<(f64, String)>, trans: Vec<(f64, String)>) -> Option<Self> {
        if lines.is_empty() {
            return None;
        }
        let mut tmap: HashMap<i64, String> = HashMap::new();
        for (t, s) in trans {
            if !s.is_empty() {
                tmap.insert((t * 10.0).round() as i64, s);
            }
        }
        let times: Vec<f64> = lines.iter().map(|(t, _)| *t).collect();
        let texts: Vec<String> = lines.into_iter().map(|(_, s)| s).collect();
        let trans: Vec<String> = times
            .iter()
            .map(|t| tmap.get(&((t * 10.0).round() as i64)).cloned().unwrap_or_default())
            .collect();
        Some(Self {
            times,
            lines: texts,
            trans,
        })
    }

    /// 返回 (行号, 歌词, 翻译)；还没到第一行时行号为 -1
    pub fn at(&self, pos: f64) -> (i32, &str, &str) {
        let target = pos + 0.15;
        let n = self.times.partition_point(|&t| t <= target);
        if n == 0 {
            (-1, "", "")
        } else {
            let i = n - 1;
            (
                i as i32,
                self.lines[i].as_str(),
                self.trans[i].as_str(),
            )
        }
    }

    pub fn widest(&self) -> &str {
        self.lines
            .iter()
            .max_by_key(|s| s.chars().map(|c| if c.is_ascii() { 1 } else { 2 }).sum::<usize>())
            .map(|s| s.as_str())
            .unwrap_or("")
    }
}

pub struct LyricsShared {
    pub active_key: String,
    pub active: Option<Lyrics>,
}

pub struct LyricsService {
    pub shared: Arc<Mutex<LyricsShared>>,
}

impl LyricsService {
    pub fn start(media: Arc<Mutex<MediaShared>>, enabled: bool) -> Self {
        let shared = Arc::new(Mutex::new(LyricsShared {
            active_key: String::new(),
            active: None,
        }));
        if !enabled {
            return Self { shared };
        }
        let shared2 = shared.clone();
        thread::Builder::new()
            .name("wisland-lyrics".into())
            .spawn(move || worker(media, shared2))
            .ok();
        Self { shared }
    }

    pub fn current(&self, key: &str) -> Option<Lyrics> {
        let guard = self.shared.lock().ok()?;
        if guard.active_key == key {
            guard.active.clone()
        } else {
            None
        }
    }

    #[allow(dead_code)]
    pub fn active_key(&self) -> String {
        self.shared
            .lock()
            .map(|g| g.active_key.clone())
            .unwrap_or_default()
    }
}

pub fn media_key(song_id: &str, title: &str, artist: &str, album: &str, duration: f64) -> String {
    if !song_id.is_empty() {
        format!("id:{song_id}")
    } else {
        format!(
            "q:{:?}|{:?}|{:?}|{}",
            title,
            artist,
            album,
            duration.round() as i64
        )
    }
}

fn worker(media: Arc<Mutex<MediaShared>>, shared: Arc<Mutex<LyricsShared>>) {
    let mut cache: HashMap<String, Option<Lyrics>> = HashMap::new();
    let mut tries: HashMap<String, u32> = HashMap::new();
    let mut retry_at: HashMap<String, f64> = HashMap::new();
    let mut last_key = String::new();
    let agent = ureq::AgentBuilder::new()
        .timeout_connect(Duration::from_secs(4))
        .timeout_read(Duration::from_secs(8))
        .timeout(Duration::from_secs(8))
        .build();

    loop {
        let snap = media
            .lock()
            .map(|g| g.snapshot.clone())
            .unwrap_or_default();
        let key = if snap.title.trim().is_empty() {
            String::new()
        } else {
            media_key(
                &snap.song_id,
                &snap.title,
                &snap.artist,
                &snap.album,
                snap.duration,
            )
        };

        if key != last_key {
            last_key = key.clone();
            let cached = cache.get(&key).cloned().flatten();
            if let Ok(mut g) = shared.lock() {
                g.active_key = key.clone();
                g.active = cached;
            }
        }

        if key.is_empty() || cache.contains_key(&key) {
            thread::sleep(Duration::from_millis(280));
            continue;
        }
        let now = crate::model::now_unix();
        let t = tries.get(&key).copied().unwrap_or(0);
        if t >= MAX_TRIES || now < retry_at.get(&key).copied().unwrap_or(0.0) {
            thread::sleep(Duration::from_millis(280));
            continue;
        }

        // 开始抓取当前曲目
        match fetch(&agent, &snap) {
            Ok(result) => {
                tries.remove(&key);
                retry_at.remove(&key);
                if cache.len() > 200 {
                    if let Some(k) = cache.keys().next().cloned() {
                        cache.remove(&k);
                    }
                }
                cache.insert(key.clone(), result.clone());
                // 抓取期间可能已切歌，仅当仍是当前曲目时更新界面
                let still = media
                    .lock()
                    .map(|g| {
                        let s = &g.snapshot;
                        if s.title.trim().is_empty() {
                            false
                        } else {
                            media_key(&s.song_id, &s.title, &s.artist, &s.album, s.duration) == key
                        }
                    })
                    .unwrap_or(false);
                if still {
                    if let Ok(mut g) = shared.lock() {
                        g.active_key = key.clone();
                        g.active = result;
                    }
                }
            }
            Err(()) => {
                let n = t + 1;
                tries.insert(key.clone(), n);
                if n >= MAX_TRIES {
                    retry_at.remove(&key);
                    cache.insert(key, None);
                } else {
                    retry_at.insert(key, now + RETRY_DELAY * n as f64);
                }
            }
        }
        thread::sleep(Duration::from_millis(200));
    }
}

fn fetch(agent: &ureq::Agent, m: &crate::media::MediaSnapshot) -> Result<Option<Lyrics>, ()> {
    let ne = match netease(agent, m) {
        Ok(v) => v,
        Err(()) => None,
    };
    if ne.is_some() {
        return Ok(ne);
    }
    lrclib(agent, m)
}

fn get_json(agent: &ureq::Agent, url: &str, params: &[(&str, String)], referer: &str) -> Result<Value, ()> {
    let mut req = agent.get(url).set("User-Agent", UA).set("Referer", referer);
    for (k, v) in params {
        req = req.query(k, v);
    }
    let resp = req.call().map_err(|_| ())?;
    if !(200..300).contains(&resp.status()) {
        return Err(());
    }
    resp.into_json::<Value>().map_err(|_| ())
}

fn netease(agent: &ureq::Agent, m: &crate::media::MediaSnapshot) -> Result<Option<Lyrics>, ()> {
    let mut sid = m.song_id.clone();
    if sid.is_empty() {
        sid = netease_search(agent, m)?;
    }
    if sid.is_empty() {
        return Ok(None);
    }
    let j = get_json(
        agent,
        &format!("{API}/song/lyric"),
        &[("id", sid), ("lv", "1".into()), ("tv", "-1".into())],
        "https://music.163.com/",
    )?;
    if j.get("nolyric").and_then(|v| v.as_bool()).unwrap_or(false)
        || j.get("uncollected").and_then(|v| v.as_bool()).unwrap_or(false)
    {
        return Ok(None);
    }
    let lrc = j
        .get("lrc")
        .and_then(|v| v.get("lyric"))
        .and_then(|v| v.as_str())
        .unwrap_or("");
    let tlyric = j
        .get("tlyric")
        .and_then(|v| v.get("lyric"))
        .and_then(|v| v.as_str())
        .unwrap_or("");
    let lines = parse_lrc(lrc);
    if lines.is_empty() {
        return Ok(None);
    }
    let trans = parse_lrc(tlyric);
    Ok(Lyrics::new(lines, trans))
}

fn netease_search(agent: &ureq::Agent, m: &crate::media::MediaSnapshot) -> Result<String, ()> {
    let dur = m.duration;
    if !(30.0..=900.0).contains(&dur) {
        return Ok(String::new());
    }
    let cleaned = strip_brackets(&m.title);
    let title = if cleaned.is_empty() { m.title.clone() } else { cleaned };
    let q = format!("{} {}", title, m.artist).trim().to_string();
    let j = get_json(
        agent,
        &format!("{API}/search/get/web"),
        &[("s", q), ("type", "1".into()), ("limit", "8".into())],
        "https://music.163.com/",
    )?;
    let songs = j
        .get("result")
        .and_then(|r| r.get("songs"))
        .and_then(|s| s.as_array());
    let mut best: Option<(f64, String)> = None;
    let want_title = normalize_name(&title);
    let want_full = normalize_name(&m.title);
    if let Some(list) = songs {
        for song in list {
            let name = song.get("name").and_then(|v| v.as_str()).unwrap_or("");
            let n = normalize_name(name);
            if n != want_title && n != want_full {
                continue;
            }
            let sdur = song.get("duration").and_then(|v| v.as_f64()).unwrap_or(0.0) / 1000.0;
            let delta = (sdur - dur).abs();
            if delta > 8.0 {
                continue;
            }
            let id = song
                .get("id")
                .map(|v| {
                    v.as_i64()
                        .map(|n| n.to_string())
                        .or_else(|| v.as_u64().map(|n| n.to_string()))
                        .or_else(|| v.as_str().map(|s| s.to_string()))
                })
                .flatten()
                .unwrap_or_default();
            if id.is_empty() {
                continue;
            }
            if best.as_ref().map(|b| delta < b.0).unwrap_or(true) {
                best = Some((delta, id));
            }
        }
    }
    Ok(best.map(|b| b.1).unwrap_or_default())
}

fn lrclib(agent: &ureq::Agent, m: &crate::media::MediaSnapshot) -> Result<Option<Lyrics>, ()> {
    let dur = m.duration;
    if m.artist.trim().is_empty() || !(30.0..=900.0).contains(&dur) {
        return Ok(None);
    }
    let req = agent
        .get("https://lrclib.net/api/search")
        .set("User-Agent", "Wisland (https://github.com/AsamiAkito/wisland)")
        .set("Referer", "https://lrclib.net/")
        .query("track_name", &m.title)
        .query("artist_name", &m.artist);
    let resp = req.call().map_err(|_| ())?;
    if !(200..300).contains(&resp.status()) {
        return Err(());
    }
    let list = resp.into_json::<Value>().map_err(|_| ())?;
    let records = list.as_array().ok_or(())?;
    let want_title = normalize_name(&m.title);
    let want_artist = normalize_name(&m.artist);
    let want_album = normalize_name(&m.album);
    let mut matches: Vec<(bool, f64, &Value)> = Vec::new();
    for record in records {
        let track = record.get("trackName").and_then(|v| v.as_str()).unwrap_or("");
        let artist = record.get("artistName").and_then(|v| v.as_str()).unwrap_or("");
        if normalize_name(track) != want_title || normalize_name(artist) != want_artist {
            continue;
        }
        let rdur = record.get("duration").and_then(|v| v.as_f64()).unwrap_or(0.0);
        let delta = (rdur - dur).abs();
        if delta > 8.0 {
            continue;
        }
        let album = record.get("albumName").and_then(|v| v.as_str()).unwrap_or("");
        let same_album = !want_album.is_empty() && normalize_name(album) == want_album;
        matches.push((!same_album, delta, record));
    }
    matches.sort_by(|a, b| {
        a.0.cmp(&b.0)
            .then(a.1.partial_cmp(&b.1).unwrap_or(std::cmp::Ordering::Equal))
    });
    for (_, _, record) in matches {
        let synced = record.get("syncedLyrics").and_then(|v| v.as_str()).unwrap_or("");
        let lines = parse_lrc(synced);
        if let Some(l) = Lyrics::new(lines, Vec::new()) {
            return Ok(Some(l));
        }
    }
    Ok(None)
}

/// 去掉标题中的括号附加信息，例如 "晴天 (Live)" -> "晴天"
fn strip_brackets(s: &str) -> String {
    let mut out = String::new();
    let mut depth = 0i32;
    for c in s.chars() {
        match c {
            '(' | '（' | '[' | '【' => depth += 1,
            ')' | '）' | ']' | '】' => {
                if depth > 0 {
                    depth -= 1;
                    out.push(' ');
                }
            }
            _ => {
                if depth == 0 {
                    out.push(c);
                }
            }
        }
    }
    out.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn normalize_name(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        // 全角 ASCII -> 半角（近似 NFKC 的常见部分）
        let ch = if ('\u{FF01}'..='\u{FF5E}').contains(&c) {
            char::from_u32(c as u32 - 0xFEE0).unwrap_or(c)
        } else if c == '\u{3000}' {
            ' '
        } else {
            c
        };
        for lc in ch.to_lowercase() {
            out.push(lc);
        }
    }
    out.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn is_credit_line(s: &str) -> bool {
    let t = s.trim_start();
    if t.is_empty() {
        return false;
    }
    let mut count = 0usize;
    let mut chars = t.chars();
    while let Some(c) = chars.next() {
        if c == ':' || c == '：' {
            return count >= 1 && count <= 12;
        }
        if c.is_whitespace() {
            // 允许名字与冒号间有少量空白
            let rest: String = chars.clone().collect();
            let rest_t = rest.trim_start();
            return count >= 1
                && count <= 12
                && rest_t.starts_with(':')
                || rest_t.starts_with('：') && count >= 1 && count <= 12;
        }
        count += 1;
        if count > 12 {
            return false;
        }
    }
    false
}

fn parse_timestamp(s: &str) -> Option<f64> {
    let s = s.trim();
    let (min_s, rest) = s.split_once(':')?;
    let min: i64 = min_s.parse().ok()?;
    if min_s.is_empty() || !min_s.chars().all(|c| c.is_ascii_digit()) {
        return None;
    }
    let (sec_s, frac_s) = match rest.split_once(|c| c == '.' || c == ':') {
        Some((a, b)) => (a, Some(b)),
        None => (rest, None),
    };
    if sec_s.is_empty() || !sec_s.chars().all(|c| c.is_ascii_digit()) {
        return None;
    }
    let sec: i64 = sec_s.parse().ok()?;
    let frac = match frac_s {
        Some(f) if !f.is_empty() && f.chars().all(|c| c.is_ascii_digit()) => {
            let f2: String = f.chars().take(3).collect();
            let val: i64 = f2.parse().ok()?;
            val as f64 / 10f64.powi(f2.len() as i32)
        }
        _ => 0.0,
    };
    Some(min as f64 * 60.0 + sec as f64 + frac)
}

/// 解析 LRC：支持一行多个时间戳、[mm:ss.xx] / [mm:ss:xx]，去掉开头连续的制作信息。
pub fn parse_lrc(text: &str) -> Vec<(f64, String)> {
    let mut out: Vec<(f64, String)> = Vec::new();
    for raw in text.lines() {
        let mut stamps: Vec<(usize, f64)> = Vec::new();
        let bytes = raw.as_bytes();
        let mut i = 0usize;
        while i < bytes.len() {
            if bytes[i] == b'[' {
                if let Some(rel) = raw[i + 1..].find(']') {
                    let end = i + 1 + rel;
                    let inner = &raw[i + 1..end];
                    if let Some(t) = parse_timestamp(inner) {
                        stamps.push((end + 1, t));
                    }
                    i = end + 1;
                    continue;
                }
            }
            i += 1;
        }
        if stamps.is_empty() {
            continue;
        }
        let body_start = stamps.last().map(|s| s.0).unwrap_or(0);
        let body = raw
            .get(body_start..)
            .unwrap_or("")
            .trim()
            .trim_start_matches('\u{feff}')
            .trim()
            .to_string();
        for (_, t) in stamps {
            out.push((t, body.clone()));
        }
    }
    out.sort_by(|a, b| a.0.partial_cmp(&b.0).unwrap_or(std::cmp::Ordering::Equal));
    let mut i = 0usize;
    while i < out.len()
        && (out[i].1.is_empty() || (out[i].0 < 40.0 && is_credit_line(&out[i].1)))
    {
        i += 1;
    }
    out.split_off(i)
}