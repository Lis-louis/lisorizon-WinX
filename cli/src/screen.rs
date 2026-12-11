//! 会話の画面：入力欄をいつも端末のいちばん下に出しておく（Claude Code と同じ動き）
//!
//! 端末の画面全体を受け持つ（別の画面に切り替える）。上に会話、下に「欄」：
//!   考え中の印・順番待ち・許す範囲・線・入力・線・モード
//! 端末のスクロールでは欄ごと流れてしまうので、会話のスクロールはここでする（ホイール・PgUp・PgDn）。
//! 終わるときに、会話をふつうの画面に書き戻す（端末の履歴に残る）。
//! 答えている間も入力欄は出たまま。打った言葉は順番待ちに入り、答え終わったら送る。
//! Esc か Ctrl-C で答えを止める。許可や添付の問いも、この欄で答える。

use crate::term;
use crate::L;
use crossterm::event::{self, Event, KeyCode, KeyEvent, KeyEventKind, KeyModifiers, MouseEventKind};
use parking_lot::Mutex;
use std::io::Write;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::OnceLock;
use std::time::{Duration, Instant};
use tokio::sync::{mpsc, oneshot};

/// 欄から会話の流れへの知らせ
pub enum Action {
    Submit(String),
    Toggle,
    Quit,
}

/// 入力欄の下と上に出すこと
#[derive(Clone)]
pub struct View {
    pub work: bool,
    pub approval: String,
}

struct Choice {
    options: Vec<String>,
    selected: usize,
    reply: oneshot::Sender<Option<usize>>,
}

struct Ask {
    prompt: String,
    reply: oneshot::Sender<Option<String>>,
}

struct Screen {
    /// 会話の行（改行ずつ、色つき）
    lines: Vec<String>,
    /// lines を画面の幅で折り返したもの
    rows: Vec<String>,
    /// rows を作ったときの幅
    rows_w: usize,
    /// いちばん下から何行さかのぼっているか（0 なら最新を見ている）
    scroll: usize,
    /// 流れてきた返事の、まだ改行の来ていない行（色つき）
    pending: String,
    /// 考え中の印に出す言葉
    spinner: Option<String>,
    /// 答えはじめた時刻（印の秒数）
    since: Option<Instant>,
    frame: usize,
    queued: Vec<String>,
    view: View,
    buf: Vec<char>,
    pos: usize,
    history: Vec<String>,
    hist: usize,
    saved: String,
    choice: Option<Choice>,
    ask: Option<Ask>,
    /// 空で Ctrl-C を 1 回押した時刻（もう一度で終わる）
    quit_armed: Option<Instant>,
    tx: mpsc::UnboundedSender<Action>,
    /// Enter のあとに先読みしたキー
    queued_event: Option<Event>,
}

static SCREEN: OnceLock<Mutex<Option<Screen>>> = OnceLock::new();
static ACTIVE: AtomicBool = AtomicBool::new(false);

fn cell() -> &'static Mutex<Option<Screen>> {
    SCREEN.get_or_init(|| Mutex::new(None))
}

/// 欄を出しているか（出しているあいだ、term::out・err はここを通る）
pub fn active() -> bool {
    ACTIVE.load(Ordering::SeqCst)
}

fn generating() -> bool {
    crate::session::GENERATING.load(Ordering::SeqCst)
}

/// 欄を出す。キーを読む糸と、印を回す糸を動かす
pub fn start(view: View) -> mpsc::UnboundedReceiver<Action> {
    let (tx, rx) = mpsc::unbounded_channel();
    let _ = crossterm::terminal::enable_raw_mode();
    // 別の画面に切り替え、ホイールを受け取る
    write("\x1b[?1049h\x1b[H\x1b[2J");
    let _ = crossterm::execute!(std::io::stderr(), crossterm::event::EnableMouseCapture);
    *cell().lock() = Some(Screen {
        lines: vec![],
        rows: vec![],
        rows_w: 0,
        scroll: 0,
        pending: String::new(),
        spinner: None,
        since: None,
        frame: 0,
        queued: vec![],
        view,
        buf: vec![],
        pos: 0,
        history: vec![],
        hist: 0,
        saved: String::new(),
        choice: None,
        ask: None,
        quit_armed: None,
        tx,
        queued_event: None,
    });
    ACTIVE.store(true, Ordering::SeqCst);
    with(|s| s.render(""));
    std::thread::spawn(keys);
    std::thread::spawn(|| {
        while active() {
            std::thread::sleep(Duration::from_millis(150));
            with(|s| {
                if s.spinner.is_some() || generating() {
                    s.frame += 1;
                    s.render("");
                } else if s.quit_armed.is_some_and(|t| t.elapsed() > Duration::from_secs(2)) {
                    s.quit_armed = None;
                    s.render("");
                }
            });
        }
    });
    rx
}

/// 欄を消して、ふつうの端末に戻す
pub fn stop() {
    if !ACTIVE.swap(false, Ordering::SeqCst) {
        return;
    }
    // 先に画面を取り上げる（ほかの糸がこのあと描かないように）。それから元の画面に戻す
    let taken = cell().lock().take();
    let _ = crossterm::execute!(std::io::stderr(), crossterm::event::DisableMouseCapture);
    write("\x1b[?2026l\x1b[?25h\x1b[?1049l");
    if let Some(mut s) = taken {
        // 会話をふつうの画面に書き戻す
        let mut out = String::new();
        for l in &s.lines {
            out += l;
            out += "\r\n";
        }
        let rest = std::mem::take(&mut s.pending);
        if !rest.is_empty() {
            out += &rest;
            out += "\r\n";
        }
        out += "\r\n";
        write(&out);
    }
    let _ = crossterm::terminal::disable_raw_mode();
}

fn with(f: impl FnOnce(&mut Screen)) {
    if let Some(s) = cell().lock().as_mut() {
        f(s);
    }
}

/// 会話の流れに文を足す（改行までの分は上に残し、残りは書きかけの行として欄に出す）
pub fn print(text: &str) {
    with(|s| {
        s.pending.push_str(text);
        let committed = match s.pending.rfind('\n') {
            Some(i) => {
                let rest = s.pending.split_off(i + 1);
                std::mem::replace(&mut s.pending, rest)
            }
            None => String::new(),
        };
        s.render(&committed);
    });
}

pub fn set_view(view: View) {
    with(|s| {
        s.view = view;
        s.render("");
    });
}

/// 考え中の印の言葉（None で消す。答えている間は言葉なしでも印は出る）
pub fn spinner(label: Option<String>) {
    with(|s| {
        s.spinner = label;
        s.render("");
    });
}

/// 順番待ちの言葉を 1 つ取る
pub fn pop_queued() -> Option<String> {
    let mut out = None;
    with(|s| {
        if !s.queued.is_empty() {
            out = Some(s.queued.remove(0));
        }
    });
    out
}

/// 欄の中で選んでもらう（Esc・Ctrl-C は None）
pub async fn choose(options: Vec<String>) -> Option<usize> {
    let (reply, rx) = oneshot::channel();
    with(|s| {
        s.choice = Some(Choice { options, selected: 0, reply });
        s.render("");
    });
    rx.await.ok().flatten()
}

/// 欄の中で 1 行聞く（Esc・Ctrl-C は None）
pub async fn ask(prompt: String) -> Option<String> {
    let (reply, rx) = oneshot::channel();
    with(|s| {
        s.ask = Some(Ask { prompt, reply });
        s.buf.clear();
        s.pos = 0;
        s.render("");
    });
    rx.await.ok().flatten()
}

/// 送った言葉を、濃い紺の帯で上に残す（前後に 1 行あける）
pub fn echo(text: &str) {
    let w = term::width().saturating_sub(1);
    let mut out = String::from("\n");
    for (i, line) in text.lines().enumerate() {
        let head = if i == 0 { format!(" {}  ", term::bold(&term::accent("♪"))) } else { "    ".to_string() };
        let used = 4 + term::cols(line);
        let pad = if used < w { " ".repeat(w - used) } else { String::new() };
        out += &term::band(&format!("{head}{}{pad}", term::white(line)).replace("\x1b[0m", "\x1b[0m\x1b[48;2;20;34;56m"));
        out += "\n";
    }
    out += "\n";
    print(&out);
}

/// 答え終わり：かかった時間と時刻を薄く残す
pub fn done(since: Instant) {
    let secs = since.elapsed().as_secs();
    let now = chrono::Local::now().format("%H:%M");
    print(&format!("\n{}\n", term::gray(&format!("♫  {}", L(&format!("{secs} 秒で答えました · {now}"), &format!("answered in {secs}s · {now}"))))));
}

// MARK: キー

fn keys() {
    loop {
        let ev = {
            let pre = cell().lock().as_mut().and_then(|s| s.queued_event.take());
            match pre {
                Some(e) => e,
                None => match event::read() {
                    Ok(e) => e,
                    Err(_) => return,
                },
            }
        };
        if !active() {
            return;
        }
        with(|s| {
            match ev {
                Event::Key(k) if k.kind != KeyEventKind::Release => s.key(k),
                Event::Paste(t) => s.insert(&t.replace("\r\n", "\n").replace('\r', "\n")),
                Event::Resize(..) => s.rows_w = 0,
                Event::Mouse(m) => match m.kind {
                    MouseEventKind::ScrollUp => s.scroll_by(3),
                    MouseEventKind::ScrollDown => s.scroll_by(-3),
                    _ => return,
                },
                _ => return,
            }
            s.render("");
        });
    }
}

fn stop_generating() {
    if let Some(n) = crate::session::STOP.get() {
        n.notify_one();
    }
}

impl Screen {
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

    /// もう次の文字が届いているか（貼り付けの途中。キーを離した知らせは数えない）
    fn more_typed(&mut self) -> bool {
        while event::poll(Duration::from_millis(0)).unwrap_or(false) {
            match event::read() {
                Ok(Event::Key(k)) if k.kind == KeyEventKind::Release => continue,
                Ok(e) => {
                    self.queued_event = Some(e);
                    return true;
                }
                Err(_) => return false,
            }
        }
        false
    }

    fn key(&mut self, k: KeyEvent) {
        let ctrl = k.modifiers.contains(KeyModifiers::CONTROL) && !k.modifiers.contains(KeyModifiers::ALT);
        let is_ctrl_c = ctrl && k.code == KeyCode::Char('c');
        if !is_ctrl_c {
            self.quit_armed = None;
        }
        // 許可などを選んでいるとき
        if let Some(c) = self.choice.as_mut() {
            let pick = match k.code {
                KeyCode::Up => {
                    c.selected = c.selected.saturating_sub(1);
                    None
                }
                KeyCode::Down => {
                    c.selected = (c.selected + 1).min(c.options.len() - 1);
                    None
                }
                KeyCode::Enter => Some(Some(c.selected)),
                KeyCode::Esc => Some(None),
                KeyCode::Char('c') if ctrl => Some(None),
                KeyCode::Char(d) if d.is_ascii_digit() => {
                    let i = d.to_digit(10).unwrap_or(0) as usize;
                    (1..=c.options.len()).contains(&i).then_some(Some(i - 1))
                }
                _ => None,
            };
            if let Some(p) = pick {
                if let Some(c) = self.choice.take() {
                    let _ = c.reply.send(p);
                }
            }
            return;
        }
        match k.code {
            KeyCode::Char('c') if ctrl => {
                if let Some(a) = self.ask.take() {
                    let _ = a.reply.send(None);
                    self.set(String::new());
                } else if generating() {
                    stop_generating();
                } else if !self.buf.is_empty() {
                    self.set(String::new());
                } else if self.quit_armed.is_some() {
                    let _ = self.tx.send(Action::Quit);
                } else {
                    self.quit_armed = Some(Instant::now());
                }
            }
            KeyCode::Char('d') if ctrl => {
                if self.buf.is_empty() && !generating() {
                    let _ = self.tx.send(Action::Quit);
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
            KeyCode::Esc => {
                if let Some(a) = self.ask.take() {
                    let _ = a.reply.send(None);
                    self.set(String::new());
                } else if generating() {
                    stop_generating();
                } else {
                    self.set(String::new());
                }
            }
            KeyCode::Enter => {
                if self.more_typed() || k.modifiers.contains(KeyModifiers::SHIFT) {
                    // 貼り付けの途中なら、改行として入れる
                    self.insert("\n");
                } else if self.pos == self.buf.len() && self.buf.last() == Some(&'\\') {
                    // 「\」で終わる行は、次の行に続ける
                    self.buf.pop();
                    self.pos -= 1;
                    self.insert("\n");
                } else if let Some(a) = self.ask.take() {
                    let _ = a.reply.send(Some(self.text()));
                    self.set(String::new());
                } else {
                    let t = self.text().trim().to_string();
                    if t.is_empty() {
                        return;
                    }
                    if self.history.last() != Some(&t) {
                        self.history.push(t.clone());
                    }
                    self.hist = self.history.len();
                    self.set(String::new());
                    self.scroll = 0;
                    if generating() {
                        self.queued.push(t);
                    } else {
                        let _ = self.tx.send(Action::Submit(t));
                    }
                }
            }
            KeyCode::PageUp => self.scroll_by((term::height() / 2) as isize),
            KeyCode::PageDown => self.scroll_by(-((term::height() / 2) as isize)),
            KeyCode::End if ctrl => self.scroll = 0,
            KeyCode::Home if ctrl => self.scroll = usize::MAX / 2,
            KeyCode::BackTab => {
                self.view.work = !self.view.work;
                let _ = self.tx.send(Action::Toggle);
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
            KeyCode::Up if self.hist > 0 => {
                if self.hist == self.history.len() {
                    self.saved = self.text();
                }
                self.hist -= 1;
                let t = self.history[self.hist].clone();
                self.set(t);
            }
            KeyCode::Down if self.hist < self.history.len() => {
                self.hist += 1;
                let t = if self.hist == self.history.len() { std::mem::take(&mut self.saved) } else { self.history[self.hist].clone() };
                self.set(t);
            }
            _ => {}
        }
    }

    // MARK: 描く

    fn scroll_by(&mut self, n: isize) {
        self.scroll = if n >= 0 { self.scroll.saturating_add(n as usize) } else { self.scroll.saturating_sub(n.unsigned_abs()) };
    }

    /// 会話に確定した行を足す
    fn commit(&mut self, text: &str) {
        let text = text.replace("\r\n", "\n");
        let mut parts: Vec<&str> = text.split('\n').collect();
        parts.pop();
        let w = term::width();
        for l in parts {
            self.lines.push(l.to_string());
            if self.rows_w == w {
                let r = split_rows(l, w);
                if self.scroll > 0 {
                    // さかのぼって読んでいる間は、見ている所を動かさない
                    self.scroll += r.len();
                }
                self.rows.extend(r);
            }
        }
    }

    /// committed を会話に足してから、画面全体を描きなおす。
    /// ちらつかないように、1 回の書き出しにまとめ、カーソルを隠し、端末の「まとめて描く」（同期出力）を使う
    fn render(&mut self, committed: &str) {
        if !committed.is_empty() {
            self.commit(committed);
        }
        let w = term::width();
        let h = term::height();
        if self.rows_w != w {
            self.rows = self.lines.iter().flat_map(|l| split_rows(l, w)).collect();
            self.rows_w = w;
        }

        // 下の欄（上から）
        let mut bottom: Vec<String> = vec![];
        let busy = (generating() || self.spinner.is_some()) && self.choice.is_none();
        if busy {
            let since = *self.since.get_or_insert_with(Instant::now);
            const FRAMES: [(&str, &str); 6] = [("  ", "  "), (" (", ") "), ("((", "))"), ("( ", " )"), ("  ", "  "), ("  ", "  ")];
            let (l, r) = FRAMES[self.frame % FRAMES.len()];
            let label = self.spinner.clone().unwrap_or_else(|| L("書いています…", "Writing…"));
            bottom.push(String::new());
            bottom.push(format!("{}🔔{} {}  {}", term::accent(l), term::accent(r), term::sky(&label), term::gray(&format!("{}s · {}", since.elapsed().as_secs(), L("Esc で止める", "esc to interrupt")))));
        } else {
            self.since = None;
        }
        for q in &self.queued {
            bottom.push(term::gray(&term::fit(&format!("  ↳ {q}  ({})", L("答え終わったら送ります", "queued")), w.saturating_sub(1))));
        }
        // 右寄せ：許す範囲（さかのぼっている間は、左にその知らせ）
        let plain = format!("◉ {}{} · /approval", L("許す範囲: ", "approval: "), self.view.approval);
        let right = format!("{} {}{} {}", term::sky("◉"), term::gray(&L("許す範囲:", "approval:")), term::white(&format!(" {}", self.view.approval)), term::gray("· /approval"));
        let left_plain = if self.scroll > 0 { L("↑ さかのぼっています · PgDn・ホイールで戻る · Ctrl+End でいちばん下", "↑ scrolled up · PgDn / wheel to go back · Ctrl+End for latest") } else { String::new() };
        let left_plain = term::fit(&left_plain, w.saturating_sub(4 + term::cols(&plain)));
        let pad = w.saturating_sub(2 + term::cols(&plain) + term::cols(&left_plain));
        bottom.push(String::new());
        bottom.push(format!("{}{}{} ", term::sky(&left_plain), " ".repeat(pad), right));
        bottom.push(term::rule());

        // 入力（または選ぶ欄）
        let input_top = bottom.len();
        let (crow, ccol);
        if let Some(c) = &self.choice {
            for (i, o) in c.options.iter().enumerate() {
                let line = format!("{}. {o}", i + 1);
                if i == c.selected {
                    bottom.push(format!("{}  {}", term::bold(&term::accent("❯")), term::bold(&term::white(&line))));
                } else {
                    bottom.push(format!("   {}", term::gray(&line)));
                }
            }
            (crow, ccol) = (c.selected, 0);
        } else {
            let mut input = term::bold(&term::accent("♪"));
            input += "  ";
            let (rows, cr, cc) = layout(&self.buf, self.pos, w);
            (crow, ccol) = (cr, cc);
            if self.buf.is_empty() {
                let hint = match &self.ask {
                    Some(a) => a.prompt.clone(),
                    None if generating() => L("答えている間も打てます（Enter で順番待ち）", "Type ahead (Enter queues it)"),
                    None => L("話しかけてみてね（例：「README を要約して」）", "Say something (e.g. \"summarize the README\")"),
                };
                input += &term::rgb(&term::fit(&hint, w.saturating_sub(LEAD + 2)), 94, 107, 132);
            } else {
                let shown: String = self.buf.iter().map(|&c| show(c)).collect();
                input += &term::white(&shown);
            }
            let mut r = split_rows(&input, w);
            r.resize(rows.max(1), String::new());
            bottom.extend(r);
        }
        bottom.push(term::rule());

        // 下：モードと使い方
        bottom.push(if self.choice.is_some() {
            term::gray(&L("↑↓ で選ぶ · Enter で決める · Esc でいいえ", "↑↓ to choose · Enter to confirm · Esc for no"))
        } else if self.ask.is_some() {
            term::gray(&L("Enter で送る · Esc でやめる", "Enter to send · Esc to cancel"))
        } else if self.quit_armed.is_some() {
            term::gray(&L("もう一度 Ctrl-C で終わります", "Press Ctrl-C again to exit"))
        } else {
            let (now, next) = if self.view.work { (L("作業モード", "work mode"), L("で会話モードへ", "to switch to chat")) } else { (L("会話モード", "chat mode"), L("で作業モードへ", "to switch to work")) };
            let tail = if generating() {
                format!(" (shift+tab {next}) · Esc {}", L("で止める", "to interrupt"))
            } else {
                format!(" (shift+tab {next}) · /help {}", L("使い方", "commands"))
            };
            let tail = term::fit(&tail, w.saturating_sub(5 + term::cols(&now)));
            format!("{}{}", term::sky(&format!("♪  {now}")), term::gray(&tail))
        });

        // 上：会話（さかのぼっていなければ最新の行。足りなければ上から詰める）
        let avail = h.saturating_sub(bottom.len()).max(1);
        let pending_rows = if self.pending.is_empty() { vec![] } else { split_rows(&self.pending, w) };
        let total = self.rows.len() + pending_rows.len();
        self.scroll = self.scroll.min(total.saturating_sub(avail));
        let end = total - self.scroll;
        let begin = end.saturating_sub(avail);
        let row_at = |i: usize| -> &str { if i < self.rows.len() { &self.rows[i] } else { &pending_rows[i - self.rows.len()] } };

        let mut s = String::from("\x1b[?2026h\x1b[?25l\x1b[H");
        let mut screen_rows: Vec<&str> = (begin..end).map(row_at).collect();
        screen_rows.resize(avail, "");
        let all: Vec<&str> = screen_rows.into_iter().chain(bottom.iter().map(String::as_str)).collect();
        let shown = all.len().min(h);
        for (i, line) in all.iter().take(shown).enumerate() {
            s += "\x1b[0m";
            s += &ended(line, w);
            if i + 1 < shown {
                s += "\r\n";
            }
        }
        // カーソルを入力の場所へ
        let row = (avail + input_top + crow + 1).min(h);
        s += &format!("\x1b[{};{}H\x1b[?25h\x1b[?2026l", row, ccol + 1);
        write(&s);
    }
}

/// 色つきの 1 行を、幅 w の行に分ける（折り返した先にも色を引き継ぐ）
fn split_rows(line: &str, w: usize) -> Vec<String> {
    let mut out = vec![];
    let mut row = String::new();
    let mut col = 0;
    let mut sgr = String::new();
    let mut chars = line.chars().peekable();
    while let Some(c) = chars.next() {
        if c == '\x1b' {
            let mut seq = String::from(c);
            for d in chars.by_ref() {
                seq.push(d);
                if d.is_ascii_alphabetic() {
                    break;
                }
            }
            if seq.ends_with('m') {
                if seq == "\x1b[0m" || seq == "\x1b[m" {
                    sgr.clear();
                } else {
                    sgr += &seq;
                }
            }
            row += &seq;
            continue;
        }
        if c == '\r' || c == '\n' {
            continue;
        }
        let cw = term::cols(&c.to_string());
        if col + cw > w {
            out.push(std::mem::take(&mut row) + "\x1b[0m");
            row = sgr.clone();
            col = 0;
        }
        row.push(c);
        col += cw;
    }
    out.push(row);
    out
}

/// 入力の頭の「♪  」の幅。♪ は Windows Terminal の字体で幅広に描かれ、すぐ後ろの 1 マスにはみ出すので、2 マスあける
const LEAD: usize = 3;

fn show(c: char) -> char {
    if c == '\n' { '↵' } else { c }
}

/// 文を幅 w で折り返したとき：(行の数, カーソルの行, カーソルの列)
fn layout(buf: &[char], pos: usize, w: usize) -> (usize, usize, usize) {
    let (mut row, mut col) = (0, LEAD);
    let mut cur = (0, LEAD);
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

/// 行の後ろの余りを消す印をつける（行がちょうど幅いっぱいのときは、最後の字を消してしまうのでつけない）
fn ended(line: &str, w: usize) -> String {
    let c = term::cols(&strip(line));
    if c > 0 && c % w == 0 { line.to_string() } else { format!("{line}\x1b[K") }
}

/// 色の印を取りのぞく
fn strip(s: &str) -> String {
    let mut out = String::new();
    let mut esc = false;
    for c in s.chars() {
        if esc {
            if c.is_ascii_alphabetic() {
                esc = false;
            }
        } else if c == '\x1b' {
            esc = true;
        } else {
            out.push(c);
        }
    }
    out
}

fn write(s: &str) {
    let mut e = std::io::stderr().lock();
    let _ = e.write_all(s.as_bytes());
    let _ = e.flush();
}

#[cfg(test)]
mod tests {
    use super::{layout, split_rows, strip};

    #[test]
    fn splits_rows_and_keeps_color() {
        assert_eq!(split_rows("abcdef", 4), vec!["abcd\x1b[0m".to_string(), "ef".to_string()]);
        // 色は次の行にも引き継ぐ
        let r = split_rows("\x1b[1mabcdef\x1b[0m", 4);
        assert_eq!(r[1], "\x1b[1mef\x1b[0m");
        // 全角ははみ出す前に折り返す
        assert_eq!(split_rows("abcあ", 4).len(), 2);
        assert_eq!(split_rows("", 4), vec![String::new()]);
    }

    #[test]
    fn wraps_and_places_cursor() {
        let b: Vec<char> = "abcd".chars().collect();
        assert_eq!(layout(&b, 4, 10), (1, 0, 7));
        assert_eq!(layout(&b, 0, 10), (1, 0, 3));
        // ちょうど埋まると、次の行が要る
        let b: Vec<char> = "abcdefg".chars().collect();
        assert_eq!(layout(&b, 7, 10), (2, 1, 0));
        // 全角は行をはみ出す前に折り返す
        let b: Vec<char> = "abcdefあ".chars().collect();
        assert_eq!(layout(&b, 7, 10), (2, 1, 2));
    }

    #[test]
    fn strips_color() {
        assert_eq!(strip("\x1b[38;2;1;2;3mab\x1b[0mc"), "abc");
    }
}
