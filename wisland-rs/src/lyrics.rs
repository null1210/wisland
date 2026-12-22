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
        let dur_tag = if valid_duration(duration) {
            duration.round() as i64
        } else {
            0
        };
        format!("q:{:?}|{:?}|{:?}|{}", title, artist, album, dur_tag)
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
    let kugou_app = is_kugou(m);
    let mut any_err = false;
    // 酷狗播放优先用酷狗自己的歌词库：歌名/歌手和曲库完全同源，命中率最高。
    if kugou_app {
        match kugou(agent, m) {
            Ok(Some(l)) => return Ok(Some(l)),
            Err(()) => any_err = true,
            _ => {}
        }
    }
    match netease(agent, m) {
        Ok(Some(l)) => return Ok(Some(l)),
        Err(()) => any_err = true,
        _ => {}
    }
    match lrclib(agent, m) {
        Ok(Some(l)) => return Ok(Some(l)),
        Err(()) => any_err = true,
        _ => {}
    }
    if !kugou_app {
        match kugou(agent, m) {
            Ok(Some(l)) => return Ok(Some(l)),
            Err(()) => any_err = true,
            _ => {}
        }
    }
    if any_err {
        Err(())
    } else {
        Ok(None)
    }
}

fn is_kugou(m: &crate::media::MediaSnapshot) -> bool {
    let s = format!("{} {}", m.app_id, m.app_name).to_lowercase();
    s.contains("kugou") || s.contains("酷狗")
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
    let lines = strip_leading_title(parse_lrc(lrc), &m.title);
    if lines.is_empty() {
        return Ok(None);
    }
    let trans = parse_lrc(tlyric);
    Ok(Lyrics::new(lines, trans))
}

fn netease_search(agent: &ureq::Agent, m: &crate::media::MediaSnapshot) -> Result<String, ()> {
    let cleaned = strip_brackets(&m.title);
    let title = if cleaned.is_empty() { m.title.clone() } else { cleaned };
    let q = format!("{} {}", title, m.artist).trim().to_string();
    let j = get_json(
        agent,
        &format!("{API}/search/get/web"),
        &[("s", q), ("type", "1".into()), ("limit", "20".into())],
        "https://music.163.com/",
    )?;
    let songs = j
        .get("result")
        .and_then(|r| r.get("songs"))
        .and_then(|s| s.as_array());
    // 分数：(标题不是去掉括注后的精确匹配, 时长差, id)
    let mut best: Option<(bool, f64, String)> = None;
    let want_title = normalize_name(&title);
    let want_full = normalize_name(&m.title);
    let want_artist = m.artist.trim();
    if let Some(list) = songs {
        for song in list {
            let name = song.get("name").and_then(|v| v.as_str()).unwrap_or("");
            let n = normalize_name(name);
            if !title_matches(&m.title, &title, name) {
                continue;
            }
            let exact_title = n == want_title || n == want_full;
            if !want_artist.is_empty() {
                let names = song
                    .get("artists")
                    .and_then(|a| a.as_array())
                    .map(|arr| {
                        arr.iter()
                            .filter_map(|a| a.get("name").and_then(|n| n.as_str()))
                            .collect::<Vec<_>>()
                            .join("/")
                    })
                    .unwrap_or_default();
                if names.is_empty() || !artist_matches(want_artist, &names) {
                    continue;
                }
            }
            let sdur = song.get("duration").and_then(|v| v.as_f64()).unwrap_or(0.0) / 1000.0;
            let Some(delta) = duration_penalty(m.duration, sdur) else {
                continue;
            };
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
            let title_penalty = !exact_title;
            let better = match &best {
                Some((bp, bd, _)) => {
                    (!title_penalty, delta) < (*bp, *bd)
                }
                None => true,
            };
            if better {
                best = Some((title_penalty, delta, id));
            }
        }
    }
    Ok(best.map(|b| b.2).unwrap_or_default())
}

fn lrclib(agent: &ureq::Agent, m: &crate::media::MediaSnapshot) -> Result<Option<Lyrics>, ()> {
    if m.artist.trim().is_empty() || m.title.trim().is_empty() {
        return Ok(None);
    }
    let dur = m.duration;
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
    let cleaned = strip_brackets(&m.title);
    let want_album = normalize_name(&m.album);
    let mut matches: Vec<(bool, f64, &Value)> = Vec::new();
    for record in records {
        let track = record.get("trackName").and_then(|v| v.as_str()).unwrap_or("");
        let artist = record.get("artistName").and_then(|v| v.as_str()).unwrap_or("");
        if !title_matches(&m.title, &cleaned, track) || !artist_matches(&m.artist, artist) {
            continue;
        }
        let rdur = record.get("duration").and_then(|v| v.as_f64()).unwrap_or(0.0);
        let Some(delta) = duration_penalty(dur, rdur) else {
            continue;
        };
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
        let lines = strip_leading_title(parse_lrc(synced), &m.title);
        if let Some(l) = Lyrics::new(lines, Vec::new()) {
            return Ok(Some(l));
        }
    }
    Ok(None)
}

struct KugouSong {
    hash: String,
    album_audio_id: String,
    duration_ms: i64,
}

/// 直接走酷狗自己的歌词接口：搜歌拿 hash → 找歌词候选 → 下载 LRC。
fn kugou(agent: &ureq::Agent, m: &crate::media::MediaSnapshot) -> Result<Option<Lyrics>, ()> {
    if m.title.trim().is_empty() {
        return Ok(None);
    }
    let cleaned = strip_brackets(&m.title);
    let title = if cleaned.is_empty() { m.title.clone() } else { cleaned };
    let keyword = format!("{} {}", title, m.artist).trim().to_string();
    let j = get_json(
        agent,
        "http://mobilecdn.kugou.com/api/v3/search/song",
        &[
            ("format", "json".into()),
            ("keyword", keyword.clone()),
            ("page", "1".into()),
            ("pagesize", "10".into()),
        ],
        "https://www.kugou.com/",
    )?;
    let list = j
        .get("data")
        .and_then(|d| d.get("info"))
        .and_then(|v| v.as_array());
    let mut best: Option<(bool, f64, KugouSong)> = None;
    if let Some(list) = list {
        for item in list {
            let songname = item
                .get("songname")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .trim()
                .to_string();
            let singername = item
                .get("singername")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .trim()
                .to_string();
            if !title_matches(&m.title, &title, &songname) {
                continue;
            }
            if !m.artist.trim().is_empty() && !artist_matches(&m.artist, &singername) {
                continue;
            }
            let hash = item
                .get("hash")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .trim()
                .to_string();
            if hash.is_empty() {
                continue;
            }
            let sec = item.get("duration").and_then(|v| v.as_f64()).unwrap_or(0.0);
            let Some(delta) = duration_penalty(m.duration, sec) else {
                continue;
            };
            let exact = normalize_name(&songname) == normalize_name(&m.title)
                || normalize_name(&songname) == normalize_name(&title);
            let penalty = !exact;
            let better = match &best {
                Some((bp, bd, _)) => (!penalty, delta) < (*bp, *bd),
                None => true,
            };
            if better {
                let album_audio_id = value_to_string(item.get("album_audio_id"));
                best = Some((
                    penalty,
                    delta,
                    KugouSong {
                        hash,
                        album_audio_id,
                        duration_ms: (sec * 1000.0).round() as i64,
                    },
                ));
            }
        }
    }
    let Some((_, _, song)) = best else {
        return Ok(None);
    };

    let j = get_json(
        agent,
        "https://krcs.kugou.com/search",
        &[
            ("ver", "1".into()),
            ("man", "yes".into()),
            ("client", "mobi".into()),
            ("keyword", keyword),
            ("duration", song.duration_ms.max(0).to_string()),
            ("hash", song.hash.clone()),
            ("album_audio_id", song.album_audio_id.clone()),
        ],
        "https://www.kugou.com/",
    )?;
    let candidates = j.get("candidates").and_then(|v| v.as_array());
    let mut best_c: Option<(f64, String, String)> = None;
    if let Some(cands) = candidates {
        for c in cands {
            let id = value_to_string(c.get("id"));
            let key = value_to_string(c.get("accesskey"));
            if id.is_empty() || key.is_empty() {
                continue;
            }
            let cdur = c.get("duration").and_then(|v| v.as_f64()).unwrap_or(0.0);
            if valid_duration(m.duration) && !valid_duration(cdur / 1000.0) {
                continue;
            }
            let target = if valid_duration(m.duration) {
                m.duration * 1000.0
            } else {
                song.duration_ms as f64
            };
            let delta = if cdur > 0.0 {
                (cdur - target).abs()
            } else {
                0.0
            };
            let better = match &best_c {
                Some((bd, _, _)) => delta < *bd,
                None => true,
            };
            if better {
                best_c = Some((delta, id, key));
            }
        }
    }
    let Some((_, id, key)) = best_c else {
        return Ok(None);
    };

    let dl = get_json(
        agent,
        "https://lyrics.kugou.com/download",
        &[
            ("ver", "1".into()),
            ("client", "pc".into()),
            ("fmt", "lrc".into()),
            ("charset", "utf8".into()),
            ("id", id),
            ("accesskey", key),
        ],
        "https://www.kugou.com/",
    )?;
    let content = dl
        .get("content")
        .and_then(|v| v.as_str())
        .unwrap_or("");
    if content.is_empty() {
        return Ok(None);
    }
    let Some(bytes) = decode_base64(content) else {
        return Ok(None);
    };
    let text = String::from_utf8_lossy(&bytes);
    let lines = strip_leading_title(
        parse_lrc(text.trim_start_matches('\u{feff}')),
        &m.title,
    );
    Ok(Lyrics::new(lines, Vec::new()))
}

fn value_to_string(v: Option<&Value>) -> String {
    match v {
        Some(Value::String(s)) => s.trim().to_string(),
        Some(Value::Number(n)) => n.to_string(),
        _ => String::new(),
    }
}

fn decode_base64(s: &str) -> Option<Vec<u8>> {
    let mut out = Vec::with_capacity(s.len() * 3 / 4);
    let mut buf: u32 = 0;
    let mut bits: u32 = 0;
    for b in s.bytes() {
        let v = match b {
            b'A'..=b'Z' => b - b'A',
            b'a'..=b'z' => b - b'a' + 26,
            b'0'..=b'9' => b - b'0' + 52,
            b'+' | b'-' => 62,
            b'/' | b'_' => 63,
            b'=' => break,
            b'\r' | b'\n' | b' ' | b'\t' => continue,
            _ => return None,
        } as u32;
        buf = (buf << 6) | v;
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            out.push((buf >> bits) as u8);
            buf &= (1u32 << bits) - 1;
        }
    }
    Some(out)
}

fn levenshtein(a: &[char], b: &[char]) -> usize {
    let mut prev: Vec<usize> = (0..=b.len()).collect();
    for (i, &ca) in a.iter().enumerate() {
        let mut cur = vec![i + 1; b.len() + 1];
        for (j, &cb) in b.iter().enumerate() {
            let cost = if ca == cb { 0 } else { 1 };
            cur[j + 1] = (prev[j + 1] + 1)
                .min(cur[j] + 1)
                .min(prev[j] + cost);
        }
        prev = cur;
    }
    prev[b.len()]
}

fn title_close_norm(a: &str, b: &str) -> bool {
    if a == b {
        return true;
    }
    let ac: Vec<char> = a.chars().collect();
    let bc: Vec<char> = b.chars().collect();
    let maxlen = ac.len().max(bc.len());
    if maxlen < 5 {
        return false;
    }
    let limit = maxlen / 6;
    if limit == 0 {
        return false;
    }
    levenshtein(&ac, &bc) <= limit
}

/// 允许播放器歌名与曲库有一两个字的版本差异（如“在下着暴雨”对“在下暴雨”）。
fn title_matches(raw: &str, cleaned: &str, cand: &str) -> bool {
    let n = normalize_name(cand);
    if n.is_empty() {
        return false;
    }
    let r = normalize_name(raw);
    let c = normalize_name(cleaned);
    if n == r || (!c.is_empty() && n == c) {
        return true;
    }
    title_close_norm(&r, &n) || (!c.is_empty() && title_close_norm(&c, &n))
}

/// 播放器（如酷狗 SMTC）经常拿不到时长；未知时长时不按时长筛歌，只按歌名和歌手匹配。
fn valid_duration(d: f64) -> bool {
    (30.0..=900.0).contains(&d)
}

/// 时长可信时要求相差不超过 8 秒；任一未知时返回 0（仅表示不扣分）。
fn duration_penalty(want: f64, cand: f64) -> Option<f64> {
    if !valid_duration(want) {
        return Some(0.0);
    }
    if !valid_duration(cand) {
        return None;
    }
    let delta = (cand - want).abs();
    if delta <= 8.0 {
        Some(delta)
    } else {
        None
    }
}

/// 支持多歌手写法：“A/B”“A、B”“A feat. B”只要有一方重合就算匹配。
fn artist_tokens(s: &str) -> Vec<String> {
    let lower = s.to_lowercase();
    let mut cleaned = lower
        .replace("featuring", "\u{1F}")
        .replace("feat.", "\u{1F}")
        .replace("ft.", "\u{1F}")
        .replace(" feat ", "\u{1F}")
        .replace(" ft ", "\u{1F}");
    for sep in [',', '，', '、', '/', '／', '&', '＆', ';', '；', '|'] {
        cleaned = cleaned.replace(sep, "\u{1F}");
    }
    cleaned
        .split('\u{1F}')
        .map(|p| normalize_name(p.trim()))
        .filter(|p| !p.is_empty())
        .collect()
}

fn artist_matches(want: &str, cand: &str) -> bool {
    let w = normalize_name(want);
    let c = normalize_name(cand);
    if w.is_empty() || c.is_empty() {
        return false;
    }
    if w == c {
        return true;
    }
    let wt = artist_tokens(want);
    let ct = artist_tokens(cand);
    wt.iter().any(|a| ct.iter().any(|b| a == b))
        || wt
            .iter()
            .any(|a| ct.iter().any(|b| artist_token_close(a, b)))
}

/// 容忍歌手名一两个字符的写法差异（如 SMTC 的 Hermes 与酷狗曲库的 Herme4）。
fn artist_token_close(a: &str, b: &str) -> bool {
    if a == b {
        return true;
    }
    let ac: Vec<char> = a.chars().collect();
    let bc: Vec<char> = b.chars().collect();
    let maxlen = ac.len().max(bc.len());
    if maxlen < 4 {
        return false;
    }
    let limit = if maxlen >= 9 { 2 } else { 1 };
    levenshtein(&ac, &bc) <= limit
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
    let t = s.trim();
    if t.is_empty() {
        return false;
    }
    let Some((prefix, _)) = t.split_once(|c| c == ':' || c == '：') else {
        return false;
    };
    let prefix = prefix.trim();
    let plen = prefix.chars().count();
    if plen == 0 || plen > 24 {
        return false;
    }
    let low = prefix.to_lowercase();
    if matches!(
        low.as_str(),
        "op" | "sp" | "isrc" | "publisher" | "copyright" | "admin"
    ) {
        return true;
    }
    const KEYS: &[&str] = &[
        "作词", "作曲", "编曲", "制作", "混音", "母带", "和声", "监制", "录音", "配唱",
        "吉他", "贝斯", "弦乐", "出品", "发行", "策划", "统筹", "演唱", "原唱", "翻唱", "授权",
        "lyrics", "composed", "arranged", "produced", "mixed", "mastered", "recorded",
        "producer", "composer", "lyricist", "vocal", "guitar", "bass", "drum", "string",
        "mixing", "mastering", "music",
    ];
    if KEYS.iter().any(|k| low.contains(k)) {
        return true;
    }
    // “词：xxx”“曲：xxx”这种单字署名
    matches!(prefix, "词" | "曲" | "编" | "唱")
}

/// 版权声明/免责声明（常见于酷狗歌词头部）不是歌词正文。
fn is_legal_notice(s: &str) -> bool {
    let t = s.trim();
    if t.is_empty() {
        return false;
    }
    t.contains("未经著作权人许可")
        || t.contains("不得翻唱")
        || t.contains("不得翻录")
        || ((t.starts_with('【') || t.starts_with('[')) && t.contains("著作权"))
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
    // 制作信息 / 版权声明有时夹在开头几行之后（或歌曲结尾），一律不当作歌词展示
    out.retain(|(_, s)| !is_credit_line(s) && !is_legal_notice(s));
    let mut i = 0usize;
    while i < out.len() {
        let (t, s) = &out[i];
        let title_line = *t < 3.0 && s.contains(" - ") && s.chars().count() <= 40;
        let junk = s.is_empty() || title_line;
        if !junk {
            break;
        }
        i += 1;
    }
    out.split_off(i)
}

/// 有些曲库会把纯歌名放在 0 秒作为标题行（不带“歌手 - ”），结合当前歌曲名精确剔除。
fn strip_leading_title(mut lines: Vec<(f64, String)>, title: &str) -> Vec<(f64, String)> {
    if let Some((t, s)) = lines.first() {
        if *t <= 3.0 {
            let got = normalize_name(s);
            let want_clean = normalize_name(&strip_brackets(title));
            let want_full = normalize_name(title);
            if !got.is_empty() && (got == want_clean || got == want_full) {
                lines.remove(0);
            }
        }
    }
    lines
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn duration_unknown_player_skips_duration_filter() {
        assert_eq!(duration_penalty(0.0, 239.05), Some(0.0));
        assert_eq!(duration_penalty(239.0, 239.05).map(|d| d < 0.1), Some(true));
        assert_eq!(duration_penalty(239.0, 260.0), None);
    }

    #[test]
    fn artist_matching_supports_multiple_artists() {
        assert!(artist_matches("飞轮海", "飞轮海"));
        assert!(artist_matches("飞轮海/田馥甄", "飞轮海"));
        assert!(artist_matches("飞轮海", "飞轮海、田馥甄"));
        assert!(artist_matches("A feat. B", "B"));
        assert!(artist_matches("Hermes", "Herme4、Zy"));
        assert!(!artist_matches("飞轮海", "林俊杰"));
        assert!(!artist_matches("周杰伦", "周杰"));
    }

    #[test]
    fn unknown_duration_key_is_stable() {
        assert_eq!(
            media_key("", "只对你有感觉", "飞轮海", "", 0.0),
            media_key("", "只对你有感觉", "飞轮海", "", 0.5)
        );
        assert_ne!(
            media_key("", "只对你有感觉", "飞轮海", "", 239.0),
            media_key("", "只对你有感觉", "飞轮海", "", 0.0)
        );
    }

    #[test]
    fn title_matching_tolerates_tiny_variant_but_not_covers() {
        assert!(title_matches(
            "我的心在下着暴雨",
            "我的心在下着暴雨",
            "我的心在下暴雨"
        ));
        assert!(!title_matches("只对你有感觉", "只对你有感觉", "只对你有感觉（伴奏）"));
        assert!(!title_matches("只对你有感觉", "只对你有感觉", "只对你有感觉 (Remix)"));
    }

    #[test]
    fn base64_decodes_utf8_lrc() {
        let src = "[00:00.00]测试";
        let encoded = "WzAwOjAwLjAwXea1i+ivlQ==";
        let bytes = decode_base64(encoded).unwrap();
        assert_eq!(String::from_utf8(bytes).unwrap(), src);
    }

    #[test]
    fn parse_lrc_skips_title_and_credit_lines() {
        let raw = "[id:$1]\n[00:00.00]飞轮海、田馥甄 - 只对你有感觉\n[00:14.68]作词：张家玮\n[00:20.00]只对你有感觉\n[00:25.00]微笑再美再甜\n";
        let lines = parse_lrc(raw);
        assert_eq!(lines.len(), 2);
        assert_eq!(lines[0].1, "只对你有感觉");
        assert_eq!(lines[1].1, "微笑再美再甜");

        let raw2 = "[ti:最后的借口]\n[00:00.00]最后的借口 - h3R3/罗可Lorkin\n[00:02.50]曲 Composed：h3R3刘清云/罗可Lorkin\n[00:05.20]词 Lyrics：h3R3刘清云/罗可Lorkin\n[00:07.89]制作人 Produced：h3R3刘清云\n[00:12.50]是我的过错 没对你放手\n[00:15.00]我说：别走\n";
        let lines2 = parse_lrc(raw2);
        assert_eq!(lines2.len(), 2);
        assert_eq!(lines2[0].1, "是我的过错 没对你放手");
        assert_eq!(lines2[1].1, "我说：别走");

        let raw3 = "[00:00.00]当果实成熟 - 菲菲公主\n[00:10.00]吹过你的晚风\n[00:12.00]制作人：周成\n[00:14.00]OP：花火音乐\n[00:16.00]【未经著作权人许可不得翻唱翻录或使用】\n[00:18.00]演唱：王宇宙Leto\n[00:20.00]是否也吹过我\n";
        let lines3 = parse_lrc(raw3);
        assert_eq!(lines3.len(), 2);
        assert_eq!(lines3[0].1, "吹过你的晚风");
        assert_eq!(lines3[1].1, "是否也吹过我");
    }

    #[test]
    fn strips_bare_title_line_and_commercial_license() {
        let raw = "[00:00.00]删除访问权限\n[00:01.34]作词：赵清河\n[00:10.76]商用授权：海葵聚音小程序\n[00:16.00]第一句歌词\n";
        let lines = strip_leading_title(parse_lrc(raw), "删除访问权限（Live）");
        assert_eq!(lines.len(), 1);
        assert_eq!(lines[0].1, "第一句歌词");
    }
}