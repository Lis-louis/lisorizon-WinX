//! ログインしたときに、窓を出さずに API を始める（HKCU の Run に置く）

use winreg::enums::{HKEY_CURRENT_USER, KEY_READ, KEY_WRITE};
use winreg::RegKey;

const RUN: &str = r"Software\Microsoft\Windows\CurrentVersion\Run";
const NAME: &str = "lisorizon-winX";

fn command() -> Option<String> {
    let exe = std::env::current_exe().ok()?;
    Some(format!("\"{}\" --serve --hidden --at-login", exe.display()))
}

pub fn is_on() -> bool {
    RegKey::predef(HKEY_CURRENT_USER).open_subkey_with_flags(RUN, KEY_READ).and_then(|k| k.get_value::<String, _>(NAME)).is_ok()
}

/// 次のログインから効く（いま動いているアプリは止めない）
pub fn set(on: bool) {
    if lisorizon_core::config::paths::is_custom_home() {
        return; // 試験用に動かしているときは、Windows の設定に触らない
    }
    let Ok(key) = RegKey::predef(HKEY_CURRENT_USER).open_subkey_with_flags(RUN, KEY_READ | KEY_WRITE) else { return };
    if on {
        if let Some(c) = command() {
            let _ = key.set_value(NAME, &c);
        }
    } else {
        let _ = key.delete_value(NAME);
    }
}
