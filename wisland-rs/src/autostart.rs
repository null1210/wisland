//! Windows 开机自启动管理：读写 HKCU\Software\Microsoft\Windows\CurrentVersion\Run。
//! 优先沿用项目根目录的 `wisland-rs.vbs`（无控制台窗口启动），找不到时回退为直接启动当前 exe。

use std::path::{Path, PathBuf};

const RUN_KEY: &str = r"Software\Microsoft\Windows\CurrentVersion\Run";
const VALUE_NAME: &str = "WislandRust";

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

/// 从当前 exe 向上查找项目根目录的 `wisland-rs.vbs`（最多找 4 层）。
fn find_vbs(exe: &Path) -> Option<PathBuf> {
    for anc in exe.ancestors().skip(1).take(4) {
        let cand = anc.join("wisland-rs.vbs");
        if cand.is_file() {
            return Some(cand);
        }
    }
    None
}

fn command_for(exe: &Path, vbs: Option<&Path>) -> String {
    match vbs {
        Some(v) => format!("wscript.exe \"{}\"", v.display()),
        None => format!("\"{}\"", exe.display()),
    }
}

/// 当前程序写入 Run 键时应使用的启动命令。
pub fn launcher_command() -> Option<String> {
    let exe = std::env::current_exe().ok()?;
    let vbs = find_vbs(&exe);
    Some(command_for(&exe, vbs.as_deref()))
}

mod reg {
    use super::{RUN_KEY, VALUE_NAME, wide};
    use windows::Win32::Foundation::{ERROR_FILE_NOT_FOUND, ERROR_SUCCESS};
    use windows::Win32::System::Registry::{
        HKEY, HKEY_CURRENT_USER, KEY_READ, KEY_SET_VALUE, REG_SZ, REG_VALUE_TYPE, RegCloseKey,
        RegDeleteValueW, RegOpenKeyExW, RegQueryValueExW, RegSetValueExW,
    };
    use windows::core::PCWSTR;

    pub fn read() -> Option<String> {
        unsafe {
            let mut hkey = HKEY::default();
            let key = wide(RUN_KEY);
            if RegOpenKeyExW(HKEY_CURRENT_USER, PCWSTR(key.as_ptr()), None, KEY_READ, &mut hkey)
                != ERROR_SUCCESS
            {
                return None;
            }
            let name = wide(VALUE_NAME);
            let mut ty = REG_VALUE_TYPE::default();
            let mut size: u32 = 0;
            let mut res = RegQueryValueExW(
                hkey,
                PCWSTR(name.as_ptr()),
                None,
                Some(&mut ty),
                None,
                Some(&mut size),
            );
            let mut out = None;
            if res == ERROR_SUCCESS && ty == REG_SZ && size >= 2 {
                let mut buf = vec![0u16; (size as usize) / 2 + 1];
                res = RegQueryValueExW(
                    hkey,
                    PCWSTR(name.as_ptr()),
                    None,
                    Some(&mut ty),
                    Some(buf.as_mut_ptr() as *mut u8),
                    Some(&mut size),
                );
                if res == ERROR_SUCCESS {
                    let len = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
                    out = Some(String::from_utf16_lossy(&buf[..len]));
                }
            }
            let _ = RegCloseKey(hkey);
            out
        }
    }

    pub fn write(cmd: &str) -> bool {
        unsafe {
            let mut hkey = HKEY::default();
            let key = wide(RUN_KEY);
            if RegOpenKeyExW(
                HKEY_CURRENT_USER,
                PCWSTR(key.as_ptr()),
                None,
                KEY_SET_VALUE,
                &mut hkey,
            ) != ERROR_SUCCESS
            {
                return false;
            }
            let name = wide(VALUE_NAME);
            let val = wide(cmd);
            let bytes = std::slice::from_raw_parts(
                val.as_ptr() as *const u8,
                val.len() * std::mem::size_of::<u16>(),
            );
            let ok = RegSetValueExW(hkey, PCWSTR(name.as_ptr()), None, REG_SZ, Some(bytes))
                == ERROR_SUCCESS;
            let _ = RegCloseKey(hkey);
            ok
        }
    }

    pub fn delete() -> bool {
        unsafe {
            let mut hkey = HKEY::default();
            let key = wide(RUN_KEY);
            if RegOpenKeyExW(
                HKEY_CURRENT_USER,
                PCWSTR(key.as_ptr()),
                None,
                KEY_SET_VALUE,
                &mut hkey,
            ) != ERROR_SUCCESS
            {
                return false;
            }
            let name = wide(VALUE_NAME);
            let res = RegDeleteValueW(hkey, PCWSTR(name.as_ptr()));
            let _ = RegCloseKey(hkey);
            res == ERROR_SUCCESS || res == ERROR_FILE_NOT_FOUND
        }
    }
}

/// 当前用户是否已开启 Wisland 的开机自启动（Run 键中存在非空启动命令）。
pub fn is_enabled() -> bool {
    reg::read().is_some_and(|v| !v.trim().is_empty())
}

/// 开启或关闭当前用户的开机自启动；返回是否写入成功。
pub fn set_enabled(enable: bool) -> bool {
    if enable {
        match launcher_command() {
            Some(cmd) => reg::write(&cmd),
            None => false,
        }
    } else {
        reg::delete()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use std::time::{SystemTime, UNIX_EPOCH};

    #[test]
    fn launcher_command_prefers_vbs_and_quotes_paths() {
        let exe = Path::new(r"C:\Apps\wisland-rs\target\release\wisland-rs.exe");
        let vbs = Path::new(r"C:\Apps\wisland-rs\wisland-rs.vbs");
        assert_eq!(
            command_for(exe, Some(vbs)),
            r#"wscript.exe "C:\Apps\wisland-rs\wisland-rs.vbs""#
        );
        assert_eq!(
            command_for(exe, None),
            r#""C:\Apps\wisland-rs\target\release\wisland-rs.exe""#
        );
    }

    /// 真实读写 HKCU Run 键的往返测试（默认忽略，手动 `--ignored` 运行；结束后恢复原值）。
    #[test]
    #[ignore]
    fn registry_toggle_roundtrip_restores_original() {
        let before = reg::read();
        assert!(set_enabled(false));
        assert!(!is_enabled(), "关闭后 Run 键不应存在非空值");
        assert!(set_enabled(true));
        assert!(is_enabled(), "开启后 Run 键应存在启动命令");
        let written = reg::read().unwrap();
        eprintln!("written autostart command: {written}");
        assert!(written.contains("wisland-rs"), "启动命令应指向 wisland-rs: {written}");
        match before {
            Some(v) => assert!(reg::write(&v)),
            None => assert!(reg::delete()),
        }
    }

    #[test]
    fn find_vbs_walks_up_from_release_exe() {
        let stamp = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let root = std::env::temp_dir().join(format!("wisland-autostart-test-{stamp}"));
        let release = root.join("target").join("release");
        fs::create_dir_all(&release).unwrap();
        let exe = release.join("wisland-rs.exe");
        fs::write(&exe, b"").unwrap();
        assert_eq!(find_vbs(&exe), None);
        let vbs = root.join("wisland-rs.vbs");
        fs::write(&vbs, b"' stub").unwrap();
        assert_eq!(find_vbs(&exe), Some(vbs));
        let _ = fs::remove_dir_all(&root);
    }
}