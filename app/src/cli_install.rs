//! lisorizon コマンド（CLI）を、この利用者の PATH に入れる。
//! CLI はアプリの隣の bin フォルダにあり、そのフォルダを PATH に足す（管理者の許しは要らない）

use lisorizon_core::lang::say;
use std::path::{Path, PathBuf};
use winreg::enums::{HKEY_CURRENT_USER, KEY_READ, KEY_WRITE};
use winreg::types::FromRegValue;
use winreg::RegKey;

pub fn bin_dir() -> Option<PathBuf> {
    let dir = std::env::current_exe().ok()?.parent()?.join("bin");
    dir.join("lisorizon.exe").is_file().then_some(dir)
}

/// 利用者の PATH を読む。値がまだ無いときだけ空とみなし、読めないときは失敗にする
/// （空とみなして書くと、いまの PATH を消してしまう）
fn read(k: &RegKey) -> std::io::Result<String> {
    match k.get_raw_value("Path") {
        Ok(v) => String::from_reg_value(&v),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(String::new()),
        Err(e) => Err(e),
    }
}

fn open() -> std::io::Result<RegKey> {
    RegKey::predef(HKEY_CURRENT_USER).open_subkey_with_flags("Environment", KEY_READ | KEY_WRITE)
}

fn has(path: &str, dir: &Path) -> bool {
    path.split(';').any(|p| same(p, dir))
}

/// PATH に足したもの（もう入っていれば None）
fn added(path: &str, dir: &Path) -> Option<String> {
    if has(path, dir) {
        return None;
    }
    let old = path.trim_end_matches(';');
    Some(if old.trim().is_empty() { dir.display().to_string() } else { format!("{old};{}", dir.display()) })
}

/// PATH から外したもの（入っていなければ None）
fn removed(path: &str, dir: &Path) -> Option<String> {
    has(path, dir).then(|| path.split(';').filter(|p| !p.is_empty() && !same(p, dir)).collect::<Vec<_>>().join(";"))
}

fn same(a: &str, b: &Path) -> bool {
    a.trim().trim_end_matches('\\').eq_ignore_ascii_case(b.to_string_lossy().trim_end_matches('\\'))
}

pub fn installed() -> Option<String> {
    let dir = bin_dir()?;
    let k = RegKey::predef(HKEY_CURRENT_USER).open_subkey_with_flags("Environment", KEY_READ).ok()?;
    has(&read(&k).ok()?, &dir).then(|| dir.join("lisorizon.exe").display().to_string())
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

/// PATH に足す。Err は利用者に見せる理由（logs\\cli.log にも残す）
pub fn install() -> Result<String, String> {
    let result = (|| {
        let Some(dir) = bin_dir() else {
            return Err(say(
                "CLI のファイル（bin\\lisorizon.exe）が見つかりません。ウイルス対策ソフトに消されていないか確かめて、アプリを入れ直してください。",
                "The CLI file (bin\\lisorizon.exe) was not found. Check that your antivirus didn't remove it, then reinstall the app.",
            ));
        };
        let failed = |e: std::io::Error| say(&format!("PATH に足せませんでした（{e}）。"), &format!("Couldn't add it to PATH ({e})."));
        let k = open().map_err(failed)?;
        if let Some(new) = added(&read(&k).map_err(failed)?, &dir) {
            write(&k, &new).map_err(failed)?;
            broadcast();
            log(&format!("added to PATH: {}", dir.display()));
        }
        Ok(say("入れました。新しく開いた端末で lisorizon と打ってください。", "Installed. Type lisorizon in a new terminal."))
    })();
    if let Err(e) = &result {
        log(&format!("install failed: {e}"));
    }
    result
}

pub fn uninstall() -> Result<String, String> {
    // ファイルが消えていても、PATH からは外す
    let dir = std::env::current_exe().ok().and_then(|e| Some(e.parent()?.join("bin")));
    let result = (|| {
        let Some(dir) = dir else { return Ok(()) };
        let k = open()?;
        if let Some(new) = removed(&read(&k)?, &dir) {
            write(&k, &new)?;
            broadcast();
            log(&format!("removed from PATH: {}", dir.display()));
        }
        Ok(())
    })();
    match result {
        Ok(()) => Ok(say("外しました。", "Removed.")),
        Err(e) => {
            let e: std::io::Error = e;
            log(&format!("uninstall failed: {e}"));
            Err(say(&format!("外せませんでした（{e}）。"), &format!("Could not remove ({e}).")))
        }
    }
}

/// 入れた・外した・失敗したことを 1 行ずつ残す
fn log(line: &str) {
    use std::io::Write;
    let dir = lisorizon_core::config::paths::home().join("logs");
    let _ = std::fs::create_dir_all(&dir);
    if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(dir.join("cli.log")) {
        let _ = writeln!(f, "{} {line}", chrono::Local::now().format("%Y-%m-%dT%H:%M:%S"));
    }
}

/// インストーラーから呼ばれたとき（--register-cli・--unregister-cli）。画面は出さない。戻り値は終了コード
pub fn from_installer(register: bool) -> i32 {
    use lisorizon_core::config::{file, paths};
    if paths::is_custom_home() {
        return 0; // 試験用に動かしているときは、Windows の設定に触らない
    }
    let result = if !register {
        uninstall()
    } else if file::load().unwrap_or_default().cli.install {
        install()
    } else {
        return 0; // 利用者が「外す」を選んでいる
    };
    result.is_err() as i32
}

#[cfg(test)]
mod tests {
    use super::*;

    const DIR: &str = r"C:\Users\山田 太郎\AppData\Local\lisorizon-winX\bin";

    #[test]
    fn adds_and_removes_only_our_folder() {
        let dir = Path::new(DIR);
        assert_eq!(added("", dir).as_deref(), Some(DIR));
        let path = added(r"%USERPROFILE%\bin;C:\x;", dir).unwrap();
        assert_eq!(path, format!(r"%USERPROFILE%\bin;C:\x;{DIR}"));
        assert_eq!(added(&path.to_uppercase(), dir), None);
        assert_eq!(added(&format!(r"{DIR}\;C:\x"), dir), None);
        assert_eq!(removed(&path, dir).as_deref(), Some(r"%USERPROFILE%\bin;C:\x"));
        assert_eq!(removed(r"C:\x", dir), None);
    }

    /// 読めない形の PATH を、空とみなして上書きしない
    #[test]
    fn unreadable_path_is_an_error() {
        let name = format!(r"Software\lisorizon-test-{}", std::process::id());
        let root = RegKey::predef(HKEY_CURRENT_USER);
        let (k, _) = root.create_subkey(&name).unwrap();
        assert_eq!(read(&k).unwrap(), "");
        write(&k, r"%USERPROFILE%\bin").unwrap();
        assert_eq!(read(&k).unwrap(), r"%USERPROFILE%\bin");
        k.set_value("Path", &1u32).unwrap();
        let bad = read(&k).is_err();
        root.delete_subkey_all(&name).unwrap();
        assert!(bad);
    }
}
