//! 微信 4.x 新消息详情（本地只读）。
//!
//! 与旧版 Python `wisland/services/wechat.py` 保持同一条链路：
//! 1. 只读扫描 Weixin.exe 内存里的 WCDB Config.Cipher，得到各库密钥（只留内存）；
//! 2. 用 SQLCipher 4（AES-256-CBC + HMAC-SHA512）在内存中解密 session.db 并合入 -wal；
//! 3. 轮询 SessionTable，未读数增加的会话视为新消息；第一次只建基线不补发历史；
//! 4. 过滤开启免打扰的群聊 / 联系人，正文只放内存，供收起态预览与悬停查看。

use aes::Aes256;
use cbc::cipher::{block_padding::NoPadding, BlockDecryptMut, KeyIvInit};
use hmac::{Hmac, Mac};
use pbkdf2::pbkdf2_hmac;
use rusqlite::serialize::OwnedData;
use rusqlite::types::Value;
use rusqlite::{Connection, DatabaseName};
use sha2::{Digest, Sha256, Sha512};
use std::collections::{HashMap, HashSet};
use std::ffi::c_void;
use std::fs;
use std::path::{Path, PathBuf};
use std::ptr::NonNull;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{mpsc, Arc, Mutex, OnceLock};
use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

type Aes256CbcDec = cbc::Decryptor<Aes256>;
type HmacSha512 = Hmac<Sha512>;

const PAGE_SZ: usize = 4096;
const KEY_SZ: usize = 32;
const SALT_SZ: usize = 16;
const RESERVE_SZ: usize = 80;
const SQLITE_HDR: &[u8] = b"SQLite format 3\0";
const WAL_HEADER_SZ: usize = 32;
const WAL_FRAME_HEADER_SZ: usize = 24;
const POLL_MS: u64 = 700;

const CIPHER_NAME: &[u8] = b"com.Tencent.WCDB.Config.Cipher";
const CONFIG_XOR_MASK: [u8; 32] = [
    0xd2, 0xc7, 0x44, 0x24, 0x58, 0x02, 0x00, 0x00, 0x00, 0x48, 0x89, 0x44, 0x24, 0x50, 0x48, 0x8b,
    0x45, 0x00, 0x48, 0x84, 0x4c, 0x24, 0x48, 0x48, 0x89, 0x44, 0x25, 0x40, 0x48, 0x58, 0x4c, 0x24,
];
const MAX_USER_ADDR: u64 = 0x0000_8000_0000_0000;
const CONFIG_BLOB_MAX: usize = 1024;

#[derive(Clone, Debug, Default)]
#[allow(dead_code)]
pub struct WeChatMessage {
    pub kind: String,
    pub name: String,
    pub source: String,
    pub time: f64,
    pub sender: String,
    pub chat: String,
    pub sender_name: String,
    pub text: String,
    pub is_group: bool,
    pub unread: u32,
    pub delta: u32,
    /// 收到该消息的微信账号（数据目录对应的 wxid / 展示昵称）
    pub account_id: String,
    pub account_name: String,
}

#[allow(dead_code)]
impl WeChatMessage {
    /// 正文（群聊带发送者前缀），与旧版 `event_body_text` 一致。
    pub fn detail_text(&self) -> String {
        if self.sender_name.is_empty() {
            return self.text.clone();
        }
        if self.text.is_empty() {
            return format!("{} 发来消息", self.sender_name);
        }
        if self.text.starts_with(&format!("{}：", self.sender_name))
            || self.text.starts_with(&format!("{}:", self.sender_name))
        {
            return self.text.clone();
        }
        format!("{}：{}", self.sender_name, self.text)
    }
}

// ───────────────────────── SQLCipher 4 内存解密 ─────────────────────────

pub fn verify_enc_key(enc_key: &[u8], page1: &[u8]) -> bool {
    if enc_key.len() != KEY_SZ || page1.len() < PAGE_SZ {
        return false;
    }
    let salt = &page1[..SALT_SZ];
    let mac_salt: Vec<u8> = salt.iter().map(|b| b ^ 0x3A).collect();
    let mut mac_key = [0u8; KEY_SZ];
    pbkdf2_hmac::<Sha512>(enc_key, &mac_salt, 2, &mut mac_key);
    let Ok(mut hm) = <HmacSha512 as Mac>::new_from_slice(&mac_key) else {
        return false;
    };
    hm.update(&page1[SALT_SZ..PAGE_SZ - RESERVE_SZ + 16]);
    hm.update(&1u32.to_le_bytes());
    hm.verify_slice(&page1[PAGE_SZ - 64..]).is_ok()
}

fn decrypt_page(key: &[u8], page: &[u8], pgno: u32) -> Option<Vec<u8>> {
    if page.len() < PAGE_SZ || key.len() != KEY_SZ {
        return None;
    }
    let iv_start = PAGE_SZ - RESERVE_SZ;
    let iv = &page[iv_start..iv_start + 16];
    let dec = Aes256CbcDec::new_from_slices(key, iv).ok()?;
    if pgno == 1 {
        let mut buf = page[SALT_SZ..PAGE_SZ - RESERVE_SZ].to_vec();
        let out = dec.decrypt_padded_mut::<NoPadding>(&mut buf).ok()?;
        let mut page_out = Vec::with_capacity(PAGE_SZ);
        page_out.extend_from_slice(SQLITE_HDR);
        page_out.extend_from_slice(out);
        page_out.resize(PAGE_SZ, 0);
        Some(page_out)
    } else {
        let mut buf = page[..PAGE_SZ - RESERVE_SZ].to_vec();
        let out = dec.decrypt_padded_mut::<NoPadding>(&mut buf).ok()?;
        let mut page_out = out.to_vec();
        page_out.resize(PAGE_SZ, 0);
        Some(page_out)
    }
}

/// 在内存里解出完整 SQLite 镜像（含 -wal 已提交帧），不落明文文件。
pub fn decrypt_db_bytes(db_path: &Path, key: &[u8]) -> Option<Vec<u8>> {
    let raw = fs::read(db_path).ok()?;
    if raw.len() < PAGE_SZ || key.len() != KEY_SZ {
        return None;
    }
    let mut pages = raw.len() / PAGE_SZ;
    let mut out = vec![0u8; pages * PAGE_SZ];
    for i in 0..pages {
        let page = &raw[i * PAGE_SZ..(i + 1) * PAGE_SZ];
        let dec = decrypt_page(key, page, (i + 1) as u32)?;
        out[i * PAGE_SZ..(i + 1) * PAGE_SZ].copy_from_slice(&dec);
    }
    let wal_path = PathBuf::from(format!("{}-wal", db_path.to_string_lossy()));
    if let Ok(wal) = fs::read(&wal_path) {
        if wal.len() > WAL_HEADER_SZ {
            let salt1 = u32::from_be_bytes([wal[16], wal[17], wal[18], wal[19]]);
            let salt2 = u32::from_be_bytes([wal[20], wal[21], wal[22], wal[23]]);
            let mut pos = WAL_HEADER_SZ;
            let frame = WAL_FRAME_HEADER_SZ + PAGE_SZ;
            while pos + frame <= wal.len() {
                let fh = &wal[pos..pos + WAL_FRAME_HEADER_SZ];
                let pgno = u32::from_be_bytes([fh[0], fh[1], fh[2], fh[3]]);
                let fs1 = u32::from_be_bytes([fh[8], fh[9], fh[10], fh[11]]);
                let fs2 = u32::from_be_bytes([fh[12], fh[13], fh[14], fh[15]]);
                let ep = &wal[pos + WAL_FRAME_HEADER_SZ..pos + frame];
                pos += frame;
                if pgno == 0 || pgno > 2_000_000 || fs1 != salt1 || fs2 != salt2 {
                    continue;
                }
                if let Some(dec) = decrypt_page(key, ep, pgno) {
                    let end = pgno as usize * PAGE_SZ;
                    if end > out.len() {
                        out.resize(pgno as usize * PAGE_SZ, 0);
                        pages = pgno as usize;
                    }
                    out[(pgno as usize - 1) * PAGE_SZ..end].copy_from_slice(&dec);
                }
            }
        }
    }
    let _ = pages;
    // 内存反序列化不支持 WAL 标志位，改成普通 rollback 模式字节
    if out.len() >= 20 {
        out[18] = 1;
        out[19] = 1;
    }
    Some(out)
}

fn open_db_bytes(data: &[u8]) -> Option<Connection> {
    let mut conn = Connection::open_in_memory().ok()?;
    let len = data.len();
    if len == 0 {
        return None;
    }
    let ptr = unsafe { rusqlite::ffi::sqlite3_malloc64(len as u64) as *mut u8 };
    if ptr.is_null() {
        return None;
    }
    unsafe {
        std::ptr::copy_nonoverlapping(data.as_ptr(), ptr, len);
    }
    let owned = unsafe { OwnedData::from_raw_nonnull(NonNull::new(ptr)?, len) };
    conn.deserialize(DatabaseName::Main, owned, true).ok()?;
    Some(conn)
}

// ───────────────────────── 纯函数：解析 / 格式化 ─────────────────────────

fn decode_summary_value(raw: &Value) -> String {
    match raw {
        Value::Null => String::new(),
        Value::Text(s) => s.clone(),
        Value::Blob(data) => {
            if data.is_empty() {
                return String::new();
            }
            let decoded = zstd::stream::decode_all(std::io::Cursor::new(data))
                .unwrap_or_else(|_| data.clone());
            String::from_utf8_lossy(&decoded).into_owned()
        }
        Value::Integer(i) => i.to_string(),
        Value::Real(f) => f.to_string(),
    }
}

pub fn clean_summary(text: &str) -> String {
    let s: String = text.chars().filter(|c| *c != '\0').collect();
    let collapsed = s.split_whitespace().collect::<Vec<_>>().join(" ");
    collapsed.chars().take(400).collect()
}

fn placeholder_for_type(local_type: i64) -> &'static str {
    match local_type as u32 {
        3 => "[图片]",
        34 => "[语音]",
        43 => "[视频]",
        47 => "[表情]",
        48 => "[位置]",
        49 => "[文件/链接]",
        50 => "[通话]",
        51 => "[视频号]",
        10000 => "[系统消息]",
        _ => "",
    }
}

fn resolve_display_name(contacts: &HashMap<String, String>, username: &str, fallback: &str) -> String {
    if !username.is_empty() {
        if let Some(v) = contacts.get(username) {
            if !v.is_empty() {
                return v.clone();
            }
        }
    }
    let fb = fallback.trim();
    if !fb.is_empty() {
        return fb.to_string();
    }
    username.to_string()
}

#[derive(Clone, Debug)]
struct SessionRow {
    username: String,
    unread_count: i64,
    summary: Value,
    last_timestamp: i64,
    last_msg_type: i64,
    last_msg_sender: String,
    last_sender_display_name: String,
}

impl Default for SessionRow {
    fn default() -> Self {
        Self {
            username: String::new(),
            unread_count: 0,
            summary: Value::Null,
            last_timestamp: 0,
            last_msg_type: 0,
            last_msg_sender: String::new(),
            last_sender_display_name: String::new(),
        }
    }
}

fn build_event(row: &SessionRow, contacts: &HashMap<String, String>, delta: u32) -> WeChatMessage {
    let username = row.username.clone();
    let is_group = username.contains("@chatroom");
    let chat_name = {
        let n = resolve_display_name(contacts, &username, "");
        if n.is_empty() { "微信".to_string() } else { n }
    };
    let mut raw_summary = decode_summary_value(&row.summary);
    let mut sender_hint = String::new();
    if is_group {
        if let Some(idx) = raw_summary.find(":\n") {
            let head = &raw_summary[..idx];
            let tail = &raw_summary[idx + 2..];
            if !head.is_empty()
                && head.chars().count() <= 80
                && !head.chars().any(|c| c.is_whitespace())
            {
                sender_hint = head.trim().to_string();
                raw_summary = tail.to_string();
            }
        }
    }
    let mut body = clean_summary(&raw_summary);
    let mut sender_name = String::new();
    if is_group {
        let sender_user = row.last_msg_sender.trim();
        let disp = row.last_sender_display_name.trim();
        if let Some(v) = contacts.get(sender_user).filter(|v| !v.is_empty()) {
            sender_name = v.clone();
        } else if !disp.is_empty() {
            sender_name = disp.to_string();
        } else if !sender_hint.is_empty() {
            sender_name = resolve_display_name(contacts, &sender_hint, "");
        }
        if !sender_user.is_empty() && sender_name == sender_user && !disp.is_empty() {
            sender_name = disp.to_string();
        }
    }
    if body.is_empty() {
        let ph = placeholder_for_type(row.last_msg_type);
        body = if !ph.is_empty() {
            ph.to_string()
        } else if !sender_name.is_empty() {
            "发来消息".to_string()
        } else {
            "收到一条消息".to_string()
        };
    }
    let ts = row.last_timestamp;
    WeChatMessage {
        kind: "wechat".into(),
        name: "微信".into(),
        source: "wechat_db".into(),
        time: if ts > 0 {
            ts as f64
        } else {
            now_secs()
        },
        sender: chat_name.clone(),
        chat: chat_name,
        sender_name,
        text: body,
        is_group,
        unread: row.unread_count.max(0) as u32,
        delta: delta.max(1),
        account_id: String::new(),
        account_name: String::new(),
    }
}

fn now_secs() -> f64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs_f64())
        .unwrap_or(0.0)
}

// ───────────────────────── Windows 进程内存只读密钥扫描 ─────────────────────────

struct ProcessHandle(windows::Win32::Foundation::HANDLE);
impl Drop for ProcessHandle {
    fn drop(&mut self) {
        unsafe {
            let _ = windows::Win32::Foundation::CloseHandle(self.0);
        }
    }
}

fn u64_le(data: &[u8], off: usize) -> u64 {
    if off + 8 > data.len() {
        return 0;
    }
    u64::from_le_bytes([
        data[off],
        data[off + 1],
        data[off + 2],
        data[off + 3],
        data[off + 4],
        data[off + 5],
        data[off + 6],
        data[off + 7],
    ])
}

fn probable_key(data: &[u8]) -> bool {
    if data.len() != KEY_SZ {
        return false;
    }
    let distinct: HashSet<u8> = data.iter().copied().collect();
    distinct.len() >= 15 && !data.iter().all(|b| *b == 0) && !data.iter().all(|b| *b == 255)
}

fn decode_config_blob(blob: &[u8]) -> Vec<(String, Option<String>)> {
    let decoded: Vec<u8> = blob
        .iter()
        .enumerate()
        .map(|(i, b)| b ^ CONFIG_XOR_MASK[i % CONFIG_XOR_MASK.len()])
        .collect();
    let mut out = Vec::new();
    let mut i = 0usize;
    while i + 66 <= decoded.len() {
        if (decoded[i] == b'x' || decoded[i] == b'X') && decoded[i + 1] == b'\'' {
            let start = i + 2;
            let mut j = start;
            while j < decoded.len() && j - start < 192 && decoded[j].is_ascii_hexdigit() {
                j += 1;
            }
            let n = j - start;
            if n >= 64 && j < decoded.len() && decoded[j] == b'\'' {
                if let Ok(run) = std::str::from_utf8(&decoded[start..j]) {
                    let run = run.to_ascii_lowercase();
                    let key = run[..64].to_string();
                    let salt = if run.len() >= 96 {
                        Some(run[64..96].to_string())
                    } else {
                        None
                    };
                    out.push((key, salt));
                    i = j + 1;
                    continue;
                }
            }
        }
        i += 1;
    }
    out
}

fn process_rss(pid: u32) -> usize {
    use windows::Win32::System::ProcessStatus::{K32GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS};
    use windows::Win32::System::Threading::{
        OpenProcess, PROCESS_QUERY_INFORMATION, PROCESS_VM_READ,
    };
    unsafe {
        let Ok(handle) = OpenProcess(PROCESS_QUERY_INFORMATION | PROCESS_VM_READ, false, pid) else {
            return 0;
        };
        let _guard = ProcessHandle(handle);
        let mut pmc = PROCESS_MEMORY_COUNTERS {
            cb: std::mem::size_of::<PROCESS_MEMORY_COUNTERS>() as u32,
            ..Default::default()
        };
        if K32GetProcessMemoryInfo(handle, &mut pmc, pmc.cb).as_bool() {
            pmc.WorkingSetSize
        } else {
            0
        }
    }
}

/// 列出当前运行中的微信**主进程**（多开时每个账号一个根进程）。
/// 微信 4.x 会派生多个同名的 `Weixin.exe` 子进程（渲染/OCR/播放器等），
/// 配置密钥只在根进程内存里，扫描时过滤掉子进程可减少 4~5 倍内存遍历。
pub fn list_weixin_pids() -> Vec<u32> {
    use windows::Win32::System::Diagnostics::ToolHelp::{
        CreateToolhelp32Snapshot, Process32FirstW, Process32NextW, PROCESSENTRY32W,
        TH32CS_SNAPPROCESS,
    };
    let mut procs: Vec<(u32, u32)> = Vec::new();
    unsafe {
        let Ok(snap) = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) else {
            return Vec::new();
        };
        let _guard = ProcessHandle(snap);
        let mut entry = PROCESSENTRY32W {
            dwSize: std::mem::size_of::<PROCESSENTRY32W>() as u32,
            ..Default::default()
        };
        if Process32FirstW(snap, &mut entry).is_ok() {
            loop {
                let end = entry
                    .szExeFile
                    .iter()
                    .position(|c| *c == 0)
                    .unwrap_or(entry.szExeFile.len());
                let name = String::from_utf16_lossy(&entry.szExeFile[..end]);
                if name.eq_ignore_ascii_case("weixin.exe") && entry.th32ProcessID > 0 {
                    procs.push((entry.th32ProcessID, entry.th32ParentProcessID));
                }
                if Process32NextW(snap, &mut entry).is_err() {
                    break;
                }
            }
        }
    }
    let ids: HashSet<u32> = procs.iter().map(|(pid, _)| *pid).collect();
    let mut roots: Vec<(u32, usize)> = procs
        .iter()
        .filter(|(_, ppid)| !ids.contains(ppid))
        .map(|(pid, _)| (*pid, process_rss(*pid)))
        .collect();
    roots.sort_by(|a, b| b.1.cmp(&a.1));
    roots.into_iter().map(|(pid, _)| pid).collect()
}

fn read_mem(handle: windows::Win32::Foundation::HANDLE, addr: u64, size: usize) -> Vec<u8> {
    if size == 0 {
        return Vec::new();
    }
    let mut buf = vec![0u8; size];
    let mut got = 0usize;
    let ok = unsafe {
        windows::Win32::System::Diagnostics::Debug::ReadProcessMemory(
            handle,
            addr as *const c_void,
            buf.as_mut_ptr() as *mut c_void,
            size,
            Some(&mut got),
        )
    };
    if ok.is_ok() {
        buf.truncate(got.min(size));
        buf
    } else {
        Vec::new()
    }
}

fn enum_regions(handle: windows::Win32::Foundation::HANDLE) -> Vec<(u64, usize, u32)> {
    use windows::Win32::System::Memory::{VirtualQueryEx, MEMORY_BASIC_INFORMATION};
    let mut regions = Vec::new();
    let mut addr: u64 = 0;
    let readable = [0x02u32, 0x04, 0x08, 0x10, 0x20, 0x40, 0x80];
    while addr < MAX_USER_ADDR {
        let mut mbi = MEMORY_BASIC_INFORMATION::default();
        let ret = unsafe {
            VirtualQueryEx(
                handle,
                Some(addr as *const c_void),
                &mut mbi,
                std::mem::size_of::<MEMORY_BASIC_INFORMATION>(),
            )
        };
        if ret == 0 {
            break;
        }
        let base = mbi.BaseAddress as u64;
        let size = mbi.RegionSize;
        let protect = mbi.Protect.0;
        if mbi.State.0 == 0x1000 && readable.contains(&protect) && size > 0 && size < 500 * 1024 * 1024 {
            regions.push((base, size, protect));
        }
        let nxt = base.saturating_add(size as u64);
        if nxt <= addr {
            break;
        }
        addr = nxt;
    }
    regions
}

fn find_all(data: &[u8], needle: &[u8]) -> Vec<usize> {
    if needle.is_empty() || data.len() < needle.len() {
        return Vec::new();
    }
    memchr::memmem::find_iter(data, needle).collect()
}

fn scan_config_cipher_keys(
    pid: u32,
    targets: &[(String, String, Vec<u8>)],
    key_sink: &mut HashMap<String, String>,
) -> HashMap<String, String> {
    use windows::Win32::System::Threading::{
        OpenProcess, PROCESS_QUERY_INFORMATION, PROCESS_VM_READ,
    };
    let mut found: HashMap<String, String> = HashMap::new();
    if targets.is_empty() {
        return found;
    }
    let handle = unsafe {
        match OpenProcess(PROCESS_QUERY_INFORMATION | PROCESS_VM_READ, false, pid) {
            Ok(h) => h,
            Err(_) => return found,
        }
    };
    let _guard = ProcessHandle(handle);
    let regions = enum_regions(handle);
    let mut needle_set: HashSet<u64> = HashSet::new();
    for (base, size, protect) in &regions {
        if protect & 0x10 != 0 || protect & 0x20 != 0 {
            continue;
        }
        let data = read_mem(handle, *base, *size);
        if data.is_empty() {
            continue;
        }
        for pos in find_all(&data, CIPHER_NAME) {
            needle_set.insert(*base + pos as u64);
        }
    }
    if needle_set.is_empty() {
        return found;
    }
    let mut patterns: Vec<(u64, Vec<u8>)> = needle_set
        .iter()
        .map(|a| {
            let mut pat = Vec::with_capacity(16);
            pat.extend_from_slice(&a.to_le_bytes());
            pat.extend_from_slice(&(CIPHER_NAME.len() as u64).to_le_bytes());
            (*a, pat)
        })
        .collect();
    patterns.sort_by_key(|p| p.0);

    let mut remaining: Vec<(String, String, Vec<u8>)> = targets.to_vec();
    let mut seen: HashSet<(String, Option<String>)> = HashSet::new();
    for (base, size, protect) in &regions {
        if remaining.is_empty() {
            break;
        }
        if protect & (0x04 | 0x08 | 0x40 | 0x80) == 0 {
            continue;
        }
        let data = read_mem(handle, *base, *size);
        if data.is_empty() {
            continue;
        }
        for (_, pat) in &patterns {
            for pos in find_all(&data, pat) {
                if remaining.is_empty() {
                    break;
                }
                if pos < 0x10 {
                    continue;
                }
                let node_addr = *base + pos as u64 - 0x10;
                let node = read_mem(handle, node_addr, 0x50);
                if node.len() < 0x40 {
                    continue;
                }
                if !needle_set.contains(&u64_le(&node, 0x10))
                    || u64_le(&node, 0x18) != CIPHER_NAME.len() as u64
                {
                    continue;
                }
                let cfg = u64_le(&node, 0x28);
                if !(0x10000..MAX_USER_ADDR).contains(&cfg) {
                    continue;
                }
                let obj = read_mem(handle, cfg + 0x88, 0x28);
                if obj.len() < 0x18 {
                    continue;
                }
                let dptr = u64_le(&obj, 0x8);
                let dlen = u64_le(&obj, 0x10);
                if dlen == 0
                    || dlen > CONFIG_BLOB_MAX as u64
                    || !(0x10000..MAX_USER_ADDR).contains(&dptr)
                {
                    continue;
                }
                let blob = read_mem(handle, dptr, dlen as usize);
                if blob.is_empty() || blob.len() != dlen as usize {
                    continue;
                }
                for (khex, esalt) in decode_config_blob(&blob) {
                    let cand = (khex.clone(), esalt.clone());
                    if !seen.insert(cand) {
                        continue;
                    }
                    let Ok(kb) = decode_hex(&khex) else {
                        continue;
                    };
                    if !probable_key(&kb) {
                        continue;
                    }
                    if let Some(salt) = &esalt {
                        key_sink.entry(salt.clone()).or_insert_with(|| khex.clone());
                    }
                    if let Some(idx) = remaining.iter().position(|(_rel, salt, page1)| {
                        esalt.as_ref().map(|s| s == salt).unwrap_or(true)
                            && verify_enc_key(&kb, page1)
                    }) {
                        let rel = remaining[idx].0.clone();
                        found.insert(rel, khex);
                        remaining.remove(idx);
                    }
                }
            }
        }
    }
    found
}

fn decode_hex(s: &str) -> Result<Vec<u8>, ()> {
    if s.len() % 2 != 0 {
        return Err(());
    }
    let bytes = s.as_bytes();
    let mut out = Vec::with_capacity(s.len() / 2);
    for pair in bytes.chunks(2) {
        let hi = (pair[0] as char).to_digit(16).ok_or(())?;
        let lo = (pair[1] as char).to_digit(16).ok_or(())?;
        out.push(((hi << 4) | lo) as u8);
    }
    Ok(out)
}

// ───────────────────────── 数据目录 / 会话读取 ─────────────────────────

pub fn xwechat_roots() -> Vec<PathBuf> {
    let mut roots: Vec<PathBuf> = Vec::new();
    if let Ok(appdata) = std::env::var("APPDATA") {
        let cfg_dir = PathBuf::from(appdata).join("Tencent").join("xwechat").join("config");
        if let Ok(rd) = fs::read_dir(&cfg_dir) {
            for ent in rd.flatten() {
                let path = ent.path();
                if path.extension().and_then(|e| e.to_str()).map(|e| e.eq_ignore_ascii_case("ini")) != Some(true) {
                    continue;
                }
                let Ok(text) = fs::read_to_string(&path) else {
                    continue;
                };
                let text = text.trim();
                if text.is_empty()
                    || text.len() > 400
                    || text.contains('\r')
                    || text.contains('\n')
                    || text.contains('\0')
                {
                    continue;
                }
                let p = PathBuf::from(text);
                if !p.is_dir() {
                    continue;
                }
                if p.file_name()
                    .and_then(|n| n.to_str())
                    .map(|n| n.eq_ignore_ascii_case("xwechat_files"))
                    == Some(true)
                {
                    roots.push(p);
                } else {
                    roots.push(p.join("xwechat_files"));
                    roots.push(p);
                }
            }
        }
    }
    if let Ok(home) = std::env::var("USERPROFILE") {
        roots.push(PathBuf::from(home).join("Documents").join("xwechat_files"));
    }
    let mut out = Vec::new();
    let mut seen: HashSet<String> = HashSet::new();
    for r in roots {
        let key = fs::canonicalize(&r)
            .unwrap_or_else(|_| r.clone())
            .to_string_lossy()
            .to_ascii_lowercase();
        if seen.insert(key) {
            out.push(r);
        }
    }
    out
}

pub fn discover_accounts() -> Vec<PathBuf> {
    let mut found: Vec<(u128, PathBuf)> = Vec::new();
    for root in xwechat_roots() {
        let Ok(rd) = fs::read_dir(&root) else {
            continue;
        };
        for ent in rd.flatten() {
            let child = ent.path();
            if !child.is_dir() {
                continue;
            }
            let db_dir = child.join("db_storage");
            let sess = db_dir.join("session").join("session.db");
            if !sess.is_file() {
                continue;
            }
            let mut m = fs::metadata(&sess)
                .and_then(|md| md.modified())
                .ok()
                .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
                .map(|d| d.as_nanos())
                .unwrap_or(0);
            let wal = db_dir.join("session").join("session.db-wal");
            if let Ok(md) = fs::metadata(&wal) {
                if let Ok(t) = md.modified() {
                    if let Ok(d) = t.duration_since(UNIX_EPOCH) {
                        m = m.max(d.as_nanos());
                    }
                }
            }
            found.push((m, db_dir));
        }
    }
    found.sort_by(|a, b| b.0.cmp(&a.0));
    found.into_iter().map(|(_, p)| p).collect()
}

type FileSig = (u128, u64, u128, u64);

fn file_sig(path: &Path) -> FileSig {
    let part = |p: &Path| -> (u128, u64) {
        match fs::metadata(p) {
            Ok(md) => {
                let mtime = md
                    .modified()
                    .ok()
                    .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
                    .map(|d| d.as_nanos())
                    .unwrap_or(0);
                (mtime, md.len())
            }
            Err(_) => (0, 0),
        }
    };
    let (m1, s1) = part(path);
    let wal = PathBuf::from(format!("{}-wal", path.to_string_lossy()));
    let (m2, s2) = part(&wal);
    (m1, s1, m2, s2)
}

type BaseRow = (i64, i64, String); // ts, unread, summary fingerprint

pub struct WeChatStore {
    fixed_db_dir: Option<PathBuf>,
    keys: HashMap<String, HashMap<String, String>>,
    /// 各账号会话库密钥实际来自哪个根微信进程 PID（多开时据此把账号精确绑定到对应实例的进程与主窗口）
    key_owner_pid: HashMap<String, u32>,
    pid_sig: Vec<u32>,
    baselines: HashMap<String, HashMap<String, BaseRow>>,
    recent_changes: HashMap<String, HashMap<String, (i64, String, SessionRow)>>,
    contacts: HashMap<String, HashMap<String, String>>,
    mutes: HashMap<String, HashSet<String>>,
    contact_sig: HashMap<String, FileSig>,
    session_sig: HashMap<String, FileSig>,
    initialized: HashSet<String>,
    scan_block: HashMap<(String, Vec<u32>), (f64, f64)>,
    salt_keys: HashMap<String, String>,
    poll_round: u64,
    last_scan_round: u64,
    last_scan_pids: Vec<u32>,
    /// 未能从当前微信进程集合里解出密钥的账号：记录对应的进程集合与会话库签名，
    /// 只要两者都没变化就不再反复全量扫描进程内存（例如已退出登录的旧账号目录）。
    key_miss: HashMap<String, (Vec<u32>, FileSig)>,
    /// 最近一次仅来自免打扰或微信公众号会话的活动时间（用于抑制通用兜底提示）
    ignored_activity_at: f64,
    /// 当前是否开着多个微信实例（供 UI 决定是否显示账号名叠层）
    pub multi_instance: bool,
    pub last_error: String,
}

impl Default for WeChatStore {
    fn default() -> Self {
        Self::new()
    }
}

/// 微信账号目录名形如 `wxid_o2gt67gqp5wi22_55c4`，去掉末尾 4 位十六进制后缀就是 wxid。
fn account_id_from_dir(db_dir: &Path) -> String {
    let name = db_dir
        .parent()
        .and_then(|p| p.file_name())
        .and_then(|n| n.to_str())
        .unwrap_or("")
        .to_string();
    if let Some((head, tail)) = name.rsplit_once('_') {
        if tail.len() == 4 && tail.chars().all(|c| c.is_ascii_hexdigit()) && !head.is_empty() {
            return head.to_string();
        }
    }
    name
}

/// 多开微信时：后台轮询线程负责把「账号 wxid / 昵称 -> 根进程 PID」写进索引，点击消息时只读查询。
/// 每次根进程集合变化都会对称清理已退出实例的条目，避免旧 PID 残留或误指到重启后的新实例。
#[derive(Default)]
struct AccountPidIndex {
    by_id: HashMap<String, u32>,
    by_name: HashMap<String, u32>,
}

static ACCOUNT_PID_INDEX: OnceLock<Mutex<AccountPidIndex>> = OnceLock::new();

fn account_pid_index() -> &'static Mutex<AccountPidIndex> {
    ACCOUNT_PID_INDEX.get_or_init(|| Mutex::new(AccountPidIndex::default()))
}

fn remember_account_pid(account_id: &str, pid: u32) {
    let id = account_id.trim();
    if id.is_empty() || pid == 0 {
        return;
    }
    if let Ok(mut g) = account_pid_index().lock() {
        g.by_id.insert(id.to_string(), pid);
    }
}

fn remember_account_name_pid(account_name: &str, pid: u32) {
    let n = account_name.trim().to_lowercase();
    if n.is_empty() || pid == 0 {
        return;
    }
    if let Ok(mut g) = account_pid_index().lock() {
        g.by_name.insert(n, pid);
    }
}

fn lookup_pid_in_index(map: &AccountPidIndex, account_id: &str, account_name: &str) -> Option<u32> {
    let id = account_id.trim();
    if !id.is_empty() {
        if let Some(&pid) = map.by_id.get(id) {
            return Some(pid);
        }
    }
    let name = account_name.trim().to_lowercase();
    if !name.is_empty() {
        if let Some(&pid) = map.by_name.get(&name) {
            return Some(pid);
        }
    }
    None
}

fn lookup_account_pid(account_id: &str, account_name: &str) -> Option<u32> {
    let g = account_pid_index().lock().ok()?;
    lookup_pid_in_index(&g, account_id, account_name)
}

fn prune_account_pid_index_map(map: &mut AccountPidIndex, live_root_pids: &HashSet<u32>) {
    map.by_id.retain(|_, pid| live_root_pids.contains(pid));
    map.by_name.retain(|_, pid| live_root_pids.contains(pid));
}

fn prune_account_pid_index(live_root_pids: &HashSet<u32>) {
    if let Ok(mut g) = account_pid_index().lock() {
        prune_account_pid_index_map(&mut g, live_root_pids);
    }
}

fn account_recent(db_dir: &Path) -> bool {
    const WINDOW_SECS: u64 = 30 * 24 * 3600;
    for p in [
        db_dir.join("session").join("session.db"),
        db_dir.join("session").join("session.db-wal"),
    ] {
        if let Ok(md) = fs::metadata(&p) {
            if let Ok(t) = md.modified() {
                if t.elapsed().map(|d| d.as_secs() <= WINDOW_SECS).unwrap_or(false) {
                    return true;
                }
            }
        }
    }
    false
}

impl WeChatStore {
    pub fn new() -> Self {
        Self {
            fixed_db_dir: None,
            keys: HashMap::new(),
            key_owner_pid: HashMap::new(),
            pid_sig: Vec::new(),
            baselines: HashMap::new(),
            recent_changes: HashMap::new(),
            contacts: HashMap::new(),
            mutes: HashMap::new(),
            contact_sig: HashMap::new(),
            session_sig: HashMap::new(),
            initialized: HashSet::new(),
            scan_block: HashMap::new(),
            salt_keys: HashMap::new(),
            poll_round: 0,
            last_scan_round: u64::MAX,
            last_scan_pids: Vec::new(),
            key_miss: HashMap::new(),
            ignored_activity_at: 0.0,
            multi_instance: false,
            last_error: String::new(),
        }
    }

    #[allow(dead_code)]
    pub fn with_db_dir(dir: PathBuf) -> Self {
        let mut s = Self::new();
        s.fixed_db_dir = Some(dir);
        s
    }

    fn active_pids(&mut self) -> Vec<u32> {
        let pids = list_weixin_pids();
        if pids != self.pid_sig {
            self.keys.clear();
            self.key_owner_pid.clear();
            self.scan_block.clear();
            self.pid_sig = pids.clone();
            let live: HashSet<u32> = list_wechat_root_pids().into_iter().collect();
            prune_account_pid_index(&live);
        }
        pids
    }

    fn ensure_keys(&mut self, db_dir: &Path, rels: &[&str]) -> HashMap<String, String> {
        let key_dir = db_dir.to_string_lossy().to_string();
        let mut pages: Vec<(String, String, Vec<u8>)> = Vec::new();
        let mut salt_by_rel: HashMap<String, String> = HashMap::new();
        for rel in rels {
            let p = db_dir.join(rel);
            let Ok(raw) = fs::read(&p) else { continue };
            if raw.len() < PAGE_SZ {
                continue;
            }
            let page1 = raw[..PAGE_SZ].to_vec();
            let salt = hex_encode(&page1[..SALT_SZ]);
            salt_by_rel.insert((*rel).to_string(), salt.clone());
            pages.push(((*rel).to_string(), salt, page1));
        }
        if pages.is_empty() {
            return HashMap::new();
        }
        let mut cached = self.keys.get(&key_dir).cloned().unwrap_or_default();
        let unresolved = |cached: &HashMap<String, String>,
                          pages: &[(String, String, Vec<u8>)]|
         -> Vec<(String, String, Vec<u8>)> {
            let mut out = Vec::new();
            for (rel, salt, page1) in pages {
                if let Some(khex) = cached.get(rel) {
                    if let Ok(kb) = decode_hex(khex) {
                        if verify_enc_key(&kb, page1) {
                            continue;
                        }
                    }
                }
                out.push((rel.clone(), salt.clone(), page1.clone()));
            }
            out
        };
        let mut need = unresolved(&cached, &pages);
        if !need.is_empty() {
            let pids = self.active_pids();
            cached = self.keys.get(&key_dir).cloned().unwrap_or_default();
            let mut matched = false;
            for (rel, salt, page1) in need.clone() {
                if let Some(khex) = self.salt_keys.get(&salt).cloned() {
                    if let Ok(kb) = decode_hex(&khex) {
                        if probable_key(&kb) && verify_enc_key(&kb, &page1) {
                            cached.insert(rel, khex);
                            matched = true;
                        }
                    }
                }
            }
            if matched {
                need = unresolved(&cached, &pages);
            }
            // 扫描节流按“当前微信进程集合”全局生效：同一次内存扫描会把进程里所有账号的
            // config 密钥都缓存进 salt_keys，避免多个账号目录在同一轮里重复扫整块进程内存。
            let block_key = (String::new(), pids.clone());
            let now = now_secs();
            let entry = *self.scan_block.get(&block_key).unwrap_or(&(0.0, 2.0));
            // 同一轮 poll 里只要有一个账号扫过当前微信主进程集合，其余账号目录不再重复扫；
            // 下一轮 poll 如果仍有账号缺密钥（例如多开另一个进程里的账号），再继续扫描。
            let scanned_this_round =
                self.last_scan_round == self.poll_round && self.last_scan_pids == pids;
            if !need.is_empty() && !pids.is_empty() && now >= entry.0 && !scanned_this_round {
                self.last_scan_round = self.poll_round;
                self.last_scan_pids = pids.clone();
                for pid in &pids {
                    let got = scan_config_cipher_keys(*pid, &need, &mut self.salt_keys);
                    if !got.is_empty() {
                        // 该根进程内存里含有本账号 session.db 的密钥，证明这个账号就跑在这个根进程里。
                        if got.contains_key("session/session.db") {
                            self.key_owner_pid.insert(key_dir.clone(), *pid);
                            remember_account_pid(&account_id_from_dir(db_dir), *pid);
                        }
                        for (rel, khex) in &got {
                            cached.insert(rel.clone(), khex.clone());
                        }
                        need.retain(|(rel, _, _)| !got.contains_key(rel));
                    }
                    if need.is_empty() {
                        self.scan_block.remove(&block_key);
                        break;
                    }
                }
                if !need.is_empty() {
                    let delay = if entry.0 > 0.0 {
                        (entry.1 * 2.0).min(30.0)
                    } else {
                        2.0
                    };
                    let delay = delay.max(2.0);
                    self.scan_block.insert(block_key, (now + delay, delay));
                }
            }
        }
        // 清理已失效 rel
        cached.retain(|rel, _| salt_by_rel.contains_key(rel));
        self.keys.insert(key_dir, cached.clone());
        salt_by_rel
            .keys()
            .filter_map(|rel| cached.get(rel).map(|k| (rel.clone(), k.clone())))
            .collect()
    }

    fn load_contacts(
        &mut self,
        db_dir: &Path,
        keys: &HashMap<String, String>,
    ) -> HashMap<String, String> {
        let sdir = db_dir.to_string_lossy().to_string();
        let sig = file_sig(&db_dir.join("contact").join("contact.db"));
        if self.contact_sig.get(&sdir) == Some(&sig) {
            if let Some(c) = self.contacts.get(&sdir) {
                return c.clone();
            }
        }
        let mut names: HashMap<String, String> = HashMap::new();
        let mut muted: HashSet<String> = HashSet::new();
        let mut loaded = false;
        if let Some(khex) = keys.get("contact/contact.db") {
            if let Ok(key) = decode_hex(khex) {
                if let Some(data) = decrypt_db_bytes(&db_dir.join("contact").join("contact.db"), &key) {
                    if let Some(conn) = open_db_bytes(&data) {
                        let mut cols: HashSet<String> = HashSet::new();
                        if let Ok(mut stmt) = conn.prepare("PRAGMA table_info(contact)") {
                            if let Ok(mut rows) = stmt.query([]) {
                                while let Ok(Some(r)) = rows.next() {
                                    if let Ok(name) = r.get::<_, String>(1) {
                                        cols.insert(name);
                                    }
                                }
                            }
                        }
                        if cols.contains("username") {
                            let nick_expr = if cols.contains("nick_name") {
                                "nick_name"
                            } else if cols.contains("nickname") {
                                "nickname"
                            } else {
                                "''"
                            };
                            let remark_expr = if cols.contains("remark") { "remark" } else { "''" };
                            let has_notify = cols.contains("chat_room_notify");
                            let has_flag = cols.contains("flag");
                            let mut select = vec!["username".to_string(), nick_expr.to_string(), remark_expr.to_string()];
                            if has_notify {
                                select.push("chat_room_notify".into());
                            }
                            if has_flag {
                                select.push("flag".into());
                            }
                            let sql = format!("SELECT {} FROM contact", select.join(", "));
                            if let Ok(mut stmt) = conn.prepare(&sql) {
                                if let Ok(mut rows) = stmt.query([]) {
                                    while let Ok(Some(r)) = rows.next() {
                                        let uname_v: Value = r.get(0).unwrap_or(Value::Null);
                                        let uname = value_text(&uname_v);
                                        if uname.is_empty() {
                                            continue;
                                        }
                                        let nick = value_text(&r.get::<_, Value>(1).unwrap_or(Value::Null));
                                        let remark = value_text(&r.get::<_, Value>(2).unwrap_or(Value::Null));
                                        let disp = if !remark.is_empty() {
                                            remark
                                        } else if !nick.is_empty() {
                                            nick
                                        } else {
                                            uname.clone()
                                        };
                                        names.insert(uname.clone(), disp);
                                        let mut idx = 3usize;
                                        let notify_val = if has_notify {
                                            let v = value_int(&r.get::<_, Value>(idx).unwrap_or(Value::Null));
                                            idx += 1;
                                            v
                                        } else {
                                            None
                                        };
                                        let flag_val = if has_flag {
                                            value_int(&r.get::<_, Value>(idx).unwrap_or(Value::Null)).unwrap_or(0)
                                        } else {
                                            0
                                        };
                                        if uname.ends_with("@chatroom") {
                                            if has_notify && notify_val == Some(0) {
                                                muted.insert(uname);
                                            }
                                        } else if (flag_val & 512) != 0 {
                                            muted.insert(uname);
                                        }
                                    }
                                }
                            }
                        }
                        loaded = true;
                    }
                }
            }
        }
        if loaded {
            self.contact_sig.insert(sdir.clone(), sig);
            self.contacts.insert(sdir.clone(), names.clone());
            self.mutes.insert(sdir.clone(), muted);
        } else if !self.contacts.contains_key(&sdir) {
            self.contacts.insert(sdir.clone(), HashMap::new());
            self.mutes.insert(sdir.clone(), HashSet::new());
        }
        self.contacts.get(&sdir).cloned().unwrap_or(names)
    }

    fn load_sessions(&self, db_dir: &Path, key_hex: &str) -> Option<Vec<SessionRow>> {
        let key = decode_hex(key_hex).ok()?;
        let data = decrypt_db_bytes(&db_dir.join("session").join("session.db"), &key)?;
        let conn = open_db_bytes(&data)?;
        let mut cols: HashSet<String> = HashSet::new();
        if let Ok(mut stmt) = conn.prepare("PRAGMA table_info(SessionTable)") {
            if let Ok(mut rows) = stmt.query([]) {
                while let Ok(Some(r)) = rows.next() {
                    if let Ok(name) = r.get::<_, String>(1) {
                        cols.insert(name);
                    }
                }
            }
        }
        let needed = [
            "username",
            "unread_count",
            "summary",
            "last_timestamp",
            "last_msg_type",
            "last_msg_sender",
            "last_sender_display_name",
        ];
        let mut sel: Vec<String> = Vec::new();
        for c in needed {
            if cols.contains(c) {
                sel.push(c.to_string());
            } else if c == "last_timestamp" && cols.contains("sort_timestamp") {
                sel.push("sort_timestamp AS last_timestamp".into());
            } else {
                sel.push(format!("NULL AS {c}"));
            }
        }
        let mut where_sql = String::new();
        if cols.contains("last_timestamp") {
            where_sql = "WHERE last_timestamp > 0".into();
        } else if cols.contains("sort_timestamp") {
            where_sql = "WHERE sort_timestamp > 0".into();
        }
        let sql = format!(
            "SELECT {} FROM SessionTable {} ORDER BY last_timestamp ASC",
            sel.join(", "),
            where_sql
        );
        let mut out = Vec::new();
        let mut stmt = conn.prepare(&sql).ok()?;
        let mut rows = stmt.query([]).ok()?;
        while let Ok(Some(r)) = rows.next() {
            out.push(SessionRow {
                username: value_text(&r.get::<_, Value>(0).unwrap_or(Value::Null)),
                unread_count: value_int(&r.get::<_, Value>(1).unwrap_or(Value::Null)).unwrap_or(0),
                summary: r.get::<_, Value>(2).unwrap_or(Value::Null),
                last_timestamp: value_int(&r.get::<_, Value>(3).unwrap_or(Value::Null)).unwrap_or(0),
                last_msg_type: value_int(&r.get::<_, Value>(4).unwrap_or(Value::Null)).unwrap_or(0),
                last_msg_sender: value_text(&r.get::<_, Value>(5).unwrap_or(Value::Null)),
                last_sender_display_name: value_text(&r.get::<_, Value>(6).unwrap_or(Value::Null)),
            });
        }
        Some(out)
    }

    /// 最近是否有免打扰或微信公众号活动（任务栏闪烁兜底提示时用于跳过）
    pub fn ignored_activity_recent(&self, window_secs: f64) -> bool {
        self.ignored_activity_at > 0.0 && now_secs() - self.ignored_activity_at <= window_secs
    }

    pub fn poll(&mut self, force: bool) -> Vec<WeChatMessage> {
        self.last_error.clear();
        self.poll_round = self.poll_round.wrapping_add(1);
        self.multi_instance = detect_multi_instance();
        let dirs: Vec<PathBuf> = if let Some(d) = &self.fixed_db_dir {
            vec![d.clone()]
        } else {
            discover_accounts()
        };
        let mut all: Vec<WeChatMessage> = Vec::new();
        for db_dir in dirs {
            let sdir = db_dir.to_string_lossy().to_string();
            // 首次启动只给最近 30 天内活跃过的账号建基线，避免对历史旧号逐一解密扫密钥
            if !self.initialized.contains(&sdir) && self.fixed_db_dir.is_none() && !account_recent(&db_dir) {
                continue;
            }
            match self.poll_dir(&db_dir, force) {
                Ok(evs) => all.extend(evs),
                Err(e) => {
                    if self.last_error.is_empty() {
                        self.last_error = e;
                    }
                }
            }
        }
        all.sort_by(|a, b| a.time.partial_cmp(&b.time).unwrap_or(std::cmp::Ordering::Equal));
        all
    }

    fn poll_dir(&mut self, db_dir: &Path, force: bool) -> Result<Vec<WeChatMessage>, String> {
        let sdir = db_dir.to_string_lossy().to_string();
        let sess_path = db_dir.join("session").join("session.db");
        let sig = file_sig(&sess_path);
        if !force && self.session_sig.get(&sdir) == Some(&sig) && self.initialized.contains(&sdir) {
            return Ok(Vec::new());
        }
        let pids_sig = list_weixin_pids();
        if !force {
            if let Some((mpids, msig)) = self.key_miss.get(&sdir) {
                if *mpids == pids_sig && *msig == sig {
                    return Ok(Vec::new());
                }
            }
        }
        let keys = self.ensure_keys(db_dir, &["session/session.db", "contact/contact.db"]);
        let Some(skey) = keys.get("session/session.db").cloned() else {
            if self.fixed_db_dir.is_none() {
                self.key_miss.insert(sdir.clone(), (pids_sig, sig));
            }
            return Ok(Vec::new());
        };
        self.key_miss.remove(&sdir);
        let contacts = self.load_contacts(db_dir, &keys);
        if let Some(&owner_pid) = self.key_owner_pid.get(&sdir) {
            let aid = account_id_from_dir(db_dir);
            remember_account_pid(&aid, owner_pid);
            let aname = contacts
                .get(&aid)
                .filter(|s| !s.trim().is_empty())
                .cloned()
                .unwrap_or_else(|| aid.clone());
            remember_account_name_pid(&aname, owner_pid);
        }
        let muted = self.mutes.get(&sdir).cloned().unwrap_or_default();
        let Some(rows) = self.load_sessions(db_dir, &skey) else {
            return Ok(Vec::new());
        };
        let now = now_secs();
        let first = !self.initialized.contains(&sdir);
        let base = self.baselines.get(&sdir).cloned().unwrap_or_default();
        // 免打扰 / 微信公众号会话出现新变化时记下时间：任务栏闪烁若来自它们，
        // 即使在库里拿不到可提示详情，也不走通用兜底（避免破坏过滤）。
        let ignored_hit = rows.iter().any(|r| {
            if !muted.contains(&r.username) && !is_official_account(&r.username) {
                return false;
            }
            let body = clean_summary(&decode_summary_value(&r.summary));
            let fp = short_hash(&body);
            match base.get(&r.username) {
                None => r.unread_count > 0 && r.last_timestamp as f64 >= now - 30.0,
                Some((pts, pu, pfp)) => {
                    (r.unread_count > *pu || r.last_timestamp > *pts || fp != *pfp)
                        && r.last_timestamp as f64 >= now - 20.0
                }
            }
        });
        if ignored_hit && !first {
            self.ignored_activity_at = now;
        }
        let mut recent = self.recent_changes.get(&sdir).cloned().unwrap_or_default();
        let (new_base, mut events) =
            evaluate_sessions(&rows, &base, &contacts, &muted, &mut recent, first, force, now);
        self.recent_changes.insert(sdir.clone(), recent);
        self.baselines.insert(sdir.clone(), new_base);
        self.session_sig.insert(sdir.clone(), sig);
        self.initialized.insert(sdir);
        if first {
            return Ok(Vec::new());
        }
        if !events.is_empty() {
            let account_id = account_id_from_dir(db_dir);
            let account_name = contacts
                .get(&account_id)
                .filter(|s| !s.trim().is_empty())
                .cloned()
                .unwrap_or_else(|| account_id.clone());
            for ev in &mut events {
                ev.account_id = account_id.clone();
                ev.account_name = account_name.clone();
            }
        }
        Ok(events)
    }
}

fn window_title(hwnd: windows::Win32::Foundation::HWND) -> String {
    use windows::Win32::UI::WindowsAndMessaging::{GetWindowTextLengthW, GetWindowTextW};
    unsafe {
        let n = GetWindowTextLengthW(hwnd);
        if n <= 0 {
            return String::new();
        }
        let mut buf = vec![0u16; (n + 1) as usize];
        let got = GetWindowTextW(hwnd, &mut buf);
        String::from_utf16_lossy(&buf[..got.max(0) as usize])
    }
}

fn window_class(hwnd: windows::Win32::Foundation::HWND) -> String {
    use windows::Win32::UI::WindowsAndMessaging::GetClassNameW;
    unsafe {
        let mut buf = [0u16; 256];
        let got = GetClassNameW(hwnd, &mut buf);
        String::from_utf16_lossy(&buf[..got.max(0) as usize])
    }
}

fn is_tray_helper_title(title: &str) -> bool {
    let t = title.trim().to_lowercase();
    if t.is_empty() {
        return false;
    }
    t.contains("trayiconmessagewindow")
        || matches!(
            t.as_str(),
            "wxtrayiconwindow" | "wxmessagewindow" | "wechattrayiconwindow"
        )
}

/// 一次 Toolhelp 快照拿到所有微信进程 PID，后续枚举窗口只做 PID 比对，
/// 避免对系统中每个隐藏窗口逐个 OpenProcess / 查询映像路径导致卡顿或阻塞。
fn weixin_process_ids() -> HashSet<u32> {
    use windows::Win32::System::Diagnostics::ToolHelp::{
        CreateToolhelp32Snapshot, Process32FirstW, Process32NextW, PROCESSENTRY32W, TH32CS_SNAPPROCESS,
    };
    let mut out = HashSet::new();
    unsafe {
        let Ok(snap) = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) else {
            return out;
        };
        let _guard = ProcessHandle(snap);
        let mut entry = PROCESSENTRY32W {
            dwSize: std::mem::size_of::<PROCESSENTRY32W>() as u32,
            ..Default::default()
        };
        if Process32FirstW(snap, &mut entry).is_ok() {
            loop {
                let end = entry
                    .szExeFile
                    .iter()
                    .position(|c| *c == 0)
                    .unwrap_or(entry.szExeFile.len());
                let name = String::from_utf16_lossy(&entry.szExeFile[..end]);
                if is_wechat_exe_name(&name) {
                    out.insert(entry.th32ProcessID);
                }
                if Process32NextW(snap, &mut entry).is_err() {
                    break;
                }
            }
        }
    }
    out
}

/// 从 (pid, ppid) 列表里筛出根微信进程：其父进程不是微信进程（排除 wxocr / wxutility 等子进程）。
fn root_pids_from_pairs(pairs: &[(u32, u32)]) -> Vec<u32> {
    let ids: HashSet<u32> = pairs.iter().map(|(pid, _)| *pid).collect();
    let mut roots: Vec<u32> = pairs
        .iter()
        .filter(|(_, ppid)| !ids.contains(ppid))
        .map(|(pid, _)| *pid)
        .filter(|pid| *pid > 0)
        .collect();
    roots.sort_unstable();
    roots.dedup();
    roots
}

/// 当前所有根微信进程 PID（兼容 4.x `Weixin.exe` 与 3.x `WeChat.exe`，多开时每个账号一个根进程）。
fn list_wechat_root_pids() -> Vec<u32> {
    use windows::Win32::System::Diagnostics::ToolHelp::{
        CreateToolhelp32Snapshot, Process32FirstW, Process32NextW, PROCESSENTRY32W, TH32CS_SNAPPROCESS,
    };
    let mut pairs: Vec<(u32, u32)> = Vec::new();
    unsafe {
        let Ok(snap) = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) else {
            return Vec::new();
        };
        let _guard = ProcessHandle(snap);
        let mut entry = PROCESSENTRY32W {
            dwSize: std::mem::size_of::<PROCESSENTRY32W>() as u32,
            ..Default::default()
        };
        if Process32FirstW(snap, &mut entry).is_ok() {
            loop {
                let end = entry
                    .szExeFile
                    .iter()
                    .position(|c| *c == 0)
                    .unwrap_or(entry.szExeFile.len());
                let name = String::from_utf16_lossy(&entry.szExeFile[..end]);
                if is_wechat_exe_name(&name) {
                    pairs.push((entry.th32ProcessID, entry.th32ParentProcessID));
                }
                if Process32NextW(snap, &mut entry).is_err() {
                    break;
                }
            }
        }
    }
    root_pids_from_pairs(&pairs)
}

/// 判断当前是否同时开着多个微信实例。
/// 微信多开时每个账号会有独立的根 `Weixin.exe` 进程（其父进程不是微信进程）。
fn detect_multi_instance() -> bool {
    list_wechat_root_pids().len() >= 2
}

fn window_pid(hwnd: windows::Win32::Foundation::HWND) -> u32 {
    use windows::Win32::UI::WindowsAndMessaging::GetWindowThreadProcessId;
    let mut pid = 0u32;
    unsafe {
        GetWindowThreadProcessId(hwnd, Some(&mut pid));
    }
    pid
}

fn enum_top_windows() -> Vec<windows::Win32::Foundation::HWND> {
    use windows::core::BOOL;
    use windows::Win32::Foundation::{HWND, LPARAM};
    use windows::Win32::UI::WindowsAndMessaging::EnumWindows;
    unsafe extern "system" fn collect(hwnd: HWND, lparam: LPARAM) -> BOOL {
        unsafe {
            let out = &mut *(lparam.0 as *mut Vec<HWND>);
            out.push(hwnd);
        }
        BOOL(1)
    }
    let mut out: Vec<HWND> = Vec::new();
    unsafe {
        let _ = EnumWindows(Some(collect), LPARAM(&mut out as *mut _ as isize));
    }
    out
}

fn is_window_cloaked(hwnd: windows::Win32::Foundation::HWND) -> bool {
    use windows::Win32::Graphics::Dwm::{DwmGetWindowAttribute, DWMWA_CLOAKED};
    let mut v = 0u32;
    let hr = unsafe {
        DwmGetWindowAttribute(
            hwnd,
            DWMWA_CLOAKED,
            &mut v as *mut u32 as *mut c_void,
            std::mem::size_of::<u32>() as u32,
        )
    };
    hr.is_ok() && v != 0
}

const WS_EX_TOOLWINDOW_I: isize = 0x0000_0080;
const WS_EX_APPWINDOW_I: isize = 0x0004_0000;
const WS_EX_NOACTIVATE_I: isize = 0x0800_0000;

fn window_rect(hwnd: windows::Win32::Foundation::HWND) -> (i32, i32, i32, i32) {
    use windows::Win32::Foundation::RECT;
    use windows::Win32::UI::WindowsAndMessaging::GetWindowRect;
    let mut r = RECT::default();
    unsafe {
        let _ = GetWindowRect(hwnd, &mut r);
    }
    (r.left, r.top, r.right - r.left, r.bottom - r.top)
}

/// 窗口“正常状态（非最小化）”的宽高：最小化时 `GetWindowRect` 只有 160x28，会误杀最小化的主窗口。
fn window_normal_size(hwnd: windows::Win32::Foundation::HWND) -> (i32, i32) {
    use windows::Win32::UI::WindowsAndMessaging::{GetWindowPlacement, WINDOWPLACEMENT};
    unsafe {
        let mut wp: WINDOWPLACEMENT = std::mem::zeroed();
        wp.length = std::mem::size_of::<WINDOWPLACEMENT>() as u32;
        if GetWindowPlacement(hwnd, &mut wp).is_ok() {
            let w = wp.rcNormalPosition.right - wp.rcNormalPosition.left;
            let h = wp.rcNormalPosition.bottom - wp.rcNormalPosition.top;
            if w > 0 && h > 0 {
                return (w, h);
            }
        }
    }
    let (_, _, w, h) = window_rect(hwnd);
    (w, h)
}

/// 微信 4.x / 3.x 主面板固定标题（不包含昵称或 wxid，独立聊天窗口标题才是联系人昵称）。
fn is_main_window_title(title: &str) -> bool {
    matches!(
        title.trim().to_lowercase().as_str(),
        "微信" | "weixin" | "wechat"
    )
}

/// 纯逻辑打分：从同一根进程的顶层窗口里挑出真正的主面板，排除托盘/IME/工具小窗和独立聊天弹窗。
fn main_window_candidate_score(
    title: &str,
    class_name: &str,
    normal_w: i32,
    normal_h: i32,
    iconic: bool,
    visible: bool,
) -> Option<i64> {
    if !is_main_window_title(title) {
        return None;
    }
    let helper_classes = [
        "IME",
        "MSCTFIME UI",
        "GDI+ Hook Window Class",
        "Electron_NotifyIconHostWindow",
        "Base_PowerMessageWindow",
        "Chrome_SystemMessageWindow",
        "DisplayICC_SystemMessageWindow",
    ];
    if helper_classes.contains(&class_name) || class_name.contains("ToolSaveBits") {
        return None;
    }
    if is_tray_helper_title(title) {
        return None;
    }
    // 正常尺寸至少达到主面板级别，排除 170x191 / 246x68 这类悬浮提示小窗。
    if normal_w < 260 || normal_h < 200 {
        return None;
    }
    let state_score: i64 = if visible && !iconic {
        300
    } else if iconic {
        100
    } else {
        0
    };
    let area_score: i64 = ((normal_w as i64) * (normal_h as i64)).min(5_000_000) / 1000;
    Some(10_000 + state_score + area_score)
}

/// 在指定根进程 PID 下精确查找它的微信主窗口（包含最小化与收进托盘 `SW_HIDE` 的状态）。
fn find_main_window_for_pid(pid: u32) -> Option<windows::Win32::Foundation::HWND> {
    use windows::Win32::UI::WindowsAndMessaging::{GetWindowLongPtrW, IsWindowVisible, GWL_EXSTYLE};
    if pid == 0 {
        return None;
    }
    let mut best: Option<(i64, windows::Win32::Foundation::HWND)> = None;
    for h in enum_top_windows() {
        if window_pid(h) != pid {
            continue;
        }
        unsafe {
            let ex = GetWindowLongPtrW(h, GWL_EXSTYLE);
            if ex & WS_EX_TOOLWINDOW_I != 0 && ex & WS_EX_APPWINDOW_I == 0 {
                continue;
            }
            if ex & WS_EX_NOACTIVATE_I != 0 && ex & WS_EX_APPWINDOW_I == 0 {
                continue;
            }
        }
        let title = window_title(h);
        let cls = window_class(h);
        let (nw, nh) = window_normal_size(h);
        let iconic = is_iconic(h);
        let visible = unsafe { IsWindowVisible(h).as_bool() };
        if let Some(score) = main_window_candidate_score(&title, &cls, nw, nh, iconic, visible) {
            if best.map(|(bs, _)| score > bs).unwrap_or(true) {
                best = Some((score, h));
            }
        }
    }
    best.map(|(_, h)| h)
}

/// 找到已经显示在桌面/任务栏（Alt-Tab）里的微信主窗口，Z 序最靠上的那个。
fn find_visible_wechat_window() -> Option<windows::Win32::Foundation::HWND> {
    use windows::Win32::UI::WindowsAndMessaging::{
        GetWindow, GetWindowLongPtrW, IsWindowVisible, GWL_EXSTYLE, GW_OWNER,
    };
    let pids = weixin_process_ids();
    if pids.is_empty() {
        return None;
    }
    for h in enum_top_windows() {
        if !pids.contains(&window_pid(h)) {
            continue;
        }
        unsafe {
            if !IsWindowVisible(h).as_bool() {
                continue;
            }
            let ex = GetWindowLongPtrW(h, GWL_EXSTYLE);
            if ex & WS_EX_TOOLWINDOW_I != 0 && ex & WS_EX_APPWINDOW_I == 0 {
                continue;
            }
            if ex & WS_EX_NOACTIVATE_I != 0 && ex & WS_EX_APPWINDOW_I == 0 {
                continue;
            }
            if GetWindow(h, GW_OWNER).is_ok() && ex & WS_EX_APPWINDOW_I == 0 {
                continue;
            }
            if is_window_cloaked(h) {
                continue;
            }
            let title = window_title(h);
            if title.trim().is_empty() || is_tray_helper_title(&title) {
                continue;
            }
            return Some(h);
        }
    }
    None
}

/// 找被收进托盘的微信主窗口（不可见但仍在进程里，标题为 微信/Weixin/WeChat）。
fn find_hidden_wechat_window() -> Option<windows::Win32::Foundation::HWND> {
    use windows::Win32::UI::WindowsAndMessaging::{GetWindow, GetWindowLongPtrW, IsWindowVisible, GWL_EXSTYLE, GW_OWNER};
    let helper_classes = [
        "IME",
        "MSCTFIME UI",
        "GDI+ Hook Window Class",
        "Electron_NotifyIconHostWindow",
        "Base_PowerMessageWindow",
    ];
    let pids = weixin_process_ids();
    if pids.is_empty() {
        return None;
    }
    let mut best: Option<((i32, i64), windows::Win32::Foundation::HWND)> = None;
    for h in enum_top_windows() {
        if !pids.contains(&window_pid(h)) {
            continue;
        }
        unsafe {
            if IsWindowVisible(h).as_bool() || GetWindow(h, GW_OWNER).is_ok() {
                continue;
            }
            let title = window_title(h);
            let t = title.trim();
            if t.is_empty() || is_tray_helper_title(t) {
                continue;
            }
            let ex = GetWindowLongPtrW(h, GWL_EXSTYLE);
            if ex & WS_EX_TOOLWINDOW_I != 0 && ex & WS_EX_APPWINDOW_I == 0 {
                continue;
            }
            if ex & WS_EX_NOACTIVATE_I != 0 && ex & WS_EX_APPWINDOW_I == 0 {
                continue;
            }
            if is_window_cloaked(h) {
                continue;
            }
            let cls = window_class(h);
            if helper_classes.contains(&cls.as_str()) || cls.ends_with("_WidgetWin_0") {
                continue;
            }
            let (_, _, w, ht) = window_rect(h);
            if w < 200 || ht < 200 {
                continue;
            }
            let main_title = matches!(t.to_lowercase().as_str(), "微信" | "weixin" | "wechat") as i32;
            let score = (main_title, (w as i64) * (ht as i64));
            if best.map(|(s, _)| score > s).unwrap_or(true) {
                best = Some((score, h));
            }
        }
    }
    best.map(|(_, h)| h)
}

fn is_iconic(hwnd: windows::Win32::Foundation::HWND) -> bool {
    use windows::Win32::UI::WindowsAndMessaging::IsIconic;
    unsafe { IsIconic(hwnd).as_bool() }
}

fn is_window(hwnd: windows::Win32::Foundation::HWND) -> bool {
    use windows::Win32::UI::WindowsAndMessaging::IsWindow;
    unsafe { IsWindow(Some(hwnd)).as_bool() }
}

/// 把已有窗口切到前台；参考旧版 `WindowService.activate`，必要时临时 AttachThreadInput。
fn activate_window(hwnd: windows::Win32::Foundation::HWND) -> bool {
    use windows::Win32::System::Threading::{AttachThreadInput, GetCurrentThreadId};
    use windows::Win32::UI::WindowsAndMessaging::{
        BringWindowToTop, GetForegroundWindow, GetWindowThreadProcessId, SetForegroundWindow,
        ShowWindow, SW_RESTORE,
    };
    if !is_window(hwnd) {
        return false;
    }
    unsafe {
        if is_iconic(hwnd) {
            let _ = ShowWindow(hwnd, SW_RESTORE);
        }
        let mut ok = SetForegroundWindow(hwnd).as_bool();
        if !ok || GetForegroundWindow() != hwnd {
            let fg = GetForegroundWindow();
            let cur_tid = GetCurrentThreadId();
            let fg_tid = if !fg.0.is_null() {
                GetWindowThreadProcessId(fg, None)
            } else {
                0
            };
            let tgt_tid = GetWindowThreadProcessId(hwnd, None);
            let mut attached: Vec<u32> = Vec::new();
            for t in [fg_tid, tgt_tid] {
                if t != 0 && t != cur_tid && AttachThreadInput(cur_tid, t, true).as_bool() {
                    attached.push(t);
                }
            }
            let _ = BringWindowToTop(hwnd);
            ok = SetForegroundWindow(hwnd).as_bool();
            for t in attached {
                let _ = AttachThreadInput(cur_tid, t, false);
            }
        }
        let _ = BringWindowToTop(hwnd);
        ok || GetForegroundWindow() == hwnd
    }
}

/// 微信 4.x Qt 托盘图标的回调消息号（`WM_APP + 0x65`），实测自 Weixin 4.2.2.14。
/// Qt 的事件分发器会在本实例自己的 GUI 线程消息循环里拦截 `0x8065`，按 `LOWORD(lParam)` 分发托盘事件；
/// `lParam = WM_LBUTTONDBLCLK (0x0203)` 对应 `QSystemTrayIcon::DoubleClick`，由微信自己执行原生托盘恢复。
const WX_TRAY_CALLBACK_MSG: u32 = 0x8065;
const WM_LBUTTONDBLCLK_WX: usize = 0x0203;
const TRAY_RESTORE_TIMEOUT_MS: u64 = 2600;
const TRAY_RESTORE_RETRY_MS: u64 = 1200;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum RestoreStep {
    /// 已经正常显示在桌面：只置前激活。
    ActivateOnly,
    /// 最小化状态：投递 `WM_SYSCOMMAND/SC_RESTORE` 让窗口自身恢复，再置前。
    MinimizedRestore,
    /// 收在托盘里（不可见）：投递该实例自己的托盘双击回调消息恢复，绝不裸调 `ShowWindow` 强弹。
    TrayCallbackRestore,
}

fn plan_restore(shown: bool, iconic: bool, _multi_instance: bool) -> RestoreStep {
    if iconic {
        RestoreStep::MinimizedRestore
    } else if shown {
        RestoreStep::ActivateOnly
    } else {
        RestoreStep::TrayCallbackRestore
    }
}

/// `Ctrl+Alt+W` 是系统独占全局热键（微信二进制中 `RegisterHotKey` 失败不重试）：
/// 多开时永远只能到达第一个注册的实例，因此多开时严禁发送全局热键去恢复指定窗口。
fn should_send_global_hotkey(multi_instance: bool) -> bool {
    !multi_instance
}

fn post_wechat_tray_double_click(hwnd: windows::Win32::Foundation::HWND) -> bool {
    use windows::Win32::Foundation::{LPARAM, WPARAM};
    use windows::Win32::UI::WindowsAndMessaging::PostMessageW;
    unsafe {
        PostMessageW(
            Some(hwnd),
            WX_TRAY_CALLBACK_MSG,
            WPARAM(0),
            LPARAM(WM_LBUTTONDBLCLK_WX as isize),
        )
        .is_ok()
    }
}

fn post_restore_command(hwnd: windows::Win32::Foundation::HWND) -> bool {
    use windows::Win32::Foundation::{LPARAM, WPARAM};
    use windows::Win32::UI::WindowsAndMessaging::{PostMessageW, SC_RESTORE, WM_SYSCOMMAND};
    unsafe {
        PostMessageW(
            Some(hwnd),
            WM_SYSCOMMAND,
            WPARAM(SC_RESTORE as usize),
            LPARAM(0),
        )
        .is_ok()
    }
}

/// 在调用方（工作线程）内安全恢复指定主窗口：只做异步消息投递与轮询观察，绝不阻塞 Wisland UI 线程。
/// 任何分支都不对隐藏主窗口调用 `ShowWindow(SW_SHOW)`（那会绕过微信托盘恢复逻辑导致 Qt 主界面卡死）。
fn restore_window_inner(hwnd: windows::Win32::Foundation::HWND, multi_instance: bool) {
    use windows::Win32::UI::WindowsAndMessaging::IsWindowVisible;
    if !is_window(hwnd) {
        return;
    }
    let shown = is_window_shown(hwnd);
    let iconic = is_iconic(hwnd);
    match plan_restore(shown, iconic, multi_instance) {
        RestoreStep::ActivateOnly => {
            let _ = activate_window(hwnd);
        }
        RestoreStep::MinimizedRestore => {
            let _ = post_restore_command(hwnd);
            let deadline = Instant::now() + Duration::from_millis(900);
            while Instant::now() < deadline {
                if !is_window(hwnd) {
                    return;
                }
                if !is_iconic(hwnd) {
                    break;
                }
                thread::sleep(Duration::from_millis(40));
            }
            // 最小化窗口走常规 `activate_window`（内部 `SW_RESTORE` 仅处理最小化到任务栏的窗口）兜底并置前。
            let _ = activate_window(hwnd);
        }
        RestoreStep::TrayCallbackRestore => {
            let _ = post_wechat_tray_double_click(hwnd);
            let start = Instant::now();
            let mut retried = false;
            loop {
                if !is_window(hwnd) {
                    return;
                }
                if is_window_shown(hwnd) {
                    let _ = activate_window(hwnd);
                    return;
                }
                let elapsed = start.elapsed().as_millis() as u64;
                if elapsed >= TRAY_RESTORE_TIMEOUT_MS {
                    break;
                }
                if !retried && elapsed >= TRAY_RESTORE_RETRY_MS {
                    retried = true;
                    let _ = post_wechat_tray_double_click(hwnd);
                }
                thread::sleep(Duration::from_millis(40));
            }
            // 单实例下全局热键不存在“发给另一个微信”的歧义，可作为第二通道由微信自身恢复。
            // 多开时绝不发全局热键（否则只会弹第一个微信），也绝不退回裸 `ShowWindow`。
            if is_window(hwnd) && !is_window_shown(hwnd) && should_send_global_hotkey(multi_instance) {
                let _ = send_wechat_restore_hotkey();
                let deadline = Instant::now() + Duration::from_millis(1600);
                while Instant::now() < deadline {
                    if !is_window(hwnd) {
                        return;
                    }
                    if unsafe { IsWindowVisible(hwnd).as_bool() } && !is_window_cloaked(hwnd) {
                        let _ = activate_window(hwnd);
                        return;
                    }
                    thread::sleep(Duration::from_millis(40));
                }
            }
        }
    }
}

fn spawn_restore_window(hwnd: windows::Win32::Foundation::HWND, multi_instance: bool) {
    let raw = hwnd.0 as isize;
    thread::spawn(move || {
        let hwnd = windows::Win32::Foundation::HWND(raw as *mut c_void);
        restore_window_inner(hwnd, multi_instance);
    });
}

/// 发送微信自带的「打开微信」全局快捷键 Ctrl+Alt+W（与旧版 config apps.restore_hotkey 一致）。
fn send_wechat_restore_hotkey() -> bool {
    use windows::Win32::UI::Input::KeyboardAndMouse::{
        keybd_event, KEYBD_EVENT_FLAGS, KEYEVENTF_KEYUP, VK_CONTROL, VK_MENU,
    };
    let keys = [VK_CONTROL.0 as u8, VK_MENU.0 as u8, b'W'];
    unsafe {
        for &vk in &keys {
            keybd_event(vk, 0, KEYBD_EVENT_FLAGS(0), 0);
        }
        for &vk in keys.iter().rev() {
            keybd_event(vk, 0, KEYEVENTF_KEYUP, 0);
        }
    }
    true
}

fn wechat_process_running() -> bool {
    !weixin_process_ids().is_empty()
}

fn is_window_shown(hwnd: windows::Win32::Foundation::HWND) -> bool {
    use windows::Win32::UI::WindowsAndMessaging::IsWindowVisible;
    unsafe { IsWindowVisible(hwnd).as_bool() && !is_window_cloaked(hwnd) }
}

/// 打开 / 唤起已运行的微信主面板（对齐旧版 `WindowService.open_or_focus`）：
/// 1. 已有可见窗口 → 激活；
/// 2. 主窗口收在托盘里 → 优先投递该实例自己的托盘双击恢复消息，单实例超时才用 Ctrl+Alt+W；
///    全程不再对隐藏主窗口裸调 `ShowWindow`，避免绕过 Qt 托盘逻辑卡死主界面；
/// 3. 多开时不在本函数里盲弹/盲发全局热键，交给 `open_wechat_account` 按根 PID 定向处理；
/// 4. 进程在但窗口没找到 → 只尝试恢复已有窗口，不重复启动新微信；
/// 5. 完全没运行 → 才启动 Weixin.exe。
pub fn open_wechat() {
    let root_pids = list_wechat_root_pids();
    if root_pids.len() >= 2 {
        open_wechat_account("", "");
        return;
    }
    if let Some(hwnd) = find_visible_wechat_window() {
        let _ = activate_window(hwnd);
        return;
    }
    if let Some(hidden) = find_hidden_wechat_window() {
        spawn_restore_window(hidden, false);
        return;
    }
    if wechat_process_running() {
        // 单实例下全局快捷键安全（不存在第二个实例抢热键），仅由微信自己恢复。
        if send_wechat_restore_hotkey() {
            thread::spawn(|| {
                let deadline = Instant::now() + Duration::from_millis(1800);
                loop {
                    if let Some(hwnd) = find_visible_wechat_window() {
                        let _ = activate_window(hwnd);
                        return;
                    }
                    if Instant::now() >= deadline {
                        // 兜底也只走安全恢复（托盘消息），不裸 `ShowWindow` 强弹隐藏窗口。
                        if let Some(&pid) = list_wechat_root_pids().first() {
                            if let Some(hwnd) = find_main_window_for_pid(pid) {
                                restore_window_inner(hwnd, false);
                            }
                        }
                        return;
                    }
                    thread::sleep(Duration::from_millis(40));
                }
            });
        }
        return;
    }
    for cand in [
        r"C:\Program Files\Tencent\Weixin\Weixin.exe",
        r"C:\Program Files (x86)\Tencent\Weixin\Weixin.exe",
        r"C:\Program Files\Tencent\WeChat\WeChat.exe",
        r"C:\Program Files (x86)\Tencent\WeChat\WeChat.exe",
    ] {
        if Path::new(cand).is_file() && std::process::Command::new(cand).spawn().is_ok() {
            return;
        }
    }
}

/// 枚举所有微信主窗口（可见或收进托盘），带标题，用于多账号定向唤起。
fn wechat_main_windows() -> Vec<(windows::Win32::Foundation::HWND, String, bool)> {
    use windows::Win32::UI::WindowsAndMessaging::{
        GetWindow, GetWindowLongPtrW, IsWindowVisible, GWL_EXSTYLE, GW_OWNER,
    };
    let helper_classes = [
        "IME",
        "MSCTFIME UI",
        "GDI+ Hook Window Class",
        "Electron_NotifyIconHostWindow",
        "Base_PowerMessageWindow",
    ];
    let pids = weixin_process_ids();
    let mut out = Vec::new();
    if pids.is_empty() {
        return out;
    }
    for h in enum_top_windows() {
        if !pids.contains(&window_pid(h)) {
            continue;
        }
        unsafe {
            let ex = GetWindowLongPtrW(h, GWL_EXSTYLE);
            if ex & WS_EX_TOOLWINDOW_I != 0 && ex & WS_EX_APPWINDOW_I == 0 {
                continue;
            }
            if ex & WS_EX_NOACTIVATE_I != 0 && ex & WS_EX_APPWINDOW_I == 0 {
                continue;
            }
            if GetWindow(h, GW_OWNER).is_ok() && ex & WS_EX_APPWINDOW_I == 0 {
                continue;
            }
            if is_window_cloaked(h) {
                continue;
            }
            let title = window_title(h);
            let t = title.trim();
            if t.is_empty() || is_tray_helper_title(t) {
                continue;
            }
            let cls = window_class(h);
            if helper_classes.contains(&cls.as_str()) || cls.ends_with("_WidgetWin_0") {
                continue;
            }
            let (w, ht) = window_normal_size(h);
            if w < 200 || ht < 200 {
                continue;
            }
            let visible = IsWindowVisible(h).as_bool() && !is_window_cloaked(h);
            out.push((h, t.to_string(), visible));
        }
    }
    out
}

/// 在所有候选窗口标题里做匹配：只有**唯一**命中时才返回索引。
/// 两个微信 4.x 主窗口标题都叫「微信」，昵称或 `wxid_` 根本不在标题里；绝不凭模糊同名瞎猜。
fn unique_title_match(titles: &[String], id: &str, name: &str) -> Option<usize> {
    let mut targets: Vec<String> = Vec::new();
    for s in [name.trim(), id.trim()] {
        if !s.is_empty() {
            let low = s.to_lowercase();
            if !targets.contains(&low) {
                targets.push(low);
            }
        }
    }
    if targets.is_empty() {
        return None;
    }
    let matched: Vec<usize> = titles
        .iter()
        .enumerate()
        .filter(|(_, t)| {
            let tl = t.to_lowercase();
            targets.iter().any(|tg| tl.contains(tg))
        })
        .map(|(i, _)| i)
        .collect();
    if matched.len() == 1 {
        Some(matched[0])
    } else {
        None
    }
}

/// 点击多账号消息时，精确打开对应账号的主面板，绝不启动新微信实例、绝不把窗口搞卡死。
/// 本函数在 Wisland UI 线程被调用，因此只做线程派生立即返回，所有窗口枚举与恢复都在工作线程内完成。
pub fn open_wechat_account(account_id: &str, account_name: &str) {
    let id = account_id.trim().to_string();
    let name = account_name.trim().to_string();
    thread::spawn(move || {
        open_wechat_account_inner(&id, &name);
    });
}

fn open_wechat_account_inner(id: &str, name: &str) {
    let root_pids = list_wechat_root_pids();
    let multi = root_pids.len() >= 2;

    // 1. 最优先：按会话库密钥所属根进程 PID 精确找到这个账号所在的微信实例。
    if let Some(pid) = lookup_account_pid(id, name).filter(|p| root_pids.contains(p)) {
        let deadline = Instant::now() + Duration::from_millis(1500);
        loop {
            if let Some(hwnd) = find_main_window_for_pid(pid) {
                restore_window_inner(hwnd, multi);
                return;
            }
            if Instant::now() >= deadline {
                // 已明确知道是哪个实例但该实例窗口暂未枚举到：绝不转去弹别的实例或启动新微信。
                return;
            }
            thread::sleep(Duration::from_millis(60));
        }
    }

    // 2. 暂无 PID 映射时（例如通用闪烁提示，或密钥首轮尚未扫完）：按各根 PID 的主窗口标题做“唯一命中”匹配。
    let mut entries: Vec<(u32, windows::Win32::Foundation::HWND, String)> = Vec::new();
    for &pid in &root_pids {
        if let Some(h) = find_main_window_for_pid(pid) {
            entries.push((pid, h, window_title(h)));
        }
    }
    if entries.len() != root_pids.len() {
        // 部分根进程的主窗口正隐藏句柄重建时，用原有宽匹配补齐候选仅用于唯一标题判断。
        for (h, t, _vis) in wechat_main_windows() {
            let wp = window_pid(h);
            if root_pids.contains(&wp) && !entries.iter().any(|(_, eh, _)| *eh == h) {
                entries.push((wp, h, t));
            }
        }
    }
    let titles: Vec<String> = entries.iter().map(|(_, _, t)| t.clone()).collect();
    if let Some(idx) = unique_title_match(&titles, id, name) {
        restore_window_inner(entries[idx].1, multi);
        return;
    }

    // 3. 单实例（或未检测到多开）但没有匹配昵称：直接定位这个唯一根进程的主窗口。
    if !multi {
        if let Some(&pid) = root_pids.first() {
            if let Some(hwnd) = find_main_window_for_pid(pid) {
                restore_window_inner(hwnd, false);
                return;
            }
        }
        if root_pids.is_empty() {
            // 完全没运行微信：走原有启动分支（只有 `wechat_process_running()` 为 false 才会真正启动 exe）。
            open_wechat();
            return;
        }
        if let Some(hwnd) = find_visible_wechat_window().or_else(find_hidden_wechat_window) {
            restore_window_inner(hwnd, false);
        }
        return;
    }

    // 4. 确认多开、但无法确定具体账号（例如未读闪屏产生的通用提示）：
    //    绝不发全局 `Ctrl+Alt+W`、绝不裸 `ShowWindow`、绝不启动新实例。
    //    若当前恰好只有一个根窗口收在托盘/未显示，其余都已在桌面显示，则定向恢复这唯一一个未显示的实例；
    //    否则只把已在桌面显示的窗口提到前台，不做任何有风险的动作。
    let unshown: Vec<windows::Win32::Foundation::HWND> = entries
        .iter()
        .map(|(_, h, _)| *h)
        .filter(|h| !is_window_shown(*h))
        .collect();
    if unshown.len() == 1 {
        restore_window_inner(unshown[0], true);
        return;
    }
    if let Some(hwnd) = find_visible_wechat_window() {
        let _ = activate_window(hwnd);
    }
}

/// 是否为微信公众号 / 订阅号折叠会话：不读取、不提示（但同步基线）。
/// - `gh_*`：单个公众号 / 服务号的原始 ID
/// - `brandsessionholder` / `brandservicesessionholder`：新版微信的订阅号、服务号折叠消息
fn is_official_account(username: &str) -> bool {
    let u = username.trim().to_ascii_lowercase();
    u.starts_with("gh_")
        || u.contains("brandsessionholder")
        || u.contains("brandservicesessionholder")
        || u == "mphelper"
        || u.contains("officialaccount")
}

/// 对比上一轮基线与本轮会话行，挑出需要提示的新消息（纯逻辑，便于测试）。
fn evaluate_sessions(
    rows: &[SessionRow],
    base: &HashMap<String, BaseRow>,
    contacts: &HashMap<String, String>,
    muted: &HashSet<String>,
    recent: &mut HashMap<String, (i64, String, SessionRow)>,
    first: bool,
    force: bool,
    now: f64,
) -> (HashMap<String, BaseRow>, Vec<WeChatMessage>) {
    let mut new_base: HashMap<String, BaseRow> = HashMap::new();
    let mut events: Vec<WeChatMessage> = Vec::new();
    recent.retain(|_, (ts, _, _)| *ts as f64 >= now - 20.0);
    for row in rows {
        let username = row.username.clone();
        if username.is_empty() {
            continue;
        }
        let unread = row.unread_count.max(0);
        let ts = row.last_timestamp;
        let body = clean_summary(&decode_summary_value(&row.summary));
        // 图片/表情/语音等消息的 summary 常常为空，但 last_msg_type 能给出占位文案；
        // 只要占位文案存在就允许提示，避免漏掉这类新消息。
        let has_body = !body.is_empty() || !placeholder_for_type(row.last_msg_type).is_empty();
        let fp = short_hash(&body);
        new_base.insert(username.clone(), (ts, unread, fp.clone()));
        if first {
            continue;
        }
        if muted.contains(&username) || is_official_account(&username) {
            // 免打扰 / 微信公众号会话：不提醒，但同步基线，之后取消免打扰或打开公众号时不会补提醒积压消息
            recent.remove(&username);
            continue;
        }
        match base.get(&username) {
            None => {
                if unread > 0 && ts as f64 >= now - 30.0 && has_body {
                    events.push(build_event(row, contacts, unread.max(1) as u32));
                }
            }
            Some((prev_ts, prev_unread, prev_fp)) => {
                let delta = (unread - *prev_unread).max(0);
                let advanced = ts > *prev_ts || fp != *prev_fp;
                if delta > 0 && advanced && has_body {
                    events.push(build_event(row, contacts, delta as u32));
                    recent.remove(&username);
                } else if advanced
                    && delta == 0
                    && ts > *prev_ts
                    && ts as f64 >= now - 20.0
                    && has_body
                {
                    if force {
                        events.push(build_event(row, contacts, 1));
                        recent.remove(&username);
                    } else {
                        recent.insert(username.clone(), (ts, fp, row.clone()));
                    }
                }
            }
        }
    }
    if force && events.is_empty() {
        for (username, (ts, _, row)) in recent.iter() {
            if !muted.contains(username) && *ts as f64 >= now - 20.0 {
                events.push(build_event(row, contacts, 1));
            }
        }
        recent.clear();
    }
    events.sort_by(|a, b| a.time.partial_cmp(&b.time).unwrap_or(std::cmp::Ordering::Equal));
    (new_base, events)
}

fn hex_encode(data: &[u8]) -> String {
    let mut s = String::with_capacity(data.len() * 2);
    for b in data {
        s.push_str(&format!("{:02x}", b));
    }
    s
}

fn short_hash(text: &str) -> String {
    let mut h = Sha256::new();
    h.update(text.as_bytes());
    let digest = h.finalize();
    hex_encode(&digest[..5])
}

fn value_text(v: &Value) -> String {
    match v {
        Value::Null => String::new(),
        Value::Text(s) => s.clone(),
        Value::Blob(b) => String::from_utf8_lossy(b).into_owned(),
        Value::Integer(i) => i.to_string(),
        Value::Real(f) => f.to_string(),
    }
}

fn value_int(v: &Value) -> Option<i64> {
    match v {
        Value::Integer(i) => Some(*i),
        Value::Real(f) => Some(*f as i64),
        Value::Text(s) => s.trim().parse::<i64>().ok(),
        _ => None,
    }
}

// ───────────────────────── 任务栏闪烁监听（HSHELL_FLASH） ─────────────────────────
//
// 微信窗口已打开（但被别的窗口挡住）时，新消息往往不会增加 unread_count，
// 只会闪烁任务栏。旧版 Python 通过 SHELLHOOK 的 HSHELL_FLASH 触发 force 轮询；
// 这里用独立的隐藏窗口线程监听，收到微信进程的闪烁后立刻强制重读会话库。

const HSHELL_FLASH: u32 = 0x8006;
const FLASH_GRACE_MS: u64 = 2200;

thread_local! {
    static SHELL_FLASH_TX: std::cell::RefCell<Option<mpsc::Sender<()>>> =
        const { std::cell::RefCell::new(None) };
}

fn is_wechat_exe_name(name: &str) -> bool {
    name.eq_ignore_ascii_case("weixin.exe") || name.eq_ignore_ascii_case("wechat.exe")
}

fn window_is_wechat(hwnd: windows::Win32::Foundation::HWND) -> bool {
    use windows::core::PWSTR;
    use windows::Win32::System::Threading::{
        OpenProcess, QueryFullProcessImageNameW, PROCESS_NAME_FORMAT, PROCESS_QUERY_LIMITED_INFORMATION,
    };
    use windows::Win32::UI::WindowsAndMessaging::GetWindowThreadProcessId;
    unsafe {
        let mut pid = 0u32;
        GetWindowThreadProcessId(hwnd, Some(&mut pid));
        if pid == 0 {
            return false;
        }
        let Ok(handle) = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid) else {
            return false;
        };
        let _guard = ProcessHandle(handle);
        let mut buf = [0u16; 1024];
        let mut sz = buf.len() as u32;
        if QueryFullProcessImageNameW(handle, PROCESS_NAME_FORMAT(0), PWSTR(buf.as_mut_ptr()), &mut sz).is_ok() {
            let full = String::from_utf16_lossy(&buf[..sz as usize]);
            let base = Path::new(&full)
                .file_name()
                .and_then(|s| s.to_str())
                .unwrap_or("");
            return is_wechat_exe_name(base);
        }
    }
    false
}

unsafe extern "system" fn shell_hook_wndproc(
    hwnd: windows::Win32::Foundation::HWND,
    msg: u32,
    wparam: windows::Win32::Foundation::WPARAM,
    lparam: windows::Win32::Foundation::LPARAM,
) -> windows::Win32::Foundation::LRESULT {
    use windows::Win32::Foundation::HWND;
    use windows::Win32::UI::WindowsAndMessaging::{DefWindowProcW, RegisterWindowMessageW};
    unsafe {
        let shell_msg = RegisterWindowMessageW(windows::core::w!("SHELLHOOK"));
        if shell_msg != 0 && msg == shell_msg && wparam.0 as u32 == HSHELL_FLASH {
            let target = HWND(lparam.0 as *mut c_void);
            if window_is_wechat(target) {
                SHELL_FLASH_TX.with(|cell| {
                    if let Some(tx) = cell.borrow().as_ref() {
                        let _ = tx.send(());
                    }
                });
            }
        }
        DefWindowProcW(hwnd, msg, wparam, lparam)
    }
}

/// 启动隐藏窗口线程监听 SHELLHOOK；微信任务栏闪烁时通过 channel 通知轮询线程。
fn start_shell_flash_watcher() -> mpsc::Receiver<()> {
    let (tx, rx) = mpsc::channel();
    thread::spawn(move || unsafe {
        use windows::core::w;
        use windows::Win32::Foundation::HINSTANCE;
        use windows::Win32::System::LibraryLoader::GetModuleHandleW;
        use windows::Win32::UI::WindowsAndMessaging::{
            CreateWindowExW, DeregisterShellHookWindow, DispatchMessageW, GetMessageW,
            RegisterClassExW, RegisterShellHookWindow, TranslateMessage, MSG, WNDCLASSEXW, WS_EX_NOACTIVATE,
            WS_EX_TOOLWINDOW, WS_POPUP,
        };
        let Ok(hmod) = GetModuleHandleW(None) else { return };
        let hinst = HINSTANCE(hmod.0);
        let class_name = w!("WislandShellHookWnd");
        let wc = WNDCLASSEXW {
            cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
            lpfnWndProc: Some(shell_hook_wndproc),
            hInstance: hinst,
            lpszClassName: class_name,
            ..Default::default()
        };
        let _ = RegisterClassExW(&wc);
        let Ok(hwnd) = CreateWindowExW(
            WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE,
            class_name,
            w!("WislandShellHook"),
            WS_POPUP,
            0,
            0,
            0,
            0,
            None,
            None,
            Some(hinst),
            None,
        ) else {
            return;
        };
        SHELL_FLASH_TX.with(|cell| {
            *cell.borrow_mut() = Some(tx);
        });
        let reg = RegisterShellHookWindow(hwnd).as_bool();
        if reg {
            let mut msg = MSG::default();
            while GetMessageW(&mut msg, None, 0, 0).as_bool() {
                let _ = TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
            let _ = DeregisterShellHookWindow(hwnd);
        }
        SHELL_FLASH_TX.with(|cell| {
            cell.borrow_mut().take();
        });
    });
    rx
}

fn generic_wechat_event() -> WeChatMessage {
    WeChatMessage {
        kind: "wechat".into(),
        name: "微信".into(),
        source: "flash".into(),
        time: now_secs(),
        sender: "微信".into(),
        chat: "新消息".into(),
        sender_name: String::new(),
        text: "有新消息，点击打开微信查看".into(),
        is_group: false,
        unread: 1,
        delta: 1,
        account_id: String::new(),
        account_name: String::new(),
    }
}

// ───────────────────────── 后台轮询服务 ─────────────────────────

#[derive(Default)]
pub struct WeChatShared {
    pub unread: u32,
    pub seq: u64,
    pub pending: Vec<WeChatMessage>,
    /// 当前是否开着多个微信实例（每次轮询同步）
    pub multi_instance: bool,
}

pub struct WeChatHandle {
    pub shared: Arc<Mutex<WeChatShared>>,
    stop: Arc<AtomicBool>,
}

impl WeChatHandle {
    pub fn start(enabled: bool) -> Self {
        let shared = Arc::new(Mutex::new(WeChatShared::default()));
        let stop = Arc::new(AtomicBool::new(false));
        if enabled {
            let sh = shared.clone();
            let st = stop.clone();
            thread::spawn(move || {
                let mut store = WeChatStore::new();
                let flash_rx = start_shell_flash_watcher();
                // 任务栏闪烁后的强制轮询窗口：微信可能先闪任务栏、稍后才提交会话库，
                // 在窗口内以约 180ms 的间隔强制重读，拿到详情后立即提示；
                // 若窗口结束仍读不到新行，则退回通用「微信新消息」提示。
                let mut flash_deadline: Option<Instant> = None;
                let mut flash_waiting = false;
                let mut last_flash_at: Option<Instant> = None;
                let mut last_emit: Option<Instant> = None;
                let mut next_poll = Instant::now();
                let push_events = |events: Vec<WeChatMessage>| {
                    if let Ok(mut g) = sh.lock() {
                        for ev in events {
                            g.unread = g.unread.saturating_add(ev.delta.max(1));
                            g.seq = g.seq.wrapping_add(1);
                            g.pending.push(ev);
                        }
                    }
                };
                while !st.load(Ordering::Relaxed) {
                    let now = Instant::now();
                    if now >= next_poll {
                        if let Some(deadline) = flash_deadline {
                            let expired = now > deadline;
                            let events = store.poll(true);
                            if let Ok(mut g) = sh.lock() {
                                g.multi_instance = store.multi_instance;
                            }
                            let got = !events.is_empty();
                            if got {
                                last_emit = Some(Instant::now());
                                push_events(events);
                                flash_deadline = None;
                                flash_waiting = false;
                                next_poll = Instant::now() + Duration::from_millis(POLL_MS);
                            } else if expired {
                                // 只拿到任务栏闪烁、库里迟迟没有新行：退回通用提示，避免完全没反馈
                                if flash_waiting {
                                    let stale = last_emit
                                        .map(|t| t.elapsed() < Duration::from_secs(3))
                                        .unwrap_or(false);
                                    let ignored_only = store.ignored_activity_recent(8.0);
                                    if !stale && !ignored_only {
                                        last_emit = Some(Instant::now());
                                        push_events(vec![generic_wechat_event()]);
                                    }
                                }
                                flash_deadline = None;
                                flash_waiting = false;
                                next_poll = Instant::now() + Duration::from_millis(POLL_MS);
                            } else {
                                next_poll = Instant::now() + Duration::from_millis(180);
                            }
                        } else {
                            let events = store.poll(false);
                            if let Ok(mut g) = sh.lock() {
                                g.multi_instance = store.multi_instance;
                            }
                            if !events.is_empty() {
                                last_emit = Some(Instant::now());
                                push_events(events);
                            }
                            next_poll = Instant::now() + Duration::from_millis(POLL_MS);
                        }
                    }
                    let wait = next_poll
                        .saturating_duration_since(Instant::now())
                        .min(Duration::from_millis(POLL_MS));
                    match flash_rx.recv_timeout(wait) {
                        Ok(()) => {
                            while flash_rx.try_recv().is_ok() {}
                            let now = Instant::now();
                            // 与旧版一致：同类任务栏闪烁 8 秒内去重，刚提示过 2 秒内不重复触发
                            let flash_throttled = last_flash_at
                                .map(|t| now.duration_since(t) < Duration::from_secs(8))
                                .unwrap_or(false);
                            let recently_emitted = last_emit
                                .map(|t| now.duration_since(t) < Duration::from_secs(2))
                                .unwrap_or(false);
                            if !flash_throttled && !recently_emitted {
                                last_flash_at = Some(now);
                                flash_deadline = Some(now + Duration::from_millis(FLASH_GRACE_MS));
                                flash_waiting = true;
                                next_poll = now;
                            }
                        }
                        Err(mpsc::RecvTimeoutError::Timeout) => {}
                        Err(mpsc::RecvTimeoutError::Disconnected) => {
                            thread::sleep(Duration::from_millis(100));
                        }
                    }
                }
            });
        }
        Self { shared, stop }
    }

    pub fn clear_unread(&self) {
        if let Ok(mut g) = self.shared.lock() {
            g.unread = 0;
        }
    }
}

impl Drop for WeChatHandle {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn config_blob_decodes_literal_key_and_salt() {
        let key = "0123456789abcdef".repeat(4);
        let salt = "fedcba9876543210".repeat(2);
        let plain = format!("prefix x'{}{}' suffix", key, salt);
        let blob: Vec<u8> = plain
            .bytes()
            .enumerate()
            .map(|(i, b)| b ^ CONFIG_XOR_MASK[i % CONFIG_XOR_MASK.len()])
            .collect();
        let got = decode_config_blob(&blob);
        assert_eq!(got.len(), 1);
        assert_eq!(got[0].0, key);
        assert_eq!(got[0].1.as_deref(), Some(salt.as_str()));
    }

    #[test]
    fn build_event_splits_group_sender_and_placeholder() {
        let mut contacts = HashMap::new();
        contacts.insert("123@chatroom".to_string(), "项目群".to_string());
        contacts.insert("wxid_a".to_string(), "张三".to_string());
        let row = SessionRow {
            username: "123@chatroom".into(),
            unread_count: 2,
            summary: Value::Text("wxid_a:\n晚上一起吃饭".into()),
            last_timestamp: 1_700_000_000,
            last_msg_type: 1,
            last_msg_sender: "wxid_a".into(),
            last_sender_display_name: "".into(),
        };
        let ev = build_event(&row, &contacts, 2);
        assert_eq!(ev.chat, "项目群");
        assert_eq!(ev.sender_name, "张三");
        assert_eq!(ev.text, "晚上一起吃饭");
        assert_eq!(ev.detail_text(), "张三：晚上一起吃饭");
        assert_eq!(ev.delta, 2);

        let row2 = SessionRow {
            summary: Value::Null,
            last_msg_type: 3,
            ..row.clone()
        };
        assert_eq!(build_event(&row2, &contacts, 1).text, "[图片]");
    }

    #[test]
    fn evaluate_sessions_detects_increment_and_skips_muted() {
        let mut contacts = HashMap::new();
        contacts.insert("wxid_a".into(), "阿一".into());
        contacts.insert("123@chatroom".into(), "免打扰群".into());
        let mut base: HashMap<String, BaseRow> = HashMap::new();
        base.insert(
            "wxid_a".into(),
            (1_700_000_000, 1, short_hash(&clean_summary("旧消息"))),
        );
        base.insert(
            "123@chatroom".into(),
            (1_700_000_000, 1, short_hash(&clean_summary("旧群消息"))),
        );
        let rows = vec![
            SessionRow {
                username: "wxid_a".into(),
                unread_count: 3,
                summary: Value::Text("新消息".into()),
                last_timestamp: 1_700_000_010,
                last_msg_type: 1,
                ..Default::default()
            },
            SessionRow {
                username: "123@chatroom".into(),
                unread_count: 9,
                summary: Value::Text("免打扰群里的新消息".into()),
                last_timestamp: 1_700_000_012,
                last_msg_type: 1,
                ..Default::default()
            },
        ];
        let mut muted = HashSet::new();
        muted.insert("123@chatroom".to_string());
        let mut recent = HashMap::new();
        let now = 1_700_000_015.0;
        let (new_base, events) = evaluate_sessions(
            &rows,
            &base,
            &contacts,
            &muted,
            &mut recent,
            false,
            false,
            now,
        );
        assert_eq!(events.len(), 1, "免打扰群不应触发提示");
        assert_eq!(events[0].chat, "阿一");
        assert_eq!(events[0].text, "新消息");
        assert_eq!(events[0].delta, 2);
        assert_eq!(new_base["123@chatroom"].1, 9, "免打扰会话仍应更新基线");

        // 基线里不存在的新会话：最近活跃且未读 > 0 才提示
        let new_rows = vec![SessionRow {
            username: "wxid_new".into(),
            unread_count: 2,
            summary: Value::Text("你好".into()),
            last_timestamp: 1_700_000_091,
            last_msg_type: 1,
            ..Default::default()
        }];
        let (_, evs2) = evaluate_sessions(
            &new_rows,
            &new_base,
            &contacts,
            &muted,
            &mut recent,
            false,
            false,
            now + 80.0,
        );
        assert_eq!(evs2.len(), 1);
        assert_eq!(evs2[0].delta, 2);
    }

    #[test]
    fn official_accounts_are_ignored_but_baseline_updates() {
        assert!(is_official_account("gh_5f3a1b2c9d8e"));
        assert!(is_official_account("brandsessionholder"));
        assert!(is_official_account("brandservicesessionholder"));
        assert!(!is_official_account("wxid_friend"));
        assert!(!is_official_account("123@chatroom"));

        let mut contacts = HashMap::new();
        contacts.insert("wxid_friend".into(), "朋友".into());
        let muted = HashSet::new();
        let mut base: HashMap<String, BaseRow> = HashMap::new();
        base.insert(
            "gh_5f3a1b2c9d8e".into(),
            (1_700_000_000, 1, short_hash("旧文章")),
        );
        base.insert(
            "brandsessionholder".into(),
            (1_700_000_000, 0, short_hash("旧订阅号")),
        );
        base.insert(
            "wxid_friend".into(),
            (1_700_000_000, 1, short_hash("旧消息")),
        );
        let rows = vec![
            SessionRow {
                username: "gh_5f3a1b2c9d8e".into(),
                unread_count: 3,
                summary: Value::Text("公众号新文章".into()),
                last_timestamp: 1_700_000_010,
                last_msg_type: 1,
                ..Default::default()
            },
            SessionRow {
                username: "brandsessionholder".into(),
                unread_count: 2,
                summary: Value::Text("订阅号消息".into()),
                last_timestamp: 1_700_000_011,
                last_msg_type: 1,
                ..Default::default()
            },
            SessionRow {
                username: "wxid_friend".into(),
                unread_count: 2,
                summary: Value::Text("在吗".into()),
                last_timestamp: 1_700_000_012,
                last_msg_type: 1,
                ..Default::default()
            },
        ];
        let now = 1_700_000_015.0;
        let mut recent = HashMap::new();
        let (new_base, events) = evaluate_sessions(
            &rows, &base, &contacts, &muted, &mut recent, false, true, now,
        );
        assert_eq!(events.len(), 1, "只应提示普通好友消息");
        assert_eq!(events[0].chat, "朋友");
        assert_eq!(new_base["gh_5f3a1b2c9d8e"].1, 3, "公众号仍应更新基线");
        assert_eq!(new_base["brandsessionholder"].1, 2, "订阅号折叠会话仍应更新基线");
        assert!(!recent.contains_key("gh_5f3a1b2c9d8e"));
        assert!(!recent.contains_key("brandsessionholder"));

        // 只有公众号变化（即使 force 轮询、未读为 0）也绝不提示，也不进入最近变化缓存
        let official_only = vec![SessionRow {
            username: "gh_5f3a1b2c9d8e".into(),
            unread_count: 0,
            summary: Value::Text("刚推送的文章".into()),
            last_timestamp: 1_700_000_020,
            last_msg_type: 1,
            ..Default::default()
        }];
        let (_, evs2) = evaluate_sessions(
            &official_only,
            &new_base,
            &contacts,
            &muted,
            &mut recent,
            false,
            true,
            now + 5.0,
        );
        assert!(evs2.is_empty());
        assert!(recent.is_empty());
    }

    #[test]
    fn force_poll_prompts_open_chat_without_unread_increment() {
        // 微信窗口已打开时，新消息 unread_count 仍为 0；任务栏闪烁触发的 force 轮询必须提示
        let contacts = HashMap::new();
        let muted = HashSet::new();
        let mut base = HashMap::new();
        base.insert(
            "wxid_md2t3anfvlf022".to_string(),
            (1_700_000_000, 0, short_hash("旧消息")),
        );
        let rows = vec![SessionRow {
            username: "wxid_md2t3anfvlf022".into(),
            unread_count: 0,
            summary: Value::Text("嗯。".into()),
            last_timestamp: 1_700_000_010,
            last_msg_type: 1,
            ..Default::default()
        }];
        let now = 1_700_000_015.0;
        let mut recent = HashMap::new();

        // 普通轮询先看到变化：只缓存，不立即提示
        let (new_base, evs) = evaluate_sessions(
            &rows, &base, &contacts, &muted, &mut recent, false, false, now,
        );
        assert!(evs.is_empty());
        assert!(recent.contains_key("wxid_md2t3anfvlf022"));

        // 紧接着任务栏闪烁触发 force：从刚缓存的变化行兜底提示
        let (_, evs2) = evaluate_sessions(
            &rows, &new_base, &contacts, &muted, &mut recent, false, true, now + 0.1,
        );
        assert_eq!(evs2.len(), 1);
        assert_eq!(evs2[0].text, "嗯。");
        assert_eq!(evs2[0].delta, 1);

        // 另一种时序：force 先于普通轮询到达
        let mut recent2 = HashMap::new();
        let (_, evs3) = evaluate_sessions(
            &rows, &base, &contacts, &muted, &mut recent2, false, true, now,
        );
        assert_eq!(evs3.len(), 1);
        assert_eq!(evs3[0].text, "嗯。");

        // 免打扰单聊即使 force 也不提示
        base.insert(
            "wxid_muted".to_string(),
            (1_700_000_000, 0, short_hash("旧")),
        );
        let mut muted2 = HashSet::new();
        muted2.insert("wxid_muted".to_string());
        let muted_rows = vec![SessionRow {
            username: "wxid_muted".into(),
            unread_count: 0,
            summary: Value::Text("免打扰消息".into()),
            last_timestamp: 1_700_000_010,
            last_msg_type: 1,
            ..Default::default()
        }];
        let mut recent3 = HashMap::new();
        let (_, evs4) = evaluate_sessions(
            &muted_rows, &base, &contacts, &muted2, &mut recent3, false, true, now,
        );
        assert!(evs4.is_empty());
    }

    #[test]
    fn image_and_sticker_messages_use_placeholder() {
        let mut contacts = HashMap::new();
        contacts.insert("123@chatroom".to_string(), "阿一".to_string());
        let muted = HashSet::new();
        let mut base = HashMap::new();
        base.insert(
            "123@chatroom".to_string(),
            (1_700_000_000, 0, short_hash("旧表情")),
        );
        let rows = vec![
            SessionRow {
                username: "wxid_img".into(),
                unread_count: 1,
                summary: Value::Text(String::new()),
                last_timestamp: 1_700_000_010,
                last_msg_type: 3,
                ..Default::default()
            },
            SessionRow {
                username: "123@chatroom".into(),
                unread_count: 0,
                summary: Value::Null,
                last_timestamp: 1_700_000_011,
                last_msg_type: 47,
                last_msg_sender: "wxid_sender".into(),
                last_sender_display_name: "阿一".into(),
                ..Default::default()
            },
        ];
        let mut recent = HashMap::new();
        let now = 1_700_000_012.0;
        let (new_base, evs) = evaluate_sessions(
            &rows, &base, &contacts, &muted, &mut recent, false, true, now,
        );
        let img = evs.iter().find(|e| e.chat == "wxid_img").expect("图片消息应提示");
        assert_eq!(img.text, "[图片]");
        let sticker = evs.iter().find(|e| e.chat == "阿一").expect("群表情消息应提示");
        assert_eq!(sticker.text, "[表情]");
        assert_eq!(sticker.sender_name, "阿一");

        // 普通轮询（未读增加）同样应提示图片消息
        let base2 = HashMap::new();
        let rows2 = vec![SessionRow {
            username: "wxid_img".into(),
            unread_count: 2,
            summary: Value::Text(String::new()),
            last_timestamp: 1_700_000_050,
            last_msg_type: 3,
            ..Default::default()
        }];
        let mut recent2 = HashMap::new();
        let (_, evs2) = evaluate_sessions(
            &rows2, &base2, &contacts, &muted, &mut recent2, false, false, 1_700_000_055.0,
        );
        assert_eq!(evs2.len(), 1);
        assert_eq!(evs2[0].text, "[图片]");
        assert_eq!(new_base["wxid_img"].1, 1);
    }

    #[test]
    fn wechat_exe_name_matching() {
        assert!(is_wechat_exe_name("Weixin.exe"));
        assert!(is_wechat_exe_name("wechat.exe"));
        assert!(!is_wechat_exe_name("WeChatAppEx.exe"));
        assert!(!is_wechat_exe_name("QQ.exe"));
    }

    /// 真实桌面验证：微信主窗口收进托盘时，走「新消息点击 → open_wechat_account」链路
    /// 应通过微信自身快捷键恢复，且恢复后窗口不处于卡死状态。
    #[test]
    #[ignore]
    fn real_open_wechat_account_restores_hidden_without_hang() {
        use windows::Win32::UI::WindowsAndMessaging::IsHungAppWindow;
        if find_visible_wechat_window().is_some() || wechat_main_windows().is_empty() {
            println!("skip: 微信已可见或未运行");
            return;
        }
        open_wechat_account("", "微信");
        let deadline = Instant::now() + Duration::from_millis(4000);
        let mut found = None;
        while Instant::now() < deadline {
            if let Some(h) = find_visible_wechat_window() {
                found = Some(h);
                break;
            }
            thread::sleep(Duration::from_millis(40));
        }
        let hwnd = found.expect("微信主窗口应在快捷键恢复后显示");
        thread::sleep(Duration::from_millis(400));
        assert!(
            !unsafe { IsHungAppWindow(hwnd).as_bool() },
            "微信主窗口恢复后不应卡死"
        );
    }

    // ── 双开微信唤起卡死修复的纯逻辑回归测试 ──

    #[test]
    fn root_pids_excludes_child_weixin_processes() {
        // 两个根微信实例（19304 与 40000），各自派生 wxocr / xplayer 等子进程（父进程在集合内）
        let pairs = [
            (19304u32, 25212u32),
            (12740u32, 19304u32),
            (3356u32, 19304u32),
            (40000u32, 25212u32),
            (40120u32, 40000u32),
        ];
        assert_eq!(root_pids_from_pairs(&pairs), vec![19304, 40000]);
        assert_eq!(root_pids_from_pairs(&[]), Vec::<u32>::new());
        assert_eq!(root_pids_from_pairs(&[(100, 999)]), vec![100]);
    }

    #[test]
    fn main_window_candidate_uses_normal_size_and_fixed_main_title() {
        // 最小化主窗口：GetWindowRect 是 160x28，但 normal_size 是 888x644，必须被识别为主窗口
        let minimized_main = main_window_candidate_score(
            "微信",
            "Qt51514QWindowIcon",
            888,
            644,
            true,
            true,
        );
        assert!(minimized_main.is_some(), "最小化主窗口不能被 160x28 尺寸漏掉");

        // 托盘隐藏的 4.x 主窗口标题也是「微信」（不含昵称）
        let hidden_main = main_window_candidate_score(
            "微信",
            "Qt51514QWindowIcon",
            888,
            644,
            false,
            false,
        );
        assert!(hidden_main.is_some(), "托盘隐藏的标题为微信的主窗口必须能被找到");

        // 两个同进程悬浮小窗（实测 170x191 与 246x68）与 IME/托盘辅助窗口不得被当成主窗口
        assert!(main_window_candidate_score("Weixin", "Qt51514QWindowIcon", 170, 191, false, false).is_none());
        assert!(main_window_candidate_score("Weixin", "Qt51514QWindowToolSaveBits", 246, 68, false, false).is_none());
        assert!(main_window_candidate_score("WxTrayIconMessageWindow", "Qt51514WxTrayIconMessageWindowClass", 1440, 765, false, false).is_none());
        assert!(main_window_candidate_score("", "Base_PowerMessageWindow", 0, 0, false, false).is_none());

        // 独立聊天窗口（类名同为 QWindowIcon 但标题是联系人昵称）不能当成主面板
        assert!(main_window_candidate_score("张三", "Qt51514QWindowIcon", 888, 644, false, true).is_none());
    }

    #[test]
    fn unique_title_match_never_picks_same_name_arbitrarily() {
        let titles = vec!["微信".to_string(), "微信".to_string()];
        // 双开标题都叫微信，按昵称/账号匹配不到时返回 None，绝不瞎选其中一个
        assert_eq!(unique_title_match(&titles, "wxid_small", "小号昵称"), None);
        // 若名字恰好就是「微信」导致两个都命中，也不得随便挑第一个
        assert_eq!(unique_title_match(&titles, "", "微信"), None);
        // 只有一个窗口标题确实带唯一标识时才允许按标题定位
        let mixed = vec!["微信".to_string(), "微信(工作号)".to_string()];
        assert_eq!(unique_title_match(&mixed, "wxid_work", "工作"), Some(1));
        assert_eq!(unique_title_match(&mixed, "", ""), None);
    }

    #[test]
    fn restore_plan_never_uses_bare_showwindow_and_never_global_hotkey_in_multi() {
        assert_eq!(plan_restore(false, false, true), RestoreStep::TrayCallbackRestore);
        assert_eq!(plan_restore(false, false, false), RestoreStep::TrayCallbackRestore);
        assert_eq!(plan_restore(true, true, true), RestoreStep::MinimizedRestore);
        assert_eq!(plan_restore(true, false, true), RestoreStep::ActivateOnly);
        // 多开绝不发全局 Ctrl+Alt+W（全局热键只能到达第一个注册实例）
        assert!(!should_send_global_hotkey(true));
        // 单实例才允许回退全局热键
        assert!(should_send_global_hotkey(false));
    }

    #[test]
    fn account_pid_index_lookup_and_prune_are_symmetric() {
        let mut map = AccountPidIndex::default();
        map.by_id.insert("wxid_a".into(), 19304);
        map.by_id.insert("wxid_b".into(), 40000);
        map.by_name.insert("大号".into(), 19304);
        map.by_name.insert("小号".into(), 40000);

        // id 优先于昵称；昵称大小写不敏感
        assert_eq!(lookup_pid_in_index(&map, "wxid_b", "大号"), Some(40000));
        assert_eq!(lookup_pid_in_index(&map, "wxid_missing", "小号"), Some(40000));
        assert_eq!(lookup_pid_in_index(&map, "", " 小号 "), Some(40000));
        assert_eq!(lookup_pid_in_index(&map, "wxid_none", "不存在"), None);

        // 第二个实例退出后：by_id 与 by_name 对称清理，另一个实例不受影响
        let mut live = HashSet::new();
        live.insert(19304u32);
        prune_account_pid_index_map(&mut map, &live);
        assert_eq!(lookup_pid_in_index(&map, "wxid_b", "小号"), None);
        assert_eq!(lookup_pid_in_index(&map, "wxid_a", "大号"), Some(19304));
        // 进程全退后再清理一次应清空
        live.clear();
        prune_account_pid_index_map(&mut map, &live);
        assert!(map.by_id.is_empty() && map.by_name.is_empty());
    }

    /// 桌面集成验证（不触碰真实微信）：自建一个模拟微信 Qt 托盘行为的消息循环窗口。
    /// 只有当它自己的窗口过程收到 `0x8065 + WM_LBUTTONDBLCLK` 时才由它自己在本线程执行恢复并显示；
    /// 若有外部代码直接对它调用 `ShowWindow(SW_SHOW)`，计数器会记录为非自恢复显示。
    #[test]
    #[ignore]
    fn mock_tray_hidden_window_restores_via_own_tray_callback_no_external_showwindow() {
        use std::sync::atomic::{AtomicUsize, Ordering};
        use windows::Win32::Foundation::{HINSTANCE, HWND, LPARAM, LRESULT, WPARAM};
        use windows::Win32::System::LibraryLoader::GetModuleHandleW;
        use windows::Win32::UI::WindowsAndMessaging::{
            CreateWindowExW, DefWindowProcW, DispatchMessageW, GetMessageW, IsHungAppWindow,
            PostMessageW, PostQuitMessage, RegisterClassW, ShowWindow, TranslateMessage, CW_USEDEFAULT,
            MSG, SW_HIDE, SW_SHOW, WNDCLASSW, WM_CLOSE, WM_DESTROY, WM_SHOWWINDOW, WS_OVERLAPPEDWINDOW,
        };
        thread_local! {
            static IN_SELF_TRAY_RESTORE: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
        }
        static TRAY_DC_SEEN: AtomicUsize = AtomicUsize::new(0);
        static EXTERNAL_SHOWWINDOW: AtomicUsize = AtomicUsize::new(0);
        static HWND_CELL: AtomicUsize = AtomicUsize::new(0);

        unsafe extern "system" fn mock_proc(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
            if msg == WX_TRAY_CALLBACK_MSG {
                let code = (lparam.0 as usize) & 0xFFFF;
                if code == WM_LBUTTONDBLCLK_WX {
                    TRAY_DC_SEEN.fetch_add(1, Ordering::SeqCst);
                    IN_SELF_TRAY_RESTORE.with(|c| c.set(true));
                    unsafe {
                        let _ = ShowWindow(hwnd, SW_SHOW);
                    }
                    IN_SELF_TRAY_RESTORE.with(|c| c.set(false));
                    return LRESULT(0);
                }
            }
            if msg == WM_DESTROY {
                unsafe { PostQuitMessage(0) };
                return LRESULT(0);
            }
            if msg == WM_SHOWWINDOW && wparam.0 != 0 {
                IN_SELF_TRAY_RESTORE.with(|inside| {
                    if !inside.get() {
                        EXTERNAL_SHOWWINDOW.fetch_add(1, Ordering::SeqCst);
                    }
                });
            }
            unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
        }

        let (ready_tx, ready_rx) = mpsc::channel::<usize>();
        let th = thread::spawn(move || unsafe {
            let hinst = HINSTANCE(GetModuleHandleW(None).unwrap().0);
            let class_name = windows::core::w!("WislandMockWeChatTrayWindow");
            let wc = WNDCLASSW {
                lpfnWndProc: Some(mock_proc),
                hInstance: hinst,
                lpszClassName: class_name,
                ..Default::default()
            };
            RegisterClassW(&wc);
            let hwnd = CreateWindowExW(
                Default::default(),
                class_name,
                windows::core::w!("微信"),
                WS_OVERLAPPEDWINDOW,
                CW_USEDEFAULT,
                CW_USEDEFAULT,
                888,
                644,
                None,
                None,
                Some(hinst),
                None,
            )
            .expect("create mock main window");
            HWND_CELL.store(hwnd.0 as usize, Ordering::SeqCst);
            // 模拟收进托盘：由窗口自己在本线程隐藏
            let _ = ShowWindow(hwnd, SW_HIDE);
            ready_tx.send(hwnd.0 as usize).unwrap();
            let mut msg = MSG::default();
            while GetMessageW(&mut msg, None, 0, 0).as_bool() {
                let _ = TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
        });

        let raw_hwnd = ready_rx.recv_timeout(Duration::from_secs(5)).expect("mock window ready");
        let hwnd = HWND(raw_hwnd as *mut c_void);
        assert!(!is_window_shown(hwnd), "mock 初始应处于托盘隐藏状态");

        // 多开策略恢复：必须只靠 0x8065 托盘双击让 mock 自己恢复，外部零 ShowWindow
        let raw_join = hwnd.0 as isize;
        let join = thread::spawn(move || {
            restore_window_inner(windows::Win32::Foundation::HWND(raw_join as *mut c_void), true);
        });
        join.join().expect("restore worker join");
        thread::sleep(Duration::from_millis(200));
        assert_eq!(TRAY_DC_SEEN.load(Ordering::SeqCst), 1, "必须收到且只收到一次有效托盘双击（窗口恢复后立即停止重发）");
        assert!(is_window_shown(hwnd), "窗口应由自身托盘处理恢复显示");
        assert_eq!(EXTERNAL_SHOWWINDOW.load(Ordering::SeqCst), 0, "严禁外部对隐藏主窗口调用 ShowWindow");
        assert!(!unsafe { IsHungAppWindow(hwnd).as_bool() }, "恢复后窗口不应卡死");

        // 最小化分支：走 WM_SYSCOMMAND/SC_RESTORE，不触发托盘双击（由 mock 自身消息循环执行 SC_MINIMIZE）
        unsafe {
            use windows::Win32::UI::WindowsAndMessaging::{SC_MINIMIZE, WM_SYSCOMMAND};
            let _ = PostMessageW(Some(hwnd), WM_SYSCOMMAND, WPARAM(SC_MINIMIZE as usize), LPARAM(0));
        }
        let min_deadline = Instant::now() + Duration::from_secs(2);
        while Instant::now() < min_deadline && !is_iconic(hwnd) {
            thread::sleep(Duration::from_millis(30));
        }
        assert!(is_iconic(hwnd), "mock 应已进入最小化状态");
        let dc_before = TRAY_DC_SEEN.load(Ordering::SeqCst);
        let raw_join2 = hwnd.0 as isize;
        let join2 = thread::spawn(move || {
            restore_window_inner(windows::Win32::Foundation::HWND(raw_join2 as *mut c_void), true);
        });
        join2.join().expect("minimize restore join");
        assert!(!is_iconic(hwnd), "最小化窗口应被 SC_RESTORE 恢复");
        assert_eq!(TRAY_DC_SEEN.load(Ordering::SeqCst), dc_before, "最小化恢复不应走托盘隐藏通道");
        assert_eq!(EXTERNAL_SHOWWINDOW.load(Ordering::SeqCst), 0, "最小化恢复也不应外部强 ShowWindow");

        // 关闭 mock 窗口结束消息循环
        unsafe {
            let _ = PostMessageW(Some(hwnd), WM_CLOSE, WPARAM(0), LPARAM(0));
        }
        th.join().expect("mock thread exited cleanly");
        assert_ne!(HWND_CELL.load(Ordering::SeqCst), 0);
    }

    #[test]
    fn real_wechat_store_reads_if_available() {
        if discover_accounts().is_empty() {
            return;
        }
        let t0 = std::time::Instant::now();
        let mut store = WeChatStore::new();
        let evs = store.poll(false);
        let elapsed = t0.elapsed().as_secs_f32();
        assert!(evs.is_empty(), "首次轮询只建基线，不补发历史通知");
        assert!(elapsed < 4.0, "首次密钥扫描过慢: {elapsed:.2}s");
        assert!(store.last_error.is_empty(), "poll error: {}", store.last_error);
        if let Some(dir) = discover_accounts().first() {
            let sdir = dir.to_string_lossy().to_string();
            if store.initialized.contains(&sdir) {
                let contacts = store.contacts.get(&sdir).map(|c| c.len()).unwrap_or(0);
                let _mutes = store.mutes.get(&sdir).map(|c| c.len()).unwrap_or(0);
                let sessions = store.load_sessions(
                    dir,
                    store
                        .keys
                        .get(&sdir)
                        .and_then(|k| k.get("session/session.db"))
                        .map(|s| s.as_str())
                        .unwrap_or(""),
                )
                .map(|r| r.len())
                .unwrap_or(0);
                assert!(contacts > 0, "应能读到联系人");
                assert!(sessions > 0, "应能读到会话");
            }
        }
    }
}