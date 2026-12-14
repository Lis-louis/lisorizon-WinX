//! lisorizon コマンド（CLI）を、この利用者の PATH に入れる。
//! CLI はアプリの隣の bin フォルダにあり、そのフォルダを PATH に足す（管理者の許しは要らない）

use lisorizon_core::lang::say;
use std::path::PathBuf;
use winreg::enums::{HKEY_CURRENT_USER, KEY_READ, KEY_WRITE};
use winreg::types::FromRegValue;
use winreg::RegKey;

pub fn bin_dir() -> Option<PathBuf> {
    let dir = std::env::current_exe().ok()?.parent()?.join("bin");
    dir.join("lisorizon.exe").is_file().then_some(dir)
}

/// 利用者の PATH。読めないときは None（空とみなして書くと、いまの PATH を消してしまうので、何も書かない）
fn user_path() -> Option<(RegKey, String)> {
    let k = RegKey::predef(HKEY_CURRENT_USER).open_subkey_with_flags("Environment", KEY_READ | KEY_WRITE).ok()?;
    let v = match k.get_raw_value("Path") {
        Ok(v) => String::from_reg_value(&v).ok()?,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => String::new(), // まだ無い
        Err(_) => return None,
    };
    Some((k, v))
}

fn same(a: &str, b: &std::path::Path) -> bool {
    a.trim().trim_end_matches('\\').eq_ignore_ascii_case(b.to_string_lossy().trim_end_matches('\\'))
}

pub fn installed() -> Option<String> {
    let dir = bin_dir()?;
    let (_, path) = user_path()?;
    path.split(';').any(|p| same(p, &dir)).then(|| dir.join("lisorizon.exe").display().to_string())
}

/// ほかのアプリ（新しく開く端末）に、PATH が変わったことを知らせる
fn broadcast() {
    use windows::core::w;
    use windows::Win32::Foundation::{LPARAM, WPARAM};
    use windows::Win32::UI::WindowsAndMessaging::{SendMessageTimeoutW, HWND_BROADCAST, SMTO_ABORTIFHUNG, WM_SETTINGCHANGE};
    unsafe {
        let _ = SendMessageTimeoutW(HWND_BROADCAST, WM_SETTINGCHANGE, WPARAM(0), LPARAM(w!("Environment").as_ptr() as isize), SMTO_ABORTIFHUNG, 2000, None);
    }
}

fn write(k: &RegKey, value: &str) -> std::io::Result<()> {
    // %USERPROFILE% などを残すため、REG_EXPAND_SZ で書く
    use winreg::enums::RegType;
    use winreg::RegValue;
    let bytes: Vec<u8> = value.encode_utf16().chain(std::iter::once(0)).flat_map(|c| c.to_le_bytes()).collect();
    k.set_raw_value("Path", &RegValue { vtype: RegType::REG_EXPAND_SZ, bytes: bytes.into() })
}

pub fn install() -> String {
    let Some(dir) = bin_dir() else { return say("CLI が見つかりません。", "The CLI was not found.") };
    let Some((k, path)) = user_path() else { return say("入れられませんでした。", "Could not install.") };
    if path.split(';').any(|p| same(p, &dir)) {
        return say("入れました。新しく開いた端末で lisorizon と打ってください。", "Installed. Type lisorizon in a new terminal.");
    }
    let new = if path.trim().is_empty() { dir.display().to_string() } else { format!("{};{}", path.trim_end_matches(';'), dir.display()) };
    match write(&k, &new) {
        Ok(()) => {
            broadcast();
            say("入れました。新しく開いた端末で lisorizon と打ってください。", "Installed. Type lisorizon in a new terminal.")
        }
        Err(e) => e.to_string(),
    }
}

pub fn uninstall() -> String {
    let Some(dir) = bin_dir() else { return say("外しました。", "Removed.") };
    let Some((k, path)) = user_path() else { return say("外せませんでした。", "Could not remove.") };
    let new: Vec<&str> = path.split(';').filter(|p| !p.is_empty() && !same(p, &dir)).collect();
    match write(&k, &new.join(";")) {
        Ok(()) => {
            broadcast();
            say("外しました。", "Removed.")
        }
        Err(_) => say("外せませんでした。", "Could not remove."),
    }
}
