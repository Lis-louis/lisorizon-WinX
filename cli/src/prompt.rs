//! 入力欄：青い線ではさんだ 1 行。薄い例の文字、shift+tab でモード切り替え、↑↓ で前の入力

use crate::term;
use crate::L;
use crossterm::event::{self, Event, KeyCode, KeyEvent, KeyEventKind, KeyModifiers};
use std::io::Write;
use std::time::Duration;

/// 入力欄の下と上に出すこと
pub struct View {
    pub work: bool,
    pub approval: String,
}

pub enum Input {
    Line(String),
    /// shift+tab：モードを切り替える（打ちかけの文を持ったまま）
    Toggle(String),
    Quit,
}

#[derive(Default)]
pub struct Prompt {
    history: Vec<String>,
}

/// 生のキー入力にする（抜けるときに戻す）
struct Raw;
impl Raw {
    fn on() -> Option<Raw> {
        crossterm::terminal::enable_raw_mode().ok().map(|_| Raw)
    }
}
impl Drop for Raw {
    fn drop(&mut self) {
        let _ = crossterm::terminal::disable_raw_mode();
    }
}

fn show(c: char) -> char {
    if c == '\n' { '↵' } else { c }
}

/// 文を幅 w で折り返したとき：(行の数, カーソルの行, カーソルの列)
fn layout(buf: &[char], pos: usize, w: usize) -> (usize, usize, usize) {
    let (mut row, mut col) = (0, 2);
    let mut cur = (0, 2);
    for (i, &c) in buf.iter().enumerate() {
        let cw = term::cols(&show(c).to_string());
        if col + cw > w {
            row += 1;
            col = 0;
        }
        if i == pos {
            cur = (row, col);
        }
        col += cw;
    }
    if pos >= buf.len() {
        cur = if col >= w { (row + 1, 0) } else { (row, col) };
    }
    let rows = if col >= w { row + 2 } else { row + 1 };
    (rows, cur.0, cur.1)
}

/// 送った言葉を、薄い紺の帯で残す
pub fn echo(text: &str) {
    // ふつうの 1 行読みでは、打った文がもう画面に出ている
    if !term::color() || !term::interactive() {
        return;
    }
    let w = term::width().saturating_sub(1);
    let mut out = String::new();
    for (i, line) in text.lines().enumerate() {
        let head = if i == 0 { format!(" {} ", term::bold(&term::accent("♪"))) } else { "   ".to_string() };
        let used = 3 + term::cols(line);
        let pad = if used < w { " ".repeat(w - used) } else { String::new() };
        out += &term::band(&format!("{head}{}{pad}", term::white(line)).replace("\x1b[0m", "\x1b[0m\x1b[48;2;20;34;56m"));
        out += "\n";
    }
    term::out(&out);
}

impl Prompt {
    pub fn remember(&mut self, line: &str) {
        if self.history.last().map(String::as_str) != Some(line) {
            self.history.push(line.to_string());
        }
    }

    /// 1 回分読む。端末でない・色なしなら、ふつうの 1 行読み
    pub fn read(&mut self, view: &View, start: String) -> Input {
        if !term::color() || !term::interactive() {
            term::out(&format!("{} ", if view.work { "work ♪" } else { "♪" }));
            return match term::read_line() {
                Some(l) => Input::Line(l),
                None => Input::Quit,
            };
        }
        let Some(_raw) = Raw::on() else {
            term::out("♪ ");
            return term::read_line().map(Input::Line).unwrap_or(Input::Quit);
        };
        let mut ed = Editor { buf: start.chars().collect(), pos: 0, up: 0, view, hist: self.history.len(), saved: String::new(), queued: None };
        ed.pos = ed.buf.len();
        ed.draw();
        loop {
            let ev = match ed.queued.take().map(Ok).unwrap_or_else(event::read) {
                Ok(e) => e,
                Err(_) => return ed.finish(Input::Quit),
            };
            match ev {
                Event::Key(k) if k.kind != KeyEventKind::Release => {
                    if let Some(done) = ed.key(k, &self.history) {
                        return done;
                    }
                }
                Event::Paste(t) => ed.insert(&t.replace("\r\n", "\n").replace('\r', "\n")),
                Event::Resize(..) => {}
                _ => continue,
            }
            ed.draw();
        }
    }
}

struct Editor<'a> {
    buf: Vec<char>,
    pos: usize,
    /// 欄のいちばん上から、カーソルのある行までの数
    up: usize,
    view: &'a View,
    hist: usize,
    saved: String,
    /// Enter のあとに先読みしたキー
    queued: Option<Event>,
}

impl Editor<'_> {
    /// もう次の文字が届いているか（キーを離した知らせは数えない）
    fn more_typed(&mut self) -> bool {
        while event::poll(Duration::from_millis(0)).unwrap_or(false) {
            match event::read() {
                Ok(Event::Key(k)) if k.kind == KeyEventKind::Release => continue,
                Ok(e) => {
                    self.queued = Some(e);
                    return true;
                }
                Err(_) => return false,
            }
        }
        false
    }

    fn text(&self) -> String {
        self.buf.iter().collect()
    }

    fn insert(&mut self, s: &str) {
        for c in s.chars().filter(|c| *c == '\n' || !c.is_control()) {
            self.buf.insert(self.pos, c);
            self.pos += 1;
        }
    }

    fn set(&mut self, s: String) {
        self.buf = s.chars().collect();
        self.pos = self.buf.len();
    }

    /// キー 1 つ。終わるなら Some
    fn key(&mut self, k: KeyEvent, history: &[String]) -> Option<Input> {
        let ctrl = k.modifiers.contains(KeyModifiers::CONTROL) && !k.modifiers.contains(KeyModifiers::ALT);
        match k.code {
            KeyCode::Char('c') if ctrl => {
                if self.buf.is_empty() {
                    return Some(self.finish(Input::Quit));
                }
                self.set(String::new());
            }
            KeyCode::Char('d' | 'z') if ctrl => {
                if self.buf.is_empty() {
                    return Some(self.finish(Input::Quit));
                }
            }
            KeyCode::Char('a') if ctrl => self.pos = 0,
            KeyCode::Char('e') if ctrl => self.pos = self.buf.len(),
            KeyCode::Char('u') if ctrl => {
                self.buf.drain(..self.pos);
                self.pos = 0;
            }
            KeyCode::Char('j') if ctrl => self.insert("\n"),
            KeyCode::Char(c) if !ctrl => self.insert(&c.to_string()),
            KeyCode::Enter => {
                // 貼り付けの途中（すぐ次のキーが来ている）なら、改行として入れる
                if self.more_typed() || k.modifiers.contains(KeyModifiers::SHIFT) {
                    self.insert("\n");
                } else if self.pos == self.buf.len() && self.buf.last() == Some(&'\\') {
                    // 「\」で終わる行は、次の行に続ける
                    self.buf.pop();
                    self.pos -= 1;
                    self.insert("\n");
                } else {
                    let t = self.text();
                    return Some(self.finish(Input::Line(t)));
                }
            }
            KeyCode::BackTab => {
                let t = self.text();
                return Some(self.finish(Input::Toggle(t)));
            }
            KeyCode::Backspace if self.pos > 0 => {
                self.pos -= 1;
                self.buf.remove(self.pos);
            }
            KeyCode::Delete if self.pos < self.buf.len() => {
                self.buf.remove(self.pos);
            }
            KeyCode::Left if self.pos > 0 => self.pos -= 1,
            KeyCode::Right if self.pos < self.buf.len() => self.pos += 1,
            KeyCode::Home => self.pos = 0,
            KeyCode::End => self.pos = self.buf.len(),
            KeyCode::Esc => self.set(String::new()),
            KeyCode::Up if self.hist > 0 => {
                if self.hist == history.len() {
                    self.saved = self.text();
                }
                self.hist -= 1;
                self.set(history[self.hist].clone());
            }
            KeyCode::Down if self.hist < history.len() => {
                self.hist += 1;
                let t = if self.hist == history.len() { std::mem::take(&mut self.saved) } else { history[self.hist].clone() };
                self.set(t);
            }
            _ => {}
        }
        None
    }

    /// 欄を消して終わる（送った言葉は呼んだ側が帯で残す）
    fn finish(&mut self, r: Input) -> Input {
        let mut s = String::new();
        if self.up > 0 {
            s += &format!("\x1b[{}A", self.up);
        }
        s += "\r\x1b[J";
        write_err(&s);
        r
    }

    fn draw(&mut self) {
        let w = term::width();
        let mut s = String::new();
        if self.up > 0 {
            s += &format!("\x1b[{}A", self.up);
        }
        s += "\r\x1b[J";
        // 右寄せ：許す範囲
        let plain = format!("◉ {}{} · /approval", L("許す範囲: ", "approval: "), self.view.approval);
        let pad = w.saturating_sub(2 + term::cols(&plain));
        s += &format!("{}{} {}{} {}\r\n", " ".repeat(pad), term::sky("◉"), term::gray(&L("許す範囲:", "approval:")), term::white(&format!(" {}", self.view.approval)), term::gray("· /approval"));
        s += &term::rule();
        s += "\r\n";
        // 入力
        s += &term::bold(&term::accent("♪"));
        s += " ";
        let (rows, crow, ccol) = layout(&self.buf, self.pos, w);
        if self.buf.is_empty() {
            let hint = L("話しかけてみてね（例：「README を要約して」）", "Say something (e.g. \"summarize the README\")");
            s += &term::rgb(&term::fit(&hint, w.saturating_sub(4)), 94, 107, 132);
        } else {
            let shown: String = self.buf.iter().map(|&c| show(c)).collect();
            s += &term::white(&shown);
            if rows > 1 && layout(&self.buf, self.buf.len(), w).2 == 0 {
                s += "\r\n";
            }
        }
        s += "\r\n";
        s += &term::rule();
        s += "\r\n";
        // 下：モードと使い方
        let (now, next) = if self.view.work { (L("作業モード", "work mode"), L("で会話モードへ", "to switch to chat")) } else { (L("会話モード", "chat mode"), L("で作業モードへ", "to switch to work")) };
        let tail = format!(" (shift+tab {}) · /help {} · Ctrl-C {}", next, L("使い方", "commands"), L("終わる", "quit"));
        let tail = term::fit(&tail, w.saturating_sub(5 + term::cols(&now)));
        s += &format!("{}{}", term::sky(&format!("♪♪ {now}")), term::gray(&tail));
        // カーソルを入力の場所へ戻す（いまは下の行にいる）
        let from = 2 + rows + 1;
        let to = 2 + crow;
        s += &format!("\x1b[{}A\r", from - to);
        if ccol > 0 {
            s += &format!("\x1b[{ccol}C");
        }
        self.up = to;
        write_err(&s);
    }
}

fn write_err(s: &str) {
    let mut e = std::io::stderr().lock();
    let _ = e.write_all(s.as_bytes());
    let _ = e.flush();
}

#[cfg(test)]
mod tests {
    use super::layout;

    #[test]
    fn wraps_and_places_cursor() {
        let b: Vec<char> = "abcd".chars().collect();
        assert_eq!(layout(&b, 4, 10), (1, 0, 6));
        assert_eq!(layout(&b, 0, 10), (1, 0, 2));
        // ちょうど埋まると、次の行が要る
        let b: Vec<char> = "abcdefgh".chars().collect();
        assert_eq!(layout(&b, 8, 10), (2, 1, 0));
        // 全角は行をはみ出す前に折り返す
        let b: Vec<char> = "abcdefgあ".chars().collect();
        assert_eq!(layout(&b, 8, 10), (2, 1, 2));
    }
}
