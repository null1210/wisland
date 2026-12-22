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
use std::sync::{mpsc, Arc, Mutex};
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
            self.scan_block.clear();
            self.pid_sig = pids.clone();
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

/// 判断当前是否同时开着多个微信实例。
/// 微信多开时每个账号会有独立的根 `Weixin.exe` 进程（其父进程不是微信进程）。
fn detect_multi_instance() -> bool {
    use windows::Win32::System::Diagnostics::ToolHelp::{
        CreateToolhelp32Snapshot, Process32FirstW, Process32NextW, PROCESSENTRY32W, TH32CS_SNAPPROCESS,
    };
    let mut procs: HashMap<u32, u32> = HashMap::new();
    unsafe {
        let Ok(snap) = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) else {
            return false;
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
                    procs.insert(entry.th32ProcessID, entry.th32ParentProcessID);
                }
                if Process32NextW(snap, &mut entry).is_err() {
                    break;
                }
            }
        }
    }
    if procs.is_empty() {
        return false;
    }
    procs
        .iter()
        .filter(|(_, ppid)| !procs.contains_key(ppid))
        .count()
        >= 2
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

/// 微信 4.x 主窗口被收进托盘时的 Win32 兜底显示（正常优先走微信自己的 Ctrl+Alt+W）。
fn show_hidden_window(hwnd: windows::Win32::Foundation::HWND) -> bool {
    use windows::Win32::Foundation::HWND;
    use windows::Win32::Graphics::Gdi::{
        GetMonitorInfoW, MonitorFromWindow, MONITORINFO, MONITOR_DEFAULTTONEAREST,
    };
    use windows::Win32::UI::WindowsAndMessaging::{SetWindowPos, ShowWindow, SWP_NOACTIVATE, SWP_NOSIZE, SWP_NOZORDER, SW_RESTORE, SW_SHOW};
    unsafe {
        let _ = ShowWindow(hwnd, SW_SHOW);
        if is_iconic(hwnd) {
            let _ = ShowWindow(hwnd, SW_RESTORE);
        }
        let (left, top, w, ht) = window_rect(hwnd);
        if w > 0 && ht > 0 {
            let hm = MonitorFromWindow(hwnd, MONITOR_DEFAULTTONEAREST);
            let mut mi = MONITORINFO {
                cbSize: std::mem::size_of::<MONITORINFO>() as u32,
                ..Default::default()
            };
            if !hm.0.is_null() && GetMonitorInfoW(hm, &mut mi).as_bool() {
                let wk = mi.rcWork;
                let right = left + w;
                let bottom = top + ht;
                let visible = right > wk.left && left < wk.right && bottom > wk.top && top < wk.bottom;
                if !visible {
                    let gap = 32.min(wk.right - wk.left - w).min(wk.bottom - wk.top - ht).max(0);
                    let x = if right <= wk.left {
                        wk.left + gap
                    } else if left >= wk.right {
                        wk.right - w - gap
                    } else {
                        left.min(wk.right - w).max(wk.left)
                    };
                    let y = if bottom <= wk.top {
                        wk.top + gap
                    } else if top >= wk.bottom {
                        wk.bottom - ht - gap
                    } else {
                        top.min(wk.bottom - ht).max(wk.top)
                    };
                    let _ = SetWindowPos(
                        hwnd,
                        Some(HWND(std::ptr::null_mut())),
                        x,
                        y,
                        0,
                        0,
                        SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE,
                    );
                }
            }
        }
        activate_window(hwnd)
    }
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

/// 恢复被收进托盘的微信主窗口：必须先让微信自己通过全局快捷键 Ctrl+Alt+W 恢复。
/// 直接对微信 4.x 的 Qt 主窗口调用 ShowWindow 会绕过它自己的托盘恢复逻辑，概率把主界面卡死；
/// 所以这里改为发送快捷键后轮询目标窗口是否真正显示，超时才走旧的 Win32 兜底。
fn restore_hidden_wechat(hwnd: windows::Win32::Foundation::HWND) {
    if !send_wechat_restore_hotkey() {
        let _ = show_hidden_window(hwnd);
        return;
    }
    let raw = hwnd.0 as isize;
    thread::spawn(move || {
        use windows::Win32::UI::WindowsAndMessaging::GetForegroundWindow;
        let h = windows::Win32::Foundation::HWND(raw as *mut c_void);
        let deadline = Instant::now() + Duration::from_millis(1800);
        loop {
            if !is_window(h) {
                return;
            }
            if is_window_shown(h) {
                // 微信自己恢复后通常已经置前；只有没拿到前台时才补充激活。
                if unsafe { GetForegroundWindow() } != h {
                    let _ = activate_window(h);
                }
                return;
            }
            if Instant::now() >= deadline {
                break;
            }
            thread::sleep(Duration::from_millis(40));
        }
        if is_window(h) && !is_window_shown(h) {
            let _ = show_hidden_window(h);
        }
    });
}

/// 打开 / 唤起已运行的微信主面板（对齐旧版 `WindowService.open_or_focus`）：
/// 1. 已有可见窗口 → 激活；
/// 2. 主窗口收在托盘里 → 走微信自带全局快捷键 Ctrl+Alt+W 自己恢复，轮询到真正显示后再置前；
/// 3. 进程在但窗口没找到 → 仍只发快捷键，不重复启动新微信；
/// 4. 完全没运行 → 才启动 Weixin.exe。
pub fn open_wechat() {
    if let Some(hwnd) = find_visible_wechat_window() {
        let _ = activate_window(hwnd);
        return;
    }
    if let Some(hidden) = find_hidden_wechat_window() {
        restore_hidden_wechat(hidden);
        return;
    }
    if wechat_process_running() {
        if send_wechat_restore_hotkey() {
            thread::spawn(|| {
                let deadline = Instant::now() + Duration::from_millis(1800);
                loop {
                    if let Some(hwnd) = find_visible_wechat_window() {
                        let _ = activate_window(hwnd);
                        return;
                    }
                    if Instant::now() >= deadline {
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
            let (_, _, w, ht) = window_rect(h);
            if w < 200 || ht < 200 {
                continue;
            }
            let visible = IsWindowVisible(h).as_bool();
            out.push((h, t.to_string(), visible));
        }
    }
    out
}

/// 点击多账号消息时，优先按窗口标题里的账号昵称找回对应主面板；
/// 找不到标题匹配时再退回普通唤起逻辑（仍不会启动重复的微信实例）。
pub fn open_wechat_account(account_id: &str, account_name: &str) {
    let name = account_name.trim();
    let id = account_id.trim();
    if name.is_empty() && id.is_empty() {
        open_wechat();
        return;
    }
    let windows = wechat_main_windows();
    let mut targets: Vec<String> = Vec::new();
    if !name.is_empty() {
        targets.push(name.to_lowercase());
    }
    if !id.is_empty() && id != name {
        targets.push(id.to_lowercase());
    }
    for t in &targets {
        if let Some((h, _, visible)) = windows
            .iter()
            .find(|(_, title, _)| title.to_lowercase().contains(t))
        {
            if *visible {
                let _ = activate_window(*h);
            } else {
                restore_hidden_wechat(*h);
            }
            return;
        }
    }
    // 只有一个主窗口时直接唤起它，避免全局快捷键把别的实例顶到前面
    if windows.len() == 1 {
        let (h, _, visible) = windows[0];
        if visible {
            let _ = activate_window(h);
        } else {
            restore_hidden_wechat(h);
        }
        return;
    }
    open_wechat();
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