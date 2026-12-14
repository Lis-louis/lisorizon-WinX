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

/// 前の更新の結果
#[derive(Debug, PartialEq)]
pub enum Outcome {
    /// 記録がない（PowerShell が動かなかったか、まだ終わっていない）
    Missing,
    /// インストーラーを始められなかった（終了コードがない）
    NotStarted,
    Exit(i32),
}

/// update.log から、その版のインストーラーの最後の結果を読む
fn outcome(log: &str, version: &str) -> Outcome {
    let name = format!(" lisorizon-winX_{version}_x64-setup.exe exit code");
    let Some(line) = log.lines().rev().find(|l| l.contains(&name)) else { return Outcome::Missing };
    let code = line.rsplit("exit code").next().unwrap_or("").trim();
    code.parse().map(Outcome::Exit).unwrap_or(Outcome::NotStarted)
}

pub fn last_outcome(version: &str) -> Outcome {
    let log = std::fs::read(folder().join("update.log")).unwrap_or_default();
    outcome(&String::from_utf8_lossy(&log), version)
}

/// 入れられなかったことと、どうすればよいか
pub fn failure_message(version: &str, o: &Outcome) -> String {
    use lisorizon_core::lang::say;
    let (ja, en) = match o {
        Outcome::Exit(c) => (
            format!("ファイルを入れ替えられませんでした（終了コード {c}）。ほかのプログラムが使っているのかもしれません。PC を再起動してから、もう一度試してください。"),
            format!("The files couldn't be replaced (exit code {c}). Another program may be using them. Restart the PC and try again."),
        ),
        _ => (
            "インストーラーを動かせませんでした。ウイルス対策ソフトに止められていないか確かめてください。".to_string(),
            "The installer couldn't run. Check that your antivirus isn't blocking it.".to_string(),
        ),
    };
    say(
        &format!("新しい版 {version} を入れられませんでした。{ja}直らないときは、ダウンロードのページからインストーラーを入れてください。"),
        &format!("Version {version} couldn't be installed. {en} If that doesn't help, run the installer from the download page."),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_the_last_outcome() {
        let log = "2026-12-14T21:36:07 lisorizon-winX_0.1.15_x64-setup.exe exit code 2\r\n\
                   2026-12-14T22:02:41 lisorizon-winX_0.1.16_x64-setup.exe exit code 2\r\n\
                   2026-12-14T22:08:16 lisorizon-winX_0.1.16_x64-setup.exe exit code 0\r\n\
                   2026-12-15T09:00:00 lisorizon-winX_0.1.17_x64-setup.exe exit code \r\n";
        assert_eq!(outcome(log, "0.1.15"), Outcome::Exit(2));
        assert_eq!(outcome(log, "0.1.16"), Outcome::Exit(0));
        assert_eq!(outcome(log, "0.1.17"), Outcome::NotStarted);
        assert_eq!(outcome(log, "0.1.1"), Outcome::Missing);
    }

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
