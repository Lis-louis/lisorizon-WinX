//! 端末への表示（色・差分・1 行読む）

use std::io::{BufRead, IsTerminal, Write};
use std::sync::OnceLock;

pub fn color() -> bool {
    static C: OnceLock<bool> = OnceLock::new();
    *C.get_or_init(|| std::io::stdout().is_terminal() && std::env::var_os("NO_COLOR").is_none())
}
pub fn interactive() -> bool {
    std::io::stdin().is_terminal()
}

/// 色の印（ESC の並び）と UTF-8 を使えるようにする
pub fn setup() {
    #[cfg(windows)]
    unsafe {
        use windows::Win32::System::Console::*;
        let _ = SetConsoleOutputCP(65001);
        let _ = SetConsoleCP(65001);
        for h in [STD_OUTPUT_HANDLE, STD_ERROR_HANDLE] {
            if let Ok(h) = GetStdHandle(h) {
                let mut mode = CONSOLE_MODE::default();
                if GetConsoleMode(h, &mut mode).is_ok() {
                    let _ = SetConsoleMode(h, mode | ENABLE_VIRTUAL_TERMINAL_PROCESSING);
                }
            }
        }
    }
}

fn paint(s: &str, code: &str) -> String {
    if color() { format!("\x1b[{code}m{s}\x1b[0m") } else { s.to_string() }
}
pub fn dim(s: &str) -> String {
    paint(s, "2")
}
pub fn bold(s: &str) -> String {
    paint(s, "1")
}
pub fn green(s: &str) -> String {
    paint(s, "32")
}
pub fn red(s: &str) -> String {
    paint(s, "31")
}
pub fn yellow(s: &str) -> String {
    paint(s, "33")
}
pub fn cyan(s: &str) -> String {
    paint(s, "36")
}

pub fn out(s: &str) {
    let mut o = std::io::stdout().lock();
    let _ = o.write_all(s.as_bytes());
    let _ = o.flush();
}
pub fn err(s: &str) {
    let mut e = std::io::stderr().lock();
    let _ = writeln!(e, "{s}");
}
pub fn note(s: &str) {
    err(&dim(s));
}

pub fn diff(d: &str) -> String {
    d.lines()
        .map(|l| {
            if l.starts_with('+') && !l.starts_with("+++") {
                green(l)
            } else if l.starts_with('-') && !l.starts_with("---") {
                red(l)
            } else if l.starts_with("@@") {
                cyan(l)
            } else {
                l.to_string()
            }
        })
        .collect::<Vec<_>>()
        .join("\n")
}

/// 標準入力から 1 行（終わりなら None）
pub fn read_line() -> Option<String> {
    let mut s = String::new();
    match std::io::stdin().lock().read_line(&mut s) {
        Ok(0) | Err(_) => None,
        Ok(_) => Some(s.trim_end_matches(['\r', '\n']).to_string()),
    }
}

/// 端末から 1 行読む（標準入力が端末でなくても、コンソール（CONIN$）から）
pub fn ask(prompt: &str) -> Option<String> {
    err(prompt);
    if interactive() {
        return read_line();
    }
    let f = std::fs::File::open("CONIN$").ok()?;
    let mut line = String::new();
    std::io::BufReader::new(f).read_line(&mut line).ok()?;
    Some(line.trim_end_matches(['\r', '\n']).to_string())
}

pub fn has_tty() -> bool {
    interactive() || std::fs::File::open("CONIN$").is_ok()
}
