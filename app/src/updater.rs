//! 自動アップデート：新しい版のインストーラーを取ってきて（SHA-256 を確かめて）、
//! アプリが終わったあとに、窓を出さずに入れる。「今すぐ」のときは入れたあとにアプリを開き直す

use std::path::{Path, PathBuf};

/// インストーラーで入れたアプリか（隣に uninstall.exe がある）。開発中のビルドは入れ替えない
pub fn installed() -> Option<PathBuf> {
    let exe = std::env::current_exe().ok()?;
    let dir = exe.parent()?;
    dir.join("uninstall.exe").is_file().then(|| exe.clone())
}

/// 取ってきたインストーラーを置くところ
pub fn folder() -> PathBuf {
    lisorizon_core::config::paths::home().join("updates")
}

/// PowerShell の '…' の中に入れる文
fn quoted(p: &Path) -> String {
    format!("'{}'", p.display().to_string().replace('\'', "''"))
}

/// このアプリが終わるのを待ってから、インストーラーを窓なしで動かす。
/// 入れる場所はいまのアプリのフォルダ。`relaunch` なら入れたあとに開く
pub fn install_after_exit(installer: &Path, exe: &Path, relaunch: bool) -> std::io::Result<()> {
    let dir = exe.parent().unwrap_or(Path::new("."));
    let mut script = format!(
        "$ErrorActionPreference='SilentlyContinue'; Wait-Process -Id {pid} -Timeout 120; \
         Start-Process -FilePath {inst} -ArgumentList '/S',{dest} -Wait",
        pid = std::process::id(),
        inst = quoted(installer),
        // NSIS の /D= は最後に、引用符なしで書く
        dest = quoted(Path::new(&format!("/D={}", dir.display()))),
    );
    if relaunch {
        script += &format!("; Start-Process -FilePath {}", quoted(exe));
    }
    let mut c = std::process::Command::new("powershell.exe");
    c.args(["-NoProfile", "-NonInteractive", "-ExecutionPolicy", "Bypass", "-WindowStyle", "Hidden", "-Command", &script]);
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        // 窓を出さず、アプリが終わっても動き続ける
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        const DETACHED_PROCESS: u32 = 0x0000_0008;
        const CREATE_BREAKAWAY_FROM_JOB: u32 = 0x0100_0000;
        c.creation_flags(CREATE_NO_WINDOW | DETACHED_PROCESS | CREATE_BREAKAWAY_FROM_JOB);
    }
    c.stdin(std::process::Stdio::null()).stdout(std::process::Stdio::null()).stderr(std::process::Stdio::null());
    match c.spawn() {
        Ok(_) => Ok(()),
        // ジョブから抜けられないときは、抜けずに動かす
        Err(_) => {
            #[cfg(windows)]
            {
                use std::os::windows::process::CommandExt;
                c.creation_flags(0x0800_0000 | 0x0000_0008);
            }
            c.spawn().map(|_| ())
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn quotes_paths_for_powershell() {
        assert_eq!(quoted(Path::new(r"C:\Users\O'Neil\a.exe")), r"'C:\Users\O''Neil\a.exe'");
    }
}
