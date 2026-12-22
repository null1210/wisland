// 把当前构建对应的 git 提交写入二进制，设置页更新器用它和 GitHub 最新提交比较。
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

fn main() {
    println!("cargo:rerun-if-changed=../.git/HEAD");
    println!("cargo:rerun-if-changed=../.git/refs/heads/main");
    println!("cargo:rerun-if-changed=../.git/packed-refs");
    println!("cargo:rerun-if-env-changed=WISLAND_BUILD_SHA");
    let manifest_dir = std::env::var("CARGO_MANIFEST_DIR").unwrap_or_else(|_| ".".into());
    let sha = std::env::var("WISLAND_BUILD_SHA").ok().filter(|s| !s.trim().is_empty());
    let sha = sha.or_else(|| {
        let out = Command::new("git")
            .args(["rev-parse", "--short=7", "HEAD"])
            .current_dir(&manifest_dir)
            .output()
            .ok()?;
        if !out.status.success() {
            return None;
        }
        let s = String::from_utf8_lossy(&out.stdout).trim().to_string();
        if s.is_empty() { None } else { Some(s) }
    });
    println!("cargo:rustc-env=WISLAND_BUILD_SHA={}", sha.unwrap_or_else(|| "unknown".into()));
    embed_exe_icon(Path::new(&manifest_dir));
}

/// 把 assets/wisland.ico 编进 exe 资源，让资源管理器 / 任务栏里的 exe 图标与快捷方式一致。
/// 仅在 Windows + MSVC 且本机装有 Windows SDK rc.exe 时执行，缺工具时跳过而不影响构建。
fn embed_exe_icon(manifest_dir: &Path) {
    let target_os = std::env::var("CARGO_CFG_TARGET_OS").unwrap_or_default();
    let target_env = std::env::var("CARGO_CFG_TARGET_ENV").unwrap_or_default();
    if target_os != "windows" || target_env != "msvc" {
        return;
    }
    let ico = manifest_dir.join("..").join("assets").join("wisland-ticket.ico");
    println!("cargo:rerun-if-changed={}", ico.display());
    if !ico.exists() {
        return;
    }
    let arch = match std::env::var("CARGO_CFG_TARGET_ARCH").unwrap_or_default().as_str() {
        "x86_64" => "x64",
        "aarch64" => "arm64",
        "x86" => "x86",
        _ => return,
    };
    let Some(rc) = find_rc_exe(arch) else {
        println!("cargo:warning=Windows SDK rc.exe not found; skip embedding exe icon");
        return;
    };
    let out_dir = PathBuf::from(std::env::var("OUT_DIR").unwrap_or_else(|_| ".".into()));
    let rc_file = out_dir.join("wisland_icon.rc");
    let res_file = out_dir.join("wisland_icon.res");
    let ico_abs = ico.canonicalize().unwrap_or(ico);
    let ico_str = ico_abs.display().to_string();
    let ico_str = ico_str.strip_prefix(r"\\?\").unwrap_or(&ico_str);
    // RC 字符串会把反斜杠当转义，路径里的 \ 需要写成 \\
    let escaped = ico_str.replace('\\', "\\\\");
    if fs::write(&rc_file, format!("1 ICON \"{escaped}\"\n")).is_err() {
        return;
    }
    let status = Command::new(&rc)
        .arg("/nologo")
        .arg("/fo")
        .arg(&res_file)
        .arg(&rc_file)
        .status();
    if matches!(status, Ok(s) if s.success()) && res_file.exists() {
        println!("cargo:rustc-link-arg={}", res_file.display());
    }
}

fn find_rc_exe(arch: &str) -> Option<PathBuf> {
    let root = Path::new(r"C:\Program Files (x86)\Windows Kits\10\bin");
    let mut candidates: Vec<PathBuf> = fs::read_dir(root)
        .ok()?
        .flatten()
        .map(|e| e.path().join(arch).join("rc.exe"))
        .filter(|p| p.exists())
        .collect();
    candidates.sort();
    candidates.pop()
}