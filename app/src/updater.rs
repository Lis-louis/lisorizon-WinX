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

/// このアプリが終わるのを待ってから、インストーラーを窓なしで動かす PowerShell の文。
/// 入れる場所はいまのアプリのフォルダ。`relaunch` があれば、入れたあとにその引数で開く。結果は updates\update.log に残す
fn script(installer: &Path, exe: &Path, relaunch: Option<&[&str]>, pid: u32) -> String {
    let dir = exe.parent().unwrap_or(Path::new("."));
    let name = installer.file_name().map(|n| n.to_string_lossy().replace('\'', "")).unwrap_or_default();
    let mut s = format!(
        "$ErrorActionPreference='SilentlyContinue'; Wait-Process -Id {pid} -Timeout 120; \
         $p = Start-Process -FilePath {inst} -ArgumentList '/S',{dest} -Wait -PassThru; \
         Add-Content -Path {log} -Value ((Get-Date -Format s) + ' {name} exit code ' + $p.ExitCode)",
        inst = quoted(installer),
        // NSIS の /D= は最後に、引用符なしで書く
        dest = quoted(Path::new(&format!("/D={}", dir.display()))),
        log = quoted(&folder().join("update.log")),
    );
    if let Some(args) = relaunch {
        s += &format!("; Start-Process -FilePath {}", quoted(exe));
        if !args.is_empty() {
            s += &format!(" -ArgumentList {}", args.iter().map(|a| quoted(Path::new(a))).collect::<Vec<_>>().join(","));
        }
    }
    s
}

pub fn install_after_exit(installer: &Path, exe: &Path, relaunch: Option<&[&str]>) -> std::io::Result<()> {
    let s = script(installer, exe, relaunch, std::process::id());
    let mut c = std::process::Command::new("powershell.exe");
    c.args(["-NoProfile", "-NonInteractive", "-ExecutionPolicy", "Bypass", "-WindowStyle", "Hidden", "-Command", &s]);
    c.stdin(std::process::Stdio::null()).stdout(std::process::Stdio::null()).stderr(std::process::Stdio::null());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        const CREATE_BREAKAWAY_FROM_JOB: u32 = 0x0100_0000;
        // 窓を出さず、アプリが終わっても動き続ける（DETACHED_PROCESS にすると PowerShell が動かない）
        c.creation_flags(CREATE_NO_WINDOW | CREATE_BREAKAWAY_FROM_JOB);
        if c.spawn().is_ok() {
            return Ok(());
        }
        // ジョブから抜けられないときは、抜けずに動かす
        c.creation_flags(CREATE_NO_WINDOW);
    }
    c.spawn().map(|_| ())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn quotes_paths_for_powershell() {
        assert_eq!(quoted(Path::new(r"C:\Users\O'Neil\a.exe")), r"'C:\Users\O''Neil\a.exe'");
    }

    #[test]
    fn script_waits_installs_and_relaunches() {
        let s = script(Path::new(r"C:\u\setup.exe"), Path::new(r"C:\app\lisorizon-winX.exe"), Some(&[]), 42);
        assert!(s.starts_with("$ErrorActionPreference='SilentlyContinue'; Wait-Process -Id 42"));
        assert!(s.contains(r"Start-Process -FilePath 'C:\u\setup.exe' -ArgumentList '/S','/D=C:\app' -Wait -PassThru"));
        assert!(s.ends_with(r"; Start-Process -FilePath 'C:\app\lisorizon-winX.exe'"));
        assert!(!script(Path::new(r"C:\u\setup.exe"), Path::new(r"C:\app\lisorizon-winX.exe"), None, 42).contains("lisorizon-winX.exe'"));
        let hidden = script(Path::new(r"C:\u\setup.exe"), Path::new(r"C:\app\lisorizon-winX.exe"), Some(&["--serve", "--hidden"]), 42);
        assert!(hidden.ends_with(r"; Start-Process -FilePath 'C:\app\lisorizon-winX.exe' -ArgumentList '--serve','--hidden'"));
    }
}
