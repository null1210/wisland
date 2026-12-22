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
use std::io::Read;
use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};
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

fn proxy_candidates() -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for key in ["HTTPS_PROXY", "https_proxy", "HTTP_PROXY", "http_proxy", "ALL_PROXY", "all_proxy"] {
        if let Ok(v) = std::env::var(key) {
            let v = v.trim().to_string();
            if !v.is_empty() && !out.contains(&v) {
                out.push(v);
            }
        }
    }
    for p in ["http://127.0.0.1:7897", "http://127.0.0.1:7890", "http://127.0.0.1:10809"] {
        if !out.iter().any(|x| x == p) {
            out.push(p.to_string());
        }
    }
    out
}

enum HttpError {
    NotFound,
    Other(String),
}

fn http_get(url: &str, max_bytes: u64, timeout: Duration) -> Result<Vec<u8>, HttpError> {
    let mut last_err = String::new();
    let mut options: Vec<Option<String>> = vec![None];
    for p in proxy_candidates() {
        options.push(Some(p));
    }
    for proxy in options {
        let mut builder = ureq::AgentBuilder::new()
            .timeout(timeout)
            .user_agent(&format!("Wisland-Updater/{}", package_version()));
        if let Some(p) = proxy.as_deref() {
            if let Ok(pr) = ureq::Proxy::new(p) {
                builder = builder.proxy(pr);
            } else {
                continue;
            }
        }
        let agent = builder.build();
        match agent
            .get(url)
            .set("Accept", "application/vnd.github+json")
            .call()
        {
            Ok(resp) => {
                let mut buf = Vec::new();
                let mut reader = resp.into_reader().take(max_bytes + 1);
                if let Err(e) = reader.read_to_end(&mut buf) {
                    last_err = format!("读取响应失败: {e}");
                    continue;
                }
                if buf.len() as u64 > max_bytes {
                    return Err(HttpError::Other("下载内容超过大小限制".into()));
                }
                return Ok(buf);
            }
            Err(ureq::Error::Status(404, _)) => return Err(HttpError::NotFound),
            Err(ureq::Error::Status(code, _)) => {
                last_err = format!("GitHub 返回 HTTP {code}");
            }
            Err(e) => {
                last_err = e.to_string();
            }
        }
    }
    Err(HttpError::Other(if last_err.is_empty() {
        "无法连接 GitHub".into()
    } else {
        last_err
    }))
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

fn fetch_remote() -> Result<RemoteInfo, String> {
    let release_url = format!("https://api.github.com/repos/{REPO}/releases/latest");
    match http_get(&release_url, 512 * 1024, Duration::from_secs(12)) {
        Ok(bytes) => {
            if let Ok(json) = serde_json::from_slice::<serde_json::Value>(&bytes) {
                if let Some(info) = parse_release(&json) {
                    // 只有带 Windows 可执行文件的 Release 才直接走附件更新；
                    // 否则继续读取 main 最新提交，按源码自动构建。
                    if matches!(&info, RemoteInfo::Release { asset_url: Some(_), .. }) {
                        return Ok(info);
                    }
                }
            }
        }
        Err(HttpError::NotFound) => {}
        Err(HttpError::Other(_)) => {
            // Release 接口失败（限流/网络）时仍尝试提交接口
        }
    }
    let commit_url = format!("https://api.github.com/repos/{REPO}/commits/{BRANCH}");
    let bytes = http_get(&commit_url, 512 * 1024, Duration::from_secs(12))
        .map_err(|e| match e {
            HttpError::NotFound => "仓库或分支不存在（请确认仓库已公开）".to_string(),
            HttpError::Other(s) => s,
        })?;
    let json: serde_json::Value =
        serde_json::from_slice(&bytes).map_err(|e| format!("解析提交信息失败: {e}"))?;
    parse_commit(&json).ok_or_else(|| "GitHub 返回的提交信息不完整".to_string())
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
        RemoteInfo::Release { .. } => BRANCH.to_string(),
    };
    let env_sha: Option<String> = match remote {
        RemoteInfo::Commit { short, .. } => Some(short.clone()),
        RemoteInfo::Release { .. } => None,
    };
    let zip_url = format!("https://codeload.github.com/{REPO}/zip/{sha}");
    let _ = tx.send(UpdateEvent::Status("正在下载最新版本…".into()));
    let zip_bytes = http_get(&zip_url, 120 * 1024 * 1024, Duration::from_secs(120))
        .map_err(|e| match e {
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
        let proxies = proxy_candidates();
        let mut ok = false;
        // 先试本机常见代理（Clash 等），最后再试不走代理的直连，覆盖开/不开代理两种情况。
        let mut attempts: Vec<Option<&str>> = proxies.iter().take(3).map(|s| Some(s.as_str())).collect();
        attempts.push(None);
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

    let new_exe = match &remote {
        RemoteInfo::Release { tag, asset_url: Some(url) } => {
            let _ = tx.send(UpdateEvent::Status(format!("正在下载 {}…", tag)));
            match http_get(url, 200 * 1024 * 1024, Duration::from_secs(120)) {
                Ok(bytes) => {
                    let p = work.join("wisland-rs-new.exe");
                    if let Err(e) = fs::write(&p, bytes) {
                        let _ = tx.send(UpdateEvent::Failed(format!("保存更新失败: {e}")));
                        return;
                    }
                    p
                }
                Err(HttpError::NotFound) => {
                    let _ = tx.send(UpdateEvent::Failed("下载更新失败：附件不存在".into()));
                    return;
                }
                Err(HttpError::Other(s)) => {
                    let _ = tx.send(UpdateEvent::Failed(s));
                    return;
                }
            }
        }
        _ => match build_from_source(&tx, &work, &remote) {
            Ok(p) => p,
            Err(e) => {
                let _ = tx.send(UpdateEvent::Failed(e));
                return;
            }
        },
    };

    if let Err(e) = install_and_restart(&new_exe, &tx) {
        let _ = tx.send(UpdateEvent::Failed(e));
        return;
    }
    let _ = (remote.display_version(), now_unix());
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
}