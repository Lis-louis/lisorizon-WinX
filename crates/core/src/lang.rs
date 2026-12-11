//! 画面の言葉。Windows の表示言語が日本語なら日本語、それ以外は英語。

use std::sync::atomic::{AtomicU8, Ordering};
use std::sync::OnceLock;

/// 設定で選んだ言語（0 = Windows に合わせる、1 = 日本語、2 = 英語）
static CHOSEN: AtomicU8 = AtomicU8::new(0);

/// 言語を選ぶ（"ja"・"en"、それ以外は Windows に合わせる）
pub fn set(code: &str) {
    let v = match code.to_lowercase().as_str() {
        c if c.starts_with("ja") => 1,
        c if c.starts_with("en") => 2,
        _ => 0,
    };
    CHOSEN.store(v, Ordering::SeqCst);
}

pub fn is_japanese() -> bool {
    match CHOSEN.load(Ordering::SeqCst) {
        1 => return true,
        2 => return false,
        _ => {}
    }
    static JA: OnceLock<bool> = OnceLock::new();
    *JA.get_or_init(|| {
        if let Ok(l) = std::env::var("LISORIZON_LANG") {
            return l.to_lowercase().starts_with("ja");
        }
        system_is_japanese()
    })
}

#[cfg(windows)]
fn system_is_japanese() -> bool {
    // LANGID の下の 10 ビットが主な言語（0x11 = 日本語）
    let id = unsafe { windows::Win32::Globalization::GetUserDefaultUILanguage() };
    (id & 0x3ff) == 0x11
}

#[cfg(not(windows))]
fn system_is_japanese() -> bool {
    std::env::var("LANG").map(|l| l.starts_with("ja")).unwrap_or(false)
}

/// 日本語と英語から選ぶ
pub fn say(ja: &str, en: &str) -> String {
    if is_japanese() { ja.to_string() } else { en.to_string() }
}

/// 言語の短い名前（画面に渡す）
pub fn code() -> &'static str {
    if is_japanese() { "ja" } else { "en" }
}
