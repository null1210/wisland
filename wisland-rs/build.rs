// 把当前构建对应的 git 提交写入二进制，设置页更新器用它和 GitHub 最新提交比较。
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
}