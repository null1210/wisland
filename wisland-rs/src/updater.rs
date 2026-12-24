//! 设置页「检查更新并获取」：
//! 1. 访问 GitHub 仓库最新 Release；如果没有 Release，则读取 main 分支最新提交。
//! 2. 有可执行文件附件时直接下载；否则下载源码 zip，用本机 Cargo 编译 Release。
//! 3. 把当前正在运行的 exe 改名备份，把新 exe 放到原位置，延迟重启并清理旧文件。
//!
//! 这样无论最初是 git clone 还是直接丢 GitHub 链接让 AI 部署（没有 .git、没有 Release），
//! 只要本机有可用的 Cargo 工具链就能完成自动更新。

use crate::model::now_unix;
use std::ffi::OsString;
use std::fs;
use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::Sender;
use std::thread;
use std::time::Duration;

const REPO: &str = "null1210/wisland";
const BRANCH: &str = "main";
const CREATE_NO_WINDOW: u32 = 0x0800_0000;

#[derive(Clone, Debug)]
pub enum UpdateEvent {
    /// 进度文案，同时保持按钮忙碌状态
    Status(String),
    /// 当前已经是最新版本
    UpToDate(String),
    /// 出错，恢复按钮
    Failed(String),
    /// 新 exe 已就位，主进程可以退出让新版本接管
    Restarting,
}

#[derive(Clone, Debug, PartialEq)]
pub enum RemoteInfo {
    Release {
        tag: String,
        asset_url: Option<String>,
    },
    Commit {
        sha: String,
        short: String,
        date: String,
    },
}

impl RemoteInfo {
    fn display_version(&self) -> String {
        match self {
            RemoteInfo::Release { tag, .. } => tag.clone(),
            RemoteInfo::Commit { short, date, .. } => {
                let day = date.get(..10).unwrap_or(date);
                if day.is_empty() {
                    short.clone()
                } else {
                    format!("{} · {}", short, day)
                }
            }
        }
    }
}

fn build_sha() -> &'static str {
    option_env!("WISLAND_BUILD_SHA").unwrap_or("unknown")
}

fn package_version() -> &'static str {
    env!("CARGO_PKG_VERSION")
}

fn normalize_tag(tag: &str) -> String {
    tag.trim().trim_start_matches(['v', 'V']).to_string()
}

enum HttpError {
    NotFound,
    Other(String),
}

struct HttpResp {
    bytes: Vec<u8>,
    final_url: String,
}

fn curl_bin() -> PathBuf {
    if let Ok(root) = std::env::var("SystemRoot") {
        let p = PathBuf::from(root).join("System32").join("curl.exe");
        if p.is_file() {
            return p;
        }
    }
    PathBuf::from("curl.exe")
}

/// 把 Windows Internet Settings 的 ProxyServer 字符串规范成 curl 可用的代理 URL。
/// 兼容 "127.0.0.1:7897"、"http://127.0.0.1:7897"、"http=127.0.0.1:7890;https=127.0.0.1:7891"。
fn parse_proxy_server_value(raw: &str) -> Option<String> {
    let s = raw.trim();
    if s.is_empty() {
        return None;
    }
    let chosen = if s.contains('=') {
        let mut http_v = None;
        let mut https_v = None;
        for part in s.split(';') {
            if let Some((k, v)) = part.trim().split_once('=') {
                let k = k.trim().to_ascii_lowercase();
                let v = v.trim();
                if !v.is_empty() {
                    if k == "https" {
                        https_v = Some(v);
                    } else if k == "http" {
                        http_v = Some(v);
                    }
                }
            }
        }
        https_v.or(http_v)
    } else {
        Some(s)
    }?;
    if chosen.contains("://") {
        Some(chosen.to_string())
    } else {
        Some(format!("http://{chosen}"))
    }
}

/// 从 PAC 脚本里提取 "PROXY 127.0.0.1:xxxx"（Watt Toolkit PAC 模式也会起本地反代端口）。
fn extract_pac_proxies(script: &str) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    let bytes = script.as_bytes();
    let mut i = 0;
    while i + 6 <= bytes.len() {
        if script[i..].starts_with("PROXY ") || script[i..].starts_with("PROXY\t") {
            let start = i + 6;
            let mut end = start;
            while end < bytes.len() {
                let c = script[end..].chars().next().unwrap_or(' ');
                if c.is_ascii_alphanumeric() || c == '.' || c == ':' || c == '-' || c == '_' || c == '%' {
                    end += c.len_utf8();
                } else {
                    break;
                }
            }
            if end > start {
                let hostport = &script[start..end];
                if hostport.contains(':') {
                    if let Some(u) = parse_proxy_server_value(hostport) {
                        if !out.contains(&u) {
                            out.push(u);
                        }
                    }
                }
            }
            i = end.max(start + 1);
            continue;
        }
        i += 1;
    }
    out
}

fn read_reg_dword(name: &str) -> Option<u32> {
    use windows::core::PCWSTR;
    use windows::Win32::System::Registry::{
        HKEY, HKEY_CURRENT_USER, KEY_READ, REG_DWORD, RegCloseKey, RegOpenKeyExW, RegQueryValueExW,
    };
    unsafe {
        let mut hkey = HKEY::default();
        let key: Vec<u16> = r"Software\Microsoft\Windows\CurrentVersion\Internet Settings"
            .encode_utf16()
            .chain(std::iter::once(0))
            .collect();
        if RegOpenKeyExW(HKEY_CURRENT_USER, PCWSTR(key.as_ptr()), None, KEY_READ, &mut hkey).is_err() {
            return None;
        }
        let n: Vec<u16> = name.encode_utf16().chain(std::iter::once(0)).collect();
        let mut val: u32 = 0;
        let mut size = std::mem::size_of::<u32>() as u32;
        let ok = RegQueryValueExW(
            hkey,
            PCWSTR(n.as_ptr()),
            None,
            None,
            Some(&mut val as *mut u32 as *mut u8),
            Some(&mut size),
        )
        .is_ok();
        let _ = RegCloseKey(hkey);
        if ok {
            let _ = REG_DWORD;
            Some(val)
        } else {
            None
        }
    }
}

fn read_reg_sz(name: &str) -> Option<String> {
    use windows::core::PCWSTR;
    use windows::Win32::System::Registry::{
        HKEY, HKEY_CURRENT_USER, KEY_READ, RegCloseKey, RegOpenKeyExW, RegQueryValueExW,
    };
    unsafe {
        let mut hkey = HKEY::default();
        let key: Vec<u16> = r"Software\Microsoft\Windows\CurrentVersion\Internet Settings"
            .encode_utf16()
            .chain(std::iter::once(0))
            .collect();
        if RegOpenKeyExW(HKEY_CURRENT_USER, PCWSTR(key.as_ptr()), None, KEY_READ, &mut hkey).is_err() {
            return None;
        }
        let n: Vec<u16> = name.encode_utf16().chain(std::iter::once(0)).collect();
        let mut size: u32 = 0;
        if RegQueryValueExW(hkey, PCWSTR(n.as_ptr()), None, None, None, Some(&mut size)).is_err()
            || size < 2
        {
            let _ = RegCloseKey(hkey);
            return None;
        }
        let mut buf = vec![0u16; (size as usize) / 2 + 2];
        let ok = RegQueryValueExW(
            hkey,
            PCWSTR(n.as_ptr()),
            None,
            None,
            Some(buf.as_mut_ptr() as *mut u8),
            Some(&mut size),
        )
        .is_ok();
        let _ = RegCloseKey(hkey);
        if !ok {
            return None;
        }
        let len = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
        let s = String::from_utf16_lossy(&buf[..len]).trim().to_string();
        if s.is_empty() { None } else { Some(s) }
    }
}

fn local_proxy_port_open(proxy_url: &str) -> bool {
    let rest = proxy_url
        .split_once("://")
        .map(|(_, r)| r)
        .unwrap_or(proxy_url);
    let authority = rest.split('/').next().unwrap_or(rest);
    let Some((host, port_str)) = authority.rsplit_once(':') else {
        return true;
    };
    let Ok(port) = port_str.parse::<u16>() else {
        return true;
    };
    let is_local = host == "127.0.0.1" || host.eq_ignore_ascii_case("localhost");
    if !is_local {
        return true;
    }
    let addr = std::net::SocketAddr::from(([127, 0, 0, 1], port));
    std::net::TcpStream::connect_timeout(&addr, Duration::from_millis(350)).is_ok()
}

/// 代理候选顺序：直连（Watt Toolkit hosts 加速走这里）→ Windows 系统代理 → PAC 本地端口 → 环境变量代理 → 常见 Clash 端口。
/// 本机代理若端口未监听会在 350ms 内跳过，不再傻等超时。
fn proxy_candidates(max_proxies: usize) -> Vec<Option<String>> {
    let mut proxies: Vec<String> = Vec::new();
    let push = |p: String, proxies: &mut Vec<String>| {
        if !proxies.contains(&p) {
            proxies.push(p);
        }
    };
    let enabled = read_reg_dword("ProxyEnable").unwrap_or(0) != 0;
    if enabled {
        if let Some(raw) = read_reg_sz("ProxyServer") {
            if let Some(p) = parse_proxy_server_value(&raw) {
                push(p, &mut proxies);
            }
        }
    }
    // PAC 模式（部分 Watt Toolkit 配置）：抓本地 PAC 脚本里的 PROXY 地址
    if let Some(pac) = read_reg_sz("AutoConfigURL") {
        if pac.starts_with("http://127.0.0.1") || pac.starts_with("http://localhost") {
            if let Ok(resp) = curl_once(&pac, None, 1024 * 1024, Duration::from_secs(4)) {
                if let Ok(text) = std::str::from_utf8(&resp.bytes) {
                    for p in extract_pac_proxies(text).into_iter().take(2) {
                        push(p, &mut proxies);
                    }
                }
            }
        }
    }
    for key in [
        "HTTPS_PROXY", "https_proxy", "HTTP_PROXY", "http_proxy", "ALL_PROXY", "all_proxy",
    ] {
        if let Ok(v) = std::env::var(key) {
            if let Some(p) = parse_proxy_server_value(&v) {
                push(p, &mut proxies);
            }
        }
    }
    for p in [
        "http://127.0.0.1:7897",
        "http://127.0.0.1:7890",
        "http://127.0.0.1:10809",
    ] {
        push(p.to_string(), &mut proxies);
    }

    let alive: Vec<String> = proxies
        .into_iter()
        .filter(|p| local_proxy_port_open(p))
        .take(max_proxies)
        .collect();
    let mut out = Vec::with_capacity(alive.len() + 1);
    out.push(None);
    out.extend(alive.into_iter().map(Some));
    out
}

fn describe_curl_failure(code: Option<i32>, stderr: &[u8]) -> String {
    let msg = String::from_utf8_lossy(stderr).to_lowercase();
    match code {
        Some(6) => "DNS 解析 GitHub 失败".to_string(),
        Some(7) => "无法连接 GitHub（连接被拒）".to_string(),
        Some(28) => "连接 GitHub 超时".to_string(),
        Some(35) | Some(60) => "HTTPS 证书校验失败（Watt Toolkit 证书未装入系统信任库？）".to_string(),
        Some(47) => "GitHub 重定向次数过多".to_string(),
        _ => {
            let line = msg.lines().next().unwrap_or("").trim();
            if line.is_empty() {
                format!("curl 退出码 {}", code.unwrap_or(-1))
            } else {
                line.chars().take(60).collect()
            }
        }
    }
}

/// 单次 curl 请求：使用 Windows 自带 curl.exe（Schannel 证书库，自动信任 Watt Toolkit 本地根证书，
/// 同时支持系统 hosts 重定向到 127.0.0.1 的反代），--ssl-no-revoke 避免本地 CA 无吊销列表报错。
fn curl_once(
    url: &str,
    proxy: Option<&str>,
    max_bytes: u64,
    timeout: Duration,
) -> Result<HttpResp, HttpError> {
    static SEQ: AtomicU64 = AtomicU64::new(1);
    let seq = SEQ.fetch_add(1, Ordering::Relaxed);
    let dir = std::env::temp_dir().join("wisland-update-http");
    let _ = fs::create_dir_all(&dir);
    let body_path = dir.join(format!("body-{}-{seq}.bin", std::process::id()));

    let max_s = timeout.as_secs().max(3).to_string();
    let conn_s = timeout.as_secs().min(5).max(2).to_string();
    let ua = format!("Wisland-Updater/{}", package_version());

    let mut cmd = Command::new(curl_bin());
    cmd.arg("-sS")
        .arg("-L")
        .arg("--ssl-no-revoke")
        .arg("--connect-timeout")
        .arg(&conn_s)
        .arg("--max-time")
        .arg(&max_s)
        .arg("-A")
        .arg(&ua)
        .arg("-H")
        .arg("Accept: application/vnd.github+json")
        .arg("-o")
        .arg(&body_path)
        .arg("-w")
        .arg("%{http_code}\n%{url_effective}");
    match proxy {
        Some(p) => {
            cmd.arg("--proxy").arg(p);
        }
        None => {
            // 强制直连：走系统 hosts（Watt Toolkit hosts 加速依赖它），不被残留的 HTTP_PROXY 环境变量干扰
            cmd.arg("--noproxy").arg("*");
        }
    }
    cmd.arg(url);
    cmd.creation_flags(CREATE_NO_WINDOW)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    let out = cmd.output();
    let out = match out {
        Ok(o) => o,
        Err(e) => {
            let _ = fs::remove_file(&body_path);
            return Err(HttpError::Other(format!("无法启动系统下载组件 curl: {e}")));
        }
    };

    let stdout = String::from_utf8_lossy(&out.stdout).into_owned();
    let mut lines = stdout.lines();
    let code_str = lines.next().unwrap_or("000").trim();
    let http_code: u32 = code_str.parse().unwrap_or(0);
    let final_url = lines.collect::<Vec<_>>().join("\n").trim().to_string();

    if !out.status.success() {
        let _ = fs::remove_file(&body_path);
        return Err(HttpError::Other(describe_curl_failure(
            out.status.code(),
            &out.stderr,
        )));
    }
    if http_code == 404 {
        let _ = fs::remove_file(&body_path);
        return Err(HttpError::NotFound);
    }
    if !(200..300).contains(&http_code) {
        let _ = fs::remove_file(&body_path);
        return Err(HttpError::Other(if http_code == 403 || http_code == 429 {
            format!("GitHub HTTP {http_code}（API 限流或加速节点拦截）")
        } else {
            format!("GitHub HTTP {http_code}")
        }));
    }

    let bytes = match fs::read(&body_path) {
        Ok(b) => b,
        Err(e) => {
            let _ = fs::remove_file(&body_path);
            return Err(HttpError::Other(format!("读取下载文件失败: {e}")));
        }
    };
    let _ = fs::remove_file(&body_path);
    if bytes.len() as u64 > max_bytes {
        return Err(HttpError::Other("下载内容超过大小限制".into()));
    }
    Ok(HttpResp { bytes, final_url })
}

fn http_get_resp(
    url: &str,
    max_bytes: u64,
    timeout: Duration,
    max_proxies: usize,
) -> Result<HttpResp, HttpError> {
    let options = proxy_candidates(max_proxies);
    let mut last_err = String::new();
    for opt in options {
        match curl_once(url, opt.as_deref(), max_bytes, timeout) {
            Ok(resp) => return Ok(resp),
            Err(HttpError::NotFound) => {
                return Err(HttpError::NotFound);
            }
            Err(HttpError::Other(e)) => {
                let tag = opt.as_deref().unwrap_or("直连");
                #[cfg(test)]
                eprintln!("[updater] {url} via {tag} -> {e}");
                crate::wisland_log(&format!("更新网络尝试失败 proxy={tag}: {e}"));
                last_err = e;
            }
        }
    }
    Err(HttpError::Other(if last_err.is_empty() {
        "无法连接 GitHub".into()
    } else {
        last_err
    }))
}

/// 严格校验 Windows PE 可执行文件（MZ + e_lfanew + PE\0\0），防止镜像/拦截页返回 HTML 被当成 exe 安装。
fn is_valid_pe(b: &[u8]) -> bool {
    if b.len() < 1024 * 1024 || !b.starts_with(b"MZ") || b.len() < 0x40 {
        return false;
    }
    let e_lfanew = u32::from_le_bytes([b[0x3C], b[0x3D], b[0x3E], b[0x3F]]) as usize;
    if e_lfanew < 0x40 || e_lfanew + 4 > b.len() {
        return false;
    }
    &b[e_lfanew..e_lfanew + 4] == b"PE\0\0"
}

/// 下载预编译 exe：先官方 GitHub（直连含 Watt Toolkit hosts 加速 → 系统代理/本机代理），
/// 官方附件 CDN（release-assets）被重置且本机无代理时，最后兜底两个国内镜像，并做 PE 头校验。
fn download_release_exe(url: &str) -> Result<Vec<u8>, HttpError> {
    let mut last_err = String::new();
    match http_get(url, 200 * 1024 * 1024, Duration::from_secs(180)) {
        Ok(b) if is_valid_pe(&b) => return Ok(b),
        Ok(_) => last_err = "官方附件返回的内容不是有效 exe".to_string(),
        Err(HttpError::NotFound) => return Err(HttpError::NotFound),
        Err(HttpError::Other(e)) => last_err = e,
    }
    for mirror in [
        format!("https://ghproxy.net/{url}"),
        format!("https://gh-proxy.com/{url}"),
    ] {
        crate::wisland_log(&format!("官方附件下载失败({last_err})，尝试镜像 {mirror}"));
        match http_get(&mirror, 200 * 1024 * 1024, Duration::from_secs(180)) {
            Ok(b) if is_valid_pe(&b) => return Ok(b),
            Ok(_) => last_err = "镜像返回的内容不是有效 exe".to_string(),
            Err(HttpError::NotFound) => last_err = "镜像未收录该附件".to_string(),
            Err(HttpError::Other(e)) => last_err = e,
        }
    }
    Err(HttpError::Other(last_err))
}

fn http_get(url: &str, max_bytes: u64, timeout: Duration) -> Result<Vec<u8>, HttpError> {
    http_get_resp(url, max_bytes, timeout, 4).map(|r| r.bytes)
}

fn parse_release(json: &serde_json::Value) -> Option<RemoteInfo> {
    let tag = json.get("tag_name")?.as_str()?.trim().to_string();
    if tag.is_empty() {
        return None;
    }
    let mut asset_url: Option<String> = None;
    if let Some(assets) = json.get("assets").and_then(|v| v.as_array()) {
        // 优先精确匹配 wisland-rs.exe，其次任意以 .exe 结尾的 Windows 附件
        for want in ["wisland-rs.exe", "wisland.exe"] {
            if let Some(a) = assets.iter().find(|a| {
                a.get("name")
                    .and_then(|n| n.as_str())
                    .map(|n| n.eq_ignore_ascii_case(want))
                    == Some(true)
            }) {
                if let Some(u) = a.get("browser_download_url").and_then(|u| u.as_str()) {
                    asset_url = Some(u.to_string());
                    break;
                }
            }
        }
        if asset_url.is_none() {
            if let Some(a) = assets.iter().find(|a| {
                a.get("name")
                    .and_then(|n| n.as_str())
                    .map(|n| n.to_ascii_lowercase().ends_with(".exe"))
                    == Some(true)
            }) {
                asset_url = a
                    .get("browser_download_url")
                    .and_then(|u| u.as_str())
                    .map(|u| u.to_string());
            }
        }
    }
    Some(RemoteInfo::Release { tag, asset_url })
}

fn parse_commit(json: &serde_json::Value) -> Option<RemoteInfo> {
    let sha = json.get("sha")?.as_str()?.trim().to_string();
    if sha.len() < 7 {
        return None;
    }
    let short = sha[..7].to_ascii_lowercase();
    let commit = json.get("commit")?;
    let date = commit
        .get("committer")
        .and_then(|c| c.get("date"))
        .and_then(|d| d.as_str())
        .or_else(|| {
            commit
                .get("author")
                .and_then(|c| c.get("date"))
                .and_then(|d| d.as_str())
        })
        .unwrap_or("")
        .to_string();
    Some(RemoteInfo::Commit { sha, short, date })
}

fn tag_from_release_url(final_url: &str) -> Option<String> {
    let marker = "/releases/tag/";
    let idx = final_url.find(marker)?;
    let rest = &final_url[idx + marker.len()..];
    let end = rest
        .find(['?', '#', '/'])
        .unwrap_or(rest.len());
    let tag = rest[..end].trim();
    if tag.is_empty() {
        None
    } else {
        Some(tag.to_string())
    }
}

fn fetch_release_web() -> Result<RemoteInfo, String> {
    // github.com 的 /releases/latest 302 跳转到 /releases/tag/vX.Y.Z：不消耗 API 配额，
    // 且域名 github.com 一定在 Watt Toolkit 的 GitHub 加速规则里（api.github.com 常常不在）。
    let url = format!("https://github.com/{REPO}/releases/latest");
    let resp = http_get_resp(&url, 512 * 1024, Duration::from_secs(10), 4)
        .map_err(|_| "网页查询最新 Release 失败".to_string())?;
    let tag = tag_from_release_url(&resp.final_url)
        .ok_or_else(|| "未能从 GitHub 跳转地址解析版本号".to_string())?;
    let asset_url = format!("https://github.com/{REPO}/releases/download/{tag}/wisland-rs.exe");
    Ok(RemoteInfo::Release {
        tag,
        asset_url: Some(asset_url),
    })
}

fn parse_atom_commit(xml: &str) -> Option<(String, String)> {
    let mut sha: Option<String> = None;
    for marker in ["Grit::Commit/", "/commit/"] {
        if let Some(pos) = xml.find(marker) {
            let rest = &xml[pos + marker.len()..];
            let hex: String = rest
                .chars()
                .take(40)
                .take_while(|c| c.is_ascii_hexdigit())
                .collect();
            if hex.len() == 40 {
                sha = Some(hex.to_ascii_lowercase());
                break;
            }
        }
    }
    let sha = sha?;
    let date = xml
        .find("<updated>")
        .and_then(|s| {
            let rest = &xml[s + "<updated>".len()..];
            rest.find("</updated>").map(|e| rest[..e].trim().to_string())
        })
        .unwrap_or_default();
    Some((sha, date))
}

fn fetch_commit_web() -> Result<RemoteInfo, String> {
    let url = format!("https://github.com/{REPO}/commits/{BRANCH}.atom");
    let bytes = http_get(&url, 1024 * 1024, Duration::from_secs(10))
        .map_err(|_| "网页查询最新提交失败".to_string())?;
    let xml = String::from_utf8_lossy(&bytes);
    let (sha, date) = parse_atom_commit(&xml).ok_or_else(|| "解析提交订阅信息失败".to_string())?;
    let short = sha[..7].to_ascii_lowercase();
    Ok(RemoteInfo::Commit { sha, short, date })
}

fn fetch_remote() -> Result<RemoteInfo, String> {
    // 1) API 最新 Release（有 Windows exe 附件时直接下载免编译）
    let release_url = format!("https://api.github.com/repos/{REPO}/releases/latest");
    if let Ok(bytes) = http_get(&release_url, 512 * 1024, Duration::from_secs(9)) {
        if let Ok(json) = serde_json::from_slice::<serde_json::Value>(&bytes) {
            if let Some(info) = parse_release(&json) {
                if matches!(&info, RemoteInfo::Release { asset_url: Some(_), .. }) {
                    return Ok(info);
                }
            }
        }
    }

    // 2) github.com 网页跳转兜底（规避 api.github.com 未加速 / API 403 限流）
    if let Ok(info) = fetch_release_web() {
        return Ok(info);
    }

    // 3) API main 最新提交
    let commit_url = format!("https://api.github.com/repos/{REPO}/commits/{BRANCH}");
    if let Ok(bytes) = http_get(&commit_url, 512 * 1024, Duration::from_secs(9)) {
        if let Ok(json) = serde_json::from_slice::<serde_json::Value>(&bytes) {
            if let Some(info) = parse_commit(&json) {
                return Ok(info);
            }
        }
    }

    // 4) github.com 提交 Atom 订阅兜底（同样不走 API、不受限流影响）
    if let Ok(info) = fetch_commit_web() {
        return Ok(info);
    }

    crate::wisland_log("更新检查：GitHub API 与网页兜底全部失败（网络/加速/证书或限流）");
    Err("连不上 GitHub：请确认 Watt Toolkit 已勾选 GitHub 加速并安装证书".to_string())
}

fn is_up_to_date(remote: &RemoteInfo) -> Option<String> {
    match remote {
        RemoteInfo::Release { tag, asset_url: Some(_) } => {
            if normalize_tag(tag) == package_version() {
                Some(tag.clone())
            } else {
                None
            }
        }
        RemoteInfo::Release { .. } => None,
        RemoteInfo::Commit { short, .. } => {
            let cur = build_sha().trim().to_ascii_lowercase();
            if cur != "unknown" && !cur.is_empty() && !short.is_empty() && cur.starts_with(short) {
                Some(format!("v{} · {}", package_version(), short))
            } else {
                None
            }
        }
    }
}

fn find_tool(name: &str) -> Option<OsString> {
    if let Ok(p) = which(name) {
        return Some(p.into());
    }
    if name.eq_ignore_ascii_case("cargo") {
        if let Ok(home) = std::env::var("USERPROFILE") {
            let p = PathBuf::from(home).join(".cargo").join("bin").join("cargo.exe");
            if p.is_file() {
                return Some(p.into_os_string());
            }
        }
    }
    None
}

fn which(name: &str) -> Result<PathBuf, ()> {
    let Ok(paths) = std::env::var("PATH") else { return Err(()) };
    let exts = ["exe", "cmd", "bat", ""];
    for dir in std::env::split_paths(&paths) {
        for ext in exts {
            let cand = if ext.is_empty() {
                dir.join(name)
            } else {
                dir.join(format!("{name}.{ext}"))
            };
            if cand.is_file() {
                return Ok(cand);
            }
        }
    }
    Err(())
}

fn run_hidden(cmd: &mut Command) -> std::io::Result<Output> {
    cmd.creation_flags(CREATE_NO_WINDOW)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .output()
}

fn cargo_env(cmd: &mut Command, proxy: Option<&str>) {
    cmd.env("CARGO_TERM_COLOR", "never");
    if let Some(p) = proxy {
        cmd.env("HTTPS_PROXY", p);
        cmd.env("HTTP_PROXY", p);
        cmd.env("https_proxy", p);
        cmd.env("http_proxy", p);
    }
    // 保证 rustup shim 所在目录也在 PATH 里
    if let Ok(home) = std::env::var("USERPROFILE") {
        let bin = PathBuf::from(&home).join(".cargo").join("bin");
        if bin.is_dir() {
            let old = std::env::var_os("PATH").unwrap_or_default();
            let mut paths = vec![bin];
            paths.extend(std::env::split_paths(&old));
            if let Ok(joined) = std::env::join_paths(paths) {
                cmd.env("PATH", joined);
            }
        }
    }
}

fn tail_text(bytes: &[u8], max_chars: usize) -> String {
    let s = String::from_utf8_lossy(bytes);
    let chars: Vec<char> = s.chars().collect();
    if chars.len() <= max_chars {
        return s.trim().to_string();
    }
    chars[chars.len() - max_chars..].iter().collect::<String>().trim().to_string()
}

fn run_cargo_build(
    cargo: &OsString,
    manifest: &Path,
    target_dir: &Path,
    offline: bool,
    proxy: Option<&str>,
    build_sha: Option<&str>,
) -> Result<Output, String> {
    let mut cmd = Command::new(cargo);
    cmd.arg("build")
        .arg("--release")
        .arg("--manifest-path")
        .arg(manifest)
        .arg("--target-dir")
        .arg(target_dir);
    if offline {
        cmd.arg("--offline");
    }
    // 源码 zip 里没有 .git，显式把远端提交号传给 build.rs 嵌入新二进制，
    // 否则更新完的新版会一直带着 unknown 重复提示更新。
    if let Some(sha) = build_sha.filter(|s| !s.trim().is_empty()) {
        cmd.env("WISLAND_BUILD_SHA", sha.trim());
    }
    cargo_env(&mut cmd, proxy);
    if let Some(parent) = manifest.parent() {
        cmd.current_dir(parent);
    }
    run_hidden(&mut cmd).map_err(|e| format!("无法启动 Cargo: {e}"))
}

fn find_extracted_root(src_dir: &Path) -> Option<PathBuf> {
    let rd = fs::read_dir(src_dir).ok()?;
    for ent in rd.flatten() {
        let p = ent.path();
        if p.is_dir() && p.join("wisland-rs").join("Cargo.toml").is_file() {
            return Some(p);
        }
    }
    if src_dir.join("wisland-rs").join("Cargo.toml").is_file() {
        return Some(src_dir.to_path_buf());
    }
    None
}

fn extract_zip(zip: &Path, dest: &Path) -> Result<(), String> {
    fs::create_dir_all(dest).map_err(|e| format!("创建解压目录失败: {e}"))?;
    // Windows 10/11 自带 bsdtar，可直接解压 zip 且不会弹出终端窗口
    let mut tar_cmd = Command::new("tar");
    tar_cmd.arg("-xf").arg(zip).arg("-C").arg(dest);
    if let Ok(out) = run_hidden(&mut tar_cmd) {
        if out.status.success() && find_extracted_root(dest).is_some() {
            return Ok(());
        }
    }
    let ps = format!(
        "Expand-Archive -LiteralPath '{}' -DestinationPath '{}' -Force",
        zip.to_string_lossy().replace('\'', "''"),
        dest.to_string_lossy().replace('\'', "''"),
    );
    let mut cmd = Command::new("powershell");
    cmd.args(["-NoProfile", "-NonInteractive", "-WindowStyle", "Hidden", "-Command", &ps]);
    let out = run_hidden(&mut cmd).map_err(|e| format!("解压源码失败: {e}"))?;
    if !out.status.success() || find_extracted_root(dest).is_none() {
        return Err(format!("解压源码失败：{}", tail_text(&out.stderr, 160)));
    }
    Ok(())
}

fn build_from_source(
    tx: &Sender<UpdateEvent>,
    work: &Path,
    remote: &RemoteInfo,
) -> Result<PathBuf, String> {
    let sha = match remote {
        RemoteInfo::Commit { sha, .. } => sha.clone(),
        RemoteInfo::Release { tag, .. } => tag.clone(),
    };
    let env_sha: Option<String> = match remote {
        RemoteInfo::Commit { short, .. } => Some(short.clone()),
        RemoteInfo::Release { .. } => None,
    };
    let zip_url = format!("https://codeload.github.com/{REPO}/zip/{sha}");
    let _ = tx.send(UpdateEvent::Status("正在下载最新版本…".into()));
    let mut zip_bytes = http_get(&zip_url, 120 * 1024 * 1024, Duration::from_secs(120));
    if matches!(zip_bytes, Err(HttpError::NotFound)) && !matches!(remote, RemoteInfo::Commit { .. }) {
        // tag zip 不可用时回退 main 分支 zip
        zip_bytes = http_get(
            &format!("https://codeload.github.com/{REPO}/zip/{BRANCH}"),
            120 * 1024 * 1024,
            Duration::from_secs(120),
        );
    }
    let zip_bytes = zip_bytes.map_err(|e| match e {
        HttpError::NotFound => "下载源码失败：找不到该提交".to_string(),
        HttpError::Other(s) => format!("下载源码失败：{s}"),
    })?;
    let zip_path = work.join("source.zip");
    fs::write(&zip_path, &zip_bytes).map_err(|e| format!("保存源码包失败: {e}"))?;

    let _ = tx.send(UpdateEvent::Status("正在解压源码…".into()));
    let src_dir = work.join("src");
    extract_zip(&zip_path, &src_dir)?;
    let root = find_extracted_root(&src_dir).ok_or_else(|| "源码包里没有找到 wisland-rs".to_string())?;
    let manifest = root.join("wisland-rs").join("Cargo.toml");
    let target_dir = work.join("target");

    let cargo = find_tool("cargo").ok_or_else(|| "未找到 Cargo，无法自动编译更新".to_string())?;
    let _ = tx.send(UpdateEvent::Status("正在编译更新（约 1–2 分钟）…".into()));

    // 本机编译过 Wisland，依赖都在 Cargo 缓存里：先离线构建，速度快且不受网络影响；
    // 如果缓存不全，再带代理走在线构建。
    let mut out = run_cargo_build(&cargo, &manifest, &target_dir, true, None, env_sha.as_deref())?;
    if !out.status.success() {
        let first_err = tail_text(&out.stderr, 240);
        let proxies = proxy_candidates(4);
        let mut ok = false;
        // 先试直连（hosts 加速），再试系统代理/本机存活代理。
        let attempts: Vec<Option<&str>> = proxies.iter().map(|s| s.as_deref()).collect();
        for p in attempts {
            out = run_cargo_build(
                &cargo,
                &manifest,
                &target_dir,
                false,
                p,
                env_sha.as_deref(),
            )?;
            if out.status.success() {
                ok = true;
                break;
            }
        }
        if !ok {
            let err = if out.stderr.is_empty() { first_err } else { tail_text(&out.stderr, 240) };
            return Err(format!("编译失败：{err}"));
        }
    }
    let built = target_dir.join("release").join("wisland-rs.exe");
    if !built.is_file() {
        return Err("编译完成但没有找到 wisland-rs.exe".to_string());
    }
    Ok(built)
}

fn ps_quote(p: &Path) -> String {
    p.to_string_lossy().replace('\'', "''")
}

fn spawn_restart_after_exit(current: &Path, vbs: Option<&Path>, old: &Path) -> Result<(), String> {
    let work = std::env::temp_dir().join("wisland-update");
    let _ = fs::create_dir_all(&work);
    let script = work.join("restart.ps1");
    let body = if let Some(vbs) = vbs {
        format!(
            "Start-Sleep -Milliseconds 650\r\nStart-Process -FilePath 'wscript.exe' -ArgumentList '\"{}\"'\r\nStart-Sleep -Milliseconds 900\r\nRemove-Item -LiteralPath '{}' -Force -ErrorAction SilentlyContinue\r\n",
            ps_quote(vbs),
            ps_quote(old),
        )
    } else {
        format!(
            "Start-Sleep -Milliseconds 650\r\nStart-Process -FilePath '{}'\r\nStart-Sleep -Milliseconds 900\r\nRemove-Item -LiteralPath '{}' -Force -ErrorAction SilentlyContinue\r\n",
            ps_quote(current),
            ps_quote(old),
        )
    };
    // Windows PowerShell 5 需要 UTF-8 BOM 才能正确读中文/特殊路径
    let mut bytes = vec![0xEF, 0xBB, 0xBF];
    bytes.extend_from_slice(body.as_bytes());
    fs::write(&script, bytes).map_err(|e| format!("写重启脚本失败: {e}"))?;
    let mut cmd = Command::new("powershell");
    cmd.args([
        "-NoProfile",
        "-NonInteractive",
        "-WindowStyle",
        "Hidden",
        "-ExecutionPolicy",
        "Bypass",
        "-File",
    ])
    .arg(&script);
    let child = cmd
        .creation_flags(CREATE_NO_WINDOW)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn();
    if child.is_ok() {
        return Ok(());
    }
    // PowerShell 启动失败：直接拉起新 exe 兜底
    Command::new(current)
        .spawn()
        .map(|_| ())
        .map_err(|e| format!("启动新版本失败: {e}"))
}

fn install_and_restart(new_exe: &Path, tx: &Sender<UpdateEvent>) -> Result<(), String> {
    let _ = tx.send(UpdateEvent::Status("正在安装并重启…".into()));
    let current = std::env::current_exe().map_err(|e| format!("找不到当前程序路径: {e}"))?;
    let old = PathBuf::from(format!("{}.old", current.display()));
    let _ = fs::remove_file(&old);

    // Windows 上正在运行的 exe 允许改名，但不能直接覆盖：先改名备份，再写入新文件
    fs::rename(&current, &old).map_err(|e| format!("无法替换正在运行的程序: {e}"))?;
    if let Err(e) = fs::copy(new_exe, &current) {
        let _ = fs::rename(&old, &current);
        return Err(format!("写入新版本失败: {e}"));
    }
    let vbs = current
        .parent()
        .and_then(|p| p.parent())
        .and_then(|p| p.parent())
        .map(|p| p.join("wisland-rs.vbs"))
        .filter(|p| p.is_file());
    if let Err(e) = spawn_restart_after_exit(&current, vbs.as_deref(), &old) {
        // 尝试回滚，避免留下无法启动的半成品
        let _ = fs::remove_file(&current);
        let _ = fs::rename(&old, &current);
        return Err(e);
    }
    let _ = tx.send(UpdateEvent::Restarting);
    Ok(())
}

/// 后台执行一次检查；如果发现新版本，会自动下载/编译/安装，最后发 Restarting 让主进程退出。
pub fn check_and_update(tx: Sender<UpdateEvent>) {
    let _ = tx.send(UpdateEvent::Status("正在检查更新…".into()));
    let remote = match fetch_remote() {
        Ok(r) => r,
        Err(e) => {
            crate::wisland_log(&format!("更新检查失败: {e}"));
            let _ = tx.send(UpdateEvent::Failed(e));
            return;
        }
    };
    if let Some(ver) = is_up_to_date(&remote) {
        let _ = tx.send(UpdateEvent::UpToDate(ver));
        return;
    }

    let work = std::env::temp_dir().join("wisland-update");
    let _ = fs::remove_dir_all(&work);
    if let Err(e) = fs::create_dir_all(&work) {
        let _ = tx.send(UpdateEvent::Failed(format!("创建更新目录失败: {e}")));
        return;
    }

    let mut asset_err: Option<String> = None;
    let new_exe = match &remote {
        RemoteInfo::Release { tag, asset_url: Some(url) } => {
            let _ = tx.send(UpdateEvent::Status(format!("正在下载 {}…", tag)));
            match download_release_exe(url) {
                Ok(bytes) => {
                    let p = work.join("wisland-rs-new.exe");
                    if let Err(e) = fs::write(&p, bytes) {
                        let _ = tx.send(UpdateEvent::Failed(format!("保存更新失败: {e}")));
                        return;
                    }
                    Some(p)
                }
                Err(HttpError::NotFound) => {
                    asset_err = Some("附件不存在".into());
                    None
                }
                Err(HttpError::Other(s)) => {
                    asset_err = Some(s);
                    None
                }
            }
        }
        _ => None,
    };

    // 有 Release 但附件下载失败（例如 release-assets CDN 未被加速节点覆盖）：
    // 若本机装了 Cargo，自动回退到源码编译安装，尽量不把失败甩给用户。
    let new_exe = match (new_exe, &remote) {
        (Some(p), _) => p,
        (None, r @ RemoteInfo::Release { asset_url: Some(_), .. })
            if find_tool("cargo").is_some() =>
        {
            crate::wisland_log(&format!(
                "Release 附件下载失败({})，回退源码编译",
                asset_err.as_deref().unwrap_or("")
            ));
            match build_from_source(&tx, &work, r) {
                Ok(p) => p,
                Err(e) => {
                    crate::wisland_log(&format!("更新回退编译也失败: {e}"));
                    let _ = tx.send(UpdateEvent::Failed(format!(
                        "下载更新失败：{}",
                        asset_err.unwrap_or(e)
                    )));
                    return;
                }
            }
        }
        (None, RemoteInfo::Release { .. }) => {
            let msg = asset_err.unwrap_or_else(|| "附件下载失败".into());
            crate::wisland_log(&format!("更新附件下载失败: {msg}"));
            let _ = tx.send(UpdateEvent::Failed(format!("下载更新失败：{msg}")));
            return;
        }
        (None, r) => match build_from_source(&tx, &work, r) {
            Ok(p) => p,
            Err(e) => {
                crate::wisland_log(&format!("源码更新失败: {e}"));
                let _ = tx.send(UpdateEvent::Failed(e));
                return;
            }
        },
    };

    if let Err(e) = install_and_restart(&new_exe, &tx) {
        crate::wisland_log(&format!("更新安装重启失败: {e}"));
        let _ = tx.send(UpdateEvent::Failed(e));
        return;
    }
    crate::wisland_log(&format!("更新包已就位，准备重启: {}", remote.display_version()));
}

/// 新版本启动后尝试清掉上一个版本改名留下的 `.old` 文件（失败无妨，重启脚本也会再清一次）。
pub fn cleanup_old_exe() {
    if let Ok(cur) = std::env::current_exe() {
        let old = PathBuf::from(format!("{}.old", cur.display()));
        let _ = fs::remove_file(old);
    }
}

pub fn spawn_update(tx: Sender<UpdateEvent>) {
    let _ = thread::Builder::new()
        .name("wisland-updater".into())
        .spawn(move || {
            check_and_update(tx);
        });
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn normalizes_release_tags() {
        assert_eq!(normalize_tag("v0.2.0"), "0.2.0");
        assert_eq!(normalize_tag("V1.0.0"), "1.0.0");
        assert_eq!(normalize_tag(" 0.2.0 "), "0.2.0");
    }

    #[test]
    fn parses_release_with_windows_asset() {
        let j = json!({
            "tag_name": "v0.2.0",
            "assets": [
                {"name": "README.md", "browser_download_url": "https://example.com/a"},
                {"name": "wisland-rs.exe", "browser_download_url": "https://example.com/w.exe"}
            ]
        });
        let info = parse_release(&j).unwrap();
        assert_eq!(
            info,
            RemoteInfo::Release {
                tag: "v0.2.0".into(),
                asset_url: Some("https://example.com/w.exe".into())
            }
        );
    }

    #[test]
    fn parses_commit_and_truncates_short_sha() {
        let j = json!({
            "sha": "abcdef0123456789abcdef0123456789abcdef01",
            "commit": {"committer": {"date": "2026-12-22T10:00:00Z"}}
        });
        let info = parse_commit(&j).unwrap();
        assert_eq!(
            info,
            RemoteInfo::Commit {
                sha: "abcdef0123456789abcdef0123456789abcdef01".into(),
                short: "abcdef0".into(),
                date: "2026-12-22T10:00:00Z".into(),
            }
        );
        assert_eq!(info.display_version(), "abcdef0 · 2026-12-22");
    }

    #[test]
    fn parses_system_proxy_variants() {
        assert_eq!(
            parse_proxy_server_value("127.0.0.1:7897"),
            Some("http://127.0.0.1:7897".to_string())
        );
        assert_eq!(
            parse_proxy_server_value("http://127.0.0.1:7897"),
            Some("http://127.0.0.1:7897".to_string())
        );
        assert_eq!(
            parse_proxy_server_value("http=127.0.0.1:7890;https=127.0.0.1:7891"),
            Some("http://127.0.0.1:7891".to_string())
        );
        assert_eq!(parse_proxy_server_value("  "), None);
    }

    #[test]
    fn extracts_pac_local_proxies() {
        let pac = r#"function FindProxyForURL(url, host) {
            if (shExpMatch(host, "*.github.com")) return "PROXY 127.0.0.1:23456; DIRECT";
            return "DIRECT";
        }"#;
        assert_eq!(
            extract_pac_proxies(pac),
            vec!["http://127.0.0.1:23456".to_string()]
        );
    }

    #[test]
    fn parses_release_redirect_and_atom_commit() {
        assert_eq!(
            tag_from_release_url("https://github.com/null1210/wisland/releases/tag/v0.2.3"),
            Some("v0.2.3".to_string())
        );
        assert_eq!(
            tag_from_release_url("https://github.com/null1210/wisland/releases"),
            None
        );
        let atom = r#"<?xml version="1.0" encoding="UTF-8"?>
<feed xmlns="http://www.w3.org/2005/Atom">
  <entry>
    <id>tag:github.com,2008:Grit::Commit/ed5a522ab64f327c6c9a547f171330b610fb0c86</id>
    <updated>2026-12-24T08:00:00Z</updated>
  </entry>
</feed>"#;
        let (sha, date) = parse_atom_commit(atom).unwrap();
        assert_eq!(sha, "ed5a522ab64f327c6c9a547f171330b610fb0c86");
        assert_eq!(date, "2026-12-24T08:00:00Z");
    }

    #[test]
    #[ignore = "访问真实 GitHub 网络，手动验证更新器"]
    fn live_fetch_remote_via_curl() {
        let info = fetch_remote().expect("fetch_remote 应能从 GitHub 获取到版本信息");
        eprintln!("live fetch_remote => {info:?}");
        let wrel = fetch_release_web().expect("网页 Release 跳转兜底应可用");
        eprintln!("web release => {wrel:?}");
        assert!(matches!(wrel, RemoteInfo::Release { .. }));
        let wcom = fetch_commit_web().expect("Atom 提交兜底应可用");
        eprintln!("web commit => {wcom:?}");
        assert!(matches!(wcom, RemoteInfo::Commit { .. }));
        match info {
            RemoteInfo::Release { tag, asset_url } => {
                assert!(tag.starts_with('v') && tag.len() >= 4, "意外的 tag: {tag}");
                assert!(asset_url.is_some());
            }
            RemoteInfo::Commit { .. } => panic!("应优先命中带 exe 附件的 Release，实际 {info:?}"),
        }
    }
    #[test]
    fn validates_pe_header_not_html() {
        let mut good = vec![0u8; 1024 * 1024 + 16];
        good[0] = b'M';
        good[1] = b'Z';
        let off = 0x80u32;
        good[0x3C..0x40].copy_from_slice(&off.to_le_bytes());
        good[0x80..0x84].copy_from_slice(b"PE\0\0");
        assert!(is_valid_pe(&good));

        let mut html = good.clone();
        html[0] = b'<';
        html[1] = b'h';
        assert!(!is_valid_pe(&html));
        assert!(!is_valid_pe(b"MZ tiny"));
        good[0x80] = 0;
        assert!(!is_valid_pe(&good));
    }
}
