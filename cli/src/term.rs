//! 端末への表示（色・差分・1 行読む）

use std::io::{BufRead, IsTerminal, Write};
use std::sync::OnceLock;

pub fn color() -> bool {
    static C: OnceLock<bool> = OnceLock::new();
    *C.get_or_init(|| std::env::var_os("NO_COLOR").is_none() && (std::io::stdout().is_terminal() || std::env::var("CLICOLOR_FORCE").is_ok_and(|v| v != "0")))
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

/// 同じ行で 1 行読む（印のすぐ後ろに打つ）
pub fn ask_inline(prompt: &str) -> Option<String> {
    {
        let mut e = std::io::stderr().lock();
        let _ = e.write_all(prompt.as_bytes());
        let _ = e.flush();
    }
    if interactive() {
        return read_line();
    }
    let f = std::fs::File::open("CONIN$").ok()?;
    let mut line = String::new();
    std::io::BufReader::new(f).read_line(&mut line).ok()?;
    Some(line.trim_end_matches(['\r', '\n']).to_string())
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

// MARK: 見た目（枠・線・アクセントの色・くるくる）

/// 端末の幅（分からなければ 80）
pub fn width() -> usize {
    #[cfg(windows)]
    unsafe {
        use windows::Win32::System::Console::*;
        if let Ok(h) = GetStdHandle(STD_ERROR_HANDLE) {
            let mut info = CONSOLE_SCREEN_BUFFER_INFO::default();
            if GetConsoleScreenBufferInfo(h, &mut info).is_ok() {
                let w = (info.srWindow.Right - info.srWindow.Left + 1) as usize;
                if w >= 20 {
                    return w;
                }
            }
        }
    }
    std::env::var("COLUMNS").ok().and_then(|c| c.parse().ok()).filter(|w: &usize| *w >= 20).unwrap_or(80)
}

/// lisorizon の色（#616BED）
pub fn accent(s: &str) -> String {
    paint(s, "38;2;125;135;255")
}
pub fn gray(s: &str) -> String {
    paint(s, "38;2;140;140;150")
}

/// 表示の幅（全角は 2）
pub fn cols(s: &str) -> usize {
    s.chars()
        .map(|c| {
            let u = c as u32;
            if (0x1100..=0x115F).contains(&u) || (0x2E80..=0xA4CF).contains(&u) || (0xAC00..=0xD7A3).contains(&u) || (0xF900..=0xFAFF).contains(&u) || (0xFE30..=0xFE4F).contains(&u) || (0xFF00..=0xFF60).contains(&u) || (0xFFE0..=0xFFE6).contains(&u) || (0x1F300..=0x1FAFF).contains(&u) {
                2
            } else {
                1
            }
        })
        .sum()
}

/// 幅に収まるように切る
pub fn fit(s: &str, max: usize) -> String {
    if cols(s) <= max {
        return s.to_string();
    }
    let mut out = String::new();
    let mut w = 0;
    for c in s.chars() {
        let cw = cols(&c.to_string());
        if w + cw + 1 > max {
            break;
        }
        out.push(c);
        w += cw;
    }
    out + "…"
}

/// 角の丸い枠（行は色をつける前の文と、つけた後の文の組）
pub fn boxed(lines: &[(String, String)], color: fn(&str) -> String) -> String {
    let inner = lines.iter().map(|(plain, _)| cols(plain)).max().unwrap_or(0).max(20).min(width().saturating_sub(4));
    let mut s = color(&format!("╭{}╮", "─".repeat(inner + 2))) + "\n";
    for (plain, shown) in lines {
        let (plain, shown) = if cols(plain) > inner { let f = fit(plain, inner); (f.clone(), f) } else { (plain.clone(), shown.clone()) };
        s += &format!("{} {}{} {}\n", color("│"), shown, " ".repeat(inner - cols(&plain)), color("│"));
    }
    s + &color(&format!("╰{}╯", "─".repeat(inner + 2)))
}

/// 端末いっぱいの細い線（青紫から桜色へ、薄く）
pub fn rule() -> String {
    let n = width().saturating_sub(1);
    if !color() {
        return "─".repeat(n);
    }
    let mut out = String::new();
    for i in 0..n {
        let t = i as f32 / n.max(1) as f32;
        let mix = |x: f32, y: f32| (x + (y - x) * t) as u8;
        out += &format!("\x1b[38;2;{};{};{}m─", mix(85.0, 170.0), mix(90.0, 100.0), mix(170.0, 130.0));
    }
    out + "\x1b[0m"
}

/// 考えている間に回す印
pub struct Spinner {
    stop: std::sync::Arc<std::sync::atomic::AtomicBool>,
    handle: Option<std::thread::JoinHandle<()>>,
}

impl Spinner {
    pub fn start(label: String) -> Option<Spinner> {
        // 端末に出すときだけ回す（ファイルやパイプに書くと行が残る）
        if !color() || !std::io::stderr().is_terminal() {
            return None;
        }
        let stop = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let s2 = stop.clone();
        let handle = std::thread::spawn(move || {
            // 鈴が揺れて、音が広がる
            const FRAMES: [&str; 8] = ["     ", " ·   ", " ·∘  ", " ·∘○ ", "  ∘○ ", "   ○ ", "     ", "     "];
            // 波紋は 1 文字ずつ色を変える（青紫・水色・桜色）
            let ripple = |f: &str| -> String {
                f.chars().enumerate().map(|(k, c)| match k % 3 { 1 => accent(&c.to_string()), 2 => sky(&c.to_string()), _ => pink(&c.to_string()) }).collect()
            };
            let t0 = std::time::Instant::now();
            let mut i = 0;
            while !s2.load(std::sync::atomic::Ordering::SeqCst) {
                let secs = t0.elapsed().as_secs();
                let line = format!("\r\x1b[2K🔔{} {} {}", ripple(FRAMES[i % FRAMES.len()]), gold(&label), gray(&format!("({secs}s · {})", crate::L("Ctrl-C で止める", "Ctrl-C to stop"))));
                let mut e = std::io::stderr().lock();
                let _ = e.write_all(line.as_bytes());
                let _ = e.flush();
                drop(e);
                i += 1;
                std::thread::sleep(std::time::Duration::from_millis(120));
            }
            let mut e = std::io::stderr().lock();
            let _ = e.write_all(b"\r\x1b[2K");
            let _ = e.flush();
        });
        Some(Spinner { stop, handle: Some(handle) })
    }
}

impl Drop for Spinner {
    fn drop(&mut self) {
        self.stop.store(true, std::sync::atomic::Ordering::SeqCst);
        if let Some(h) = self.handle.take() {
            let _ = h.join();
        }
    }
}

// MARK: 色（りぞりぞんの鈴の色）

pub fn rgb(s: &str, r: u8, g: u8, b: u8) -> String {
    paint(s, &format!("38;2;{r};{g};{b}"))
}
/// 鈴の金色
pub fn gold(s: &str) -> String {
    rgb(s, 245, 196, 92)
}
/// 桜色
pub fn pink(s: &str) -> String {
    rgb(s, 255, 143, 186)
}
/// 水色
pub fn sky(s: &str) -> String {
    rgb(s, 110, 200, 240)
}
/// 若葉色
pub fn leaf(s: &str) -> String {
    rgb(s, 150, 210, 130)
}

/// 青紫から桜色へ、1 文字ずつ色を変える
pub fn gradient(s: &str) -> String {
    if !color() {
        return s.to_string();
    }
    let chars: Vec<char> = s.chars().collect();
    let n = chars.len().max(2) - 1;
    let (a, b) = ((125.0, 135.0, 255.0), (255.0, 143.0, 186.0));
    let mut out = String::new();
    for (i, c) in chars.iter().enumerate() {
        let t = i as f32 / n as f32;
        let mix = |x: f32, y: f32| (x + (y - x) * t) as u8;
        out += &format!("\x1b[1;38;2;{};{};{}m{c}", mix(a.0, b.0), mix(a.1, b.1), mix(a.2, b.2));
    }
    out + "\x1b[0m"
}

/// 流れてくる返事に色をつける（コード・見出し・箇条書き・太字）
#[derive(Default)]
pub struct Markdown {
    line_start: bool,
    ticks: usize,
    ticks_at_start: bool,
    fence: bool,
    inline: bool,
    heading: bool,
    stars: usize,
    bold: bool,
    /// 行の頭の「-」か「*」（次が空白なら箇条書きの印）
    mark: Option<char>,
}

impl Markdown {
    pub fn new() -> Self {
        Markdown { line_start: true, ..Default::default() }
    }

    fn style(&self, s: &str) -> String {
        if self.fence {
            leaf(s)
        } else if self.inline {
            pink(s)
        } else if self.heading {
            bold(&accent(s))
        } else if self.bold {
            bold(&gold(s))
        } else {
            s.to_string()
        }
    }

    fn flush(&mut self) -> String {
        let mut out = String::new();
        if self.ticks > 0 {
            let t = "`".repeat(self.ticks);
            if self.ticks >= 3 && self.ticks_at_start {
                self.fence = !self.fence;
                out += &gray(&t);
            } else if !self.fence {
                self.inline = !self.inline;
                out += &gray(&t);
            } else {
                out += &leaf(&t);
            }
            self.ticks = 0;
        }
        if self.stars > 0 {
            let t = "*".repeat(self.stars);
            if self.stars >= 2 && !self.fence && !self.inline {
                self.bold = !self.bold;
                out += &gray(&t);
            } else {
                out += &self.style(&t);
            }
            self.stars = 0;
        }
        out
    }

    /// 1 かたまり分を色つきの文にする（改行のあとは 2 文字下げる）
    pub fn feed(&mut self, text: &str) -> String {
        let mut out = String::new();
        let mut chars = text.chars().peekable();
        while let Some(c) = chars.next() {
            if let Some(m) = self.mark.take() {
                if c == ' ' {
                    out += &accent("•");
                } else if m == '*' {
                    self.stars = 1;
                } else {
                    out += &self.style("-");
                }
            }
            if c == '`' {
                if self.stars > 0 {
                    out += &self.flush();
                }
                if self.ticks == 0 {
                    self.ticks_at_start = self.line_start;
                }
                self.ticks += 1;
                self.line_start = false;
                continue;
            }
            if c == '*' && !self.fence && !self.inline {
                if self.ticks > 0 {
                    out += &self.flush();
                }
                if self.line_start && self.stars == 0 {
                    self.mark = Some('*');
                    self.line_start = false;
                    continue;
                }
                self.stars += 1;
                self.line_start = false;
                continue;
            }
            out += &self.flush();
            if c == '\n' {
                out += "\n  ";
                self.line_start = true;
                self.heading = false;
                self.inline = false;
                self.bold = false;
                continue;
            }
            if self.line_start && !self.fence {
                if c == '#' {
                    self.heading = true;
                    out += &gray("#");
                    continue;
                }
                if c == '-' {
                    self.mark = Some('-');
                    self.line_start = false;
                    continue;
                }
                if c.is_ascii_digit() {
                    out += &sky(&c.to_string());
                    continue;
                }
            }
            if c != ' ' || !self.line_start {
                self.line_start = false;
            }
            out += &self.style(&c.to_string());
        }
        out
    }

    pub fn finish(&mut self) -> String {
        let mut out = match self.mark.take() {
            Some('*') => self.style("*"),
            Some(m) => self.style(&m.to_string()),
            None => String::new(),
        };
        out += &self.flush();
        *self = Markdown::new();
        out
    }
}

#[cfg(test)]
mod tests {
    use super::Markdown;

    /// 色をつけない（テストは端末でないので色なし）
    fn run(chunks: &[&str]) -> String {
        let mut md = Markdown::new();
        let mut out: String = chunks.iter().map(|c| md.feed(c)).collect();
        out += &md.finish();
        out
    }

    #[test]
    fn bullets_split_across_chunks() {
        assert_eq!(run(&["*", "   a
", "-", " b"]), "•   a
  • b");
        assert_eq!(run(&["**bold** x"]), "**bold** x");
        assert_eq!(run(&["-1 and *x"]), "-1 and *x");
        assert_eq!(run(&["*"]), "*");
    }
}
