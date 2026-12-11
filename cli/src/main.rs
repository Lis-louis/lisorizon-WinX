//! lisorizon：端末から、PC を守りながら AI を使う（lisorizon-winX の CLI）。
//! AI はアプリの API を通して動くので、保護・メモリの上限・順番待ちがそのまま効く

/// 1 行書く（会話の画面を出しているあいだは、入力欄の上に流す）
macro_rules! outln {
    ($($t:tt)*) => {
        $crate::term::out(&(format!($($t)*) + "\n"))
    };
}

mod connection;
mod screen;
mod session;
mod term;

use lisorizon_core::client::APIClient;
use lisorizon_core::config::{self, paths, AppConfig, ApprovalMode};
use lisorizon_core::conversation::{attachments, Conversation, ConversationMode, ConversationStore, MemoryStore, StoredMessage};
use lisorizon_core::error::APIError;
use serde_json::{json, Value};
use session::Session;
use std::path::PathBuf;

#[allow(non_snake_case)]
pub fn L(ja: &str, en: &str) -> String {
    lisorizon_core::lang::say(ja, en)
}

#[derive(Debug)]
pub struct CLIError {
    pub message: String,
    pub code: i32,
}
impl CLIError {
    pub fn new(m: impl Into<String>) -> Self {
        CLIError { message: m.into(), code: 1 }
    }
    pub fn usage(m: impl Into<String>) -> Self {
        CLIError { message: m.into(), code: 2 }
    }
}
impl From<anyhow::Error> for CLIError {
    fn from(e: anyhow::Error) -> Self {
        CLIError::new(e.downcast_ref::<APIError>().map(|a| a.message.clone()).unwrap_or_else(|| format!("{e:#}")))
    }
}
impl From<config::ConfigError> for CLIError {
    fn from(e: config::ConfigError) -> Self {
        CLIError::usage(e.to_string())
    }
}
impl From<std::io::Error> for CLIError {
    fn from(e: std::io::Error) -> Self {
        CLIError::new(e.to_string())
    }
}

type R<T = ()> = Result<T, CLIError>;

/// 引数の読み取り
#[derive(Default, Debug, Clone)]
struct Options {
    command: String,
    rest: Vec<String>,
    model: Option<String>,
    profile: Option<String>,
    approval: Option<ApprovalMode>,
    tools: Option<bool>,
    work: bool,
    json: bool,
    dir: Option<String>,
}

const COMMANDS: &[&str] = &["chat", "agent", "exec", "resume", "history", "models", "status", "serve", "config", "memory", "help", "version"];

impl Options {
    fn parse(args: &[String]) -> R<Options> {
        let mut o = Options::default();
        let mut words = vec![];
        let mut i = 0;
        let value = |i: &mut usize, flag: &str| -> R<String> {
            *i += 1;
            args.get(*i).cloned().ok_or_else(|| CLIError::usage(L(&format!("{flag} のあとに値がいります。"), &format!("{flag} needs a value."))))
        };
        while i < args.len() {
            let a = args[i].as_str();
            match a {
                "-m" | "--model" => o.model = Some(value(&mut i, a)?),
                "-p" | "--profile" => o.profile = Some(value(&mut i, a)?),
                "-a" | "--approval" => {
                    let v = value(&mut i, a)?;
                    o.approval = Some(ApprovalMode::parse(&v).ok_or_else(|| CLIError::usage(L("--approval は ask・auto-edit・full-auto のどれかです。", "--approval must be ask, auto-edit or full-auto.")))?);
                }
                "--full-auto" => o.approval = Some(ApprovalMode::FullAuto),
                "--no-tools" => o.tools = Some(false),
                "--tools" => o.tools = Some(true),
                "-w" | "--work" => o.work = true,
                "--json" => o.json = true,
                "-C" | "--cd" => o.dir = Some(value(&mut i, a)?),
                "--" => {
                    words.extend(args[i + 1..].iter().cloned());
                    break;
                }
                _ => words.push(a.to_string()),
            }
            i += 1;
        }
        match words.first().map(String::as_str) {
            Some(first) if COMMANDS.contains(&first) => {
                o.command = first.to_string();
                o.rest = words[1..].to_vec();
            }
            Some("--help" | "-h") => o.command = "help".into(),
            Some("--version" | "-v") => o.command = "version".into(),
            None => o.command = "chat".into(),
            Some(_) => {
                o.command = "exec".into();
                o.rest = words;
            }
        }
        Ok(o)
    }
}

fn main() {
    term::setup();
    if let Some(c) = config::file::load() {
        lisorizon_core::lang::set(&c.cli.language);
    }
    let args: Vec<String> = std::env::args().skip(1).collect();
    let rt = tokio::runtime::Runtime::new().expect("runtime");
    let code = rt.block_on(async {
        // Ctrl-C：生成中なら止める。入力を待っているときは終わる
        tokio::spawn(async {
            loop {
                if tokio::signal::ctrl_c().await.is_err() {
                    return;
                }
                if session::GENERATING.load(std::sync::atomic::Ordering::SeqCst) {
                    if let Some(s) = session::STOP.get() {
                        s.notify_one();
                    }
                } else {
                    term::out("\n");
                    std::process::exit(130);
                }
            }
        });
        let result = match Options::parse(&args) {
            Ok(o) => run(o).await,
            Err(e) => Err(e),
        };
        match result {
            Ok(()) => 0,
            Err(e) => {
                term::err(&format!("{}{}", term::red(&L("エラー：", "error: ")), e.message));
                e.code
            }
        }
    });
    std::process::exit(code);
}

/// 設定に、プロファイルと引数を重ねる
fn config(o: &Options) -> R<AppConfig> {
    let mut c = config::file::load().unwrap_or_default();
    if let Some(name) = &o.profile {
        let p = c.profiles.get(name).cloned().ok_or_else(|| CLIError::usage(L(&format!("プロファイル「{name}」がありません。"), &format!("No profile named {name}."))))?;
        if let Some(t) = p.temperature {
            c.chat.temperature = t;
        }
        if let Some(a) = p.approval {
            c.agent.approval = a;
        }
        if let Some(i) = p.instructions {
            c.chat.instructions = i;
        }
        if let Some(t) = p.tools {
            c.agent.tools = t;
        }
        if let Some(m) = p.model {
            c.chat.model = Some(m);
        }
    }
    if let Some(a) = o.approval {
        c.agent.approval = a;
    }
    if let Some(t) = o.tools {
        c.agent.tools = t;
    }
    Ok(c.normalized())
}

async fn run(o: Options) -> R {
    match o.command.as_str() {
        "help" => outln!("{}", help()),
        "version" => outln!("lisorizon {}", env!("CARGO_PKG_VERSION")),
        "chat" => chat(&o, if o.work { ConversationMode::Work } else { ConversationMode::Chat }, None).await?,
        "agent" => chat(&o, ConversationMode::Work, None).await?,
        "exec" => exec(&o).await?,
        "resume" => resume(&o).await?,
        "history" => history(&o.rest.join(" ")),
        "models" => models(&o).await?,
        "status" => status(&o).await?,
        "serve" => serve().await?,
        "config" => config_command(&o)?,
        "memory" => memory_command(&o.rest)?,
        _ => return Err(CLIError::usage(help())),
    }
    Ok(())
}

fn home_dir() -> Option<PathBuf> {
    std::env::var_os("USERPROFILE").map(PathBuf::from)
}

/// 作業フォルダ：指定かいまのフォルダ。家のフォルダ全体やドライブの根元は使わない
fn workspace(o: &Options) -> R<String> {
    let raw = o.dir.clone().map(PathBuf::from).unwrap_or_else(|| std::env::current_dir().unwrap_or_default());
    let Ok(path) = std::fs::canonicalize(&raw) else {
        return Err(CLIError::usage(L(&format!("フォルダがありません：{}", raw.display()), &format!("No such folder: {}", raw.display()))));
    };
    if !path.is_dir() {
        return Err(CLIError::usage(L(&format!("フォルダがありません：{}", raw.display()), &format!("No such folder: {}", raw.display()))));
    }
    let path = PathBuf::from(path.to_string_lossy().trim_start_matches(r"\\?\"));
    let is_home = home_dir().and_then(|h| std::fs::canonicalize(h).ok()).map(|h| PathBuf::from(h.to_string_lossy().trim_start_matches(r"\\?\")) == path).unwrap_or(false);
    if is_home || path.parent().is_none() {
        return Err(CLIError::usage(L(
            "家のフォルダ全体やドライブの根元は作業フォルダにできません。プロジェクトのフォルダに移ってから使ってください。",
            "Your whole home folder or a drive root can't be the work folder. cd into a project folder first.",
        )));
    }
    Ok(path.display().to_string())
}

fn tilde(p: &str) -> String {
    match home_dir() {
        Some(h) if p.to_lowercase().starts_with(&h.display().to_string().to_lowercase()) => format!("~{}", &p[h.display().to_string().len()..]),
        _ => p.to_string(),
    }
}

// MARK: 会話

async fn chat(o: &Options, mode: ConversationMode, existing: Option<Conversation>) -> R {
    let cfg = config(o)?;
    let client = connection::connect(&cfg, cfg.cli.launch_app).await?;
    let resumed = existing.is_some();
    let mut conv = existing.unwrap_or_else(|| Conversation::new(mode, None, None));
    if !resumed && mode == ConversationMode::Work {
        conv.workspace = Some(workspace(o)?);
    }
    let profile_model = o.profile.as_ref().and_then(|p| cfg.profiles.get(p)).and_then(|p| p.model.clone());
    let wanted = o.model.clone().or(if resumed { conv.model.clone() } else { profile_model });
    conv.model = Some(connection::model(&client, wanted).await?);
    if o.tools.is_some() {
        conv.tools = o.tools;
    }
    if o.approval.is_some() {
        conv.approval = o.approval;
    }
    let mut s = Session::new(cfg, client, conv, true, false);
    // 端末でなければ（パイプなど）、ふつうに 1 行ずつ読む
    if !term::color() || !term::interactive() {
        banner(&s);
        return plain_loop(o, &mut s).await;
    }
    let mut rx = screen::start(view(&s));
    banner(&s);
    let r = screen_loop(o, &mut s, &mut rx).await;
    screen::stop();
    r
}

fn view(s: &Session) -> screen::View {
    screen::View {
        work: s.conversation.mode == ConversationMode::Work,
        approval: s.conversation.approval.unwrap_or(s.config.agent.approval).as_str().to_string(),
    }
}

/// 入力欄をいつも下に出しておく会話（Claude Code と同じ動き）
async fn screen_loop(o: &Options, s: &mut Session, rx: &mut tokio::sync::mpsc::UnboundedReceiver<screen::Action>) -> R {
    let mut first = (!o.rest.is_empty()).then(|| o.rest.join(" "));
    loop {
        screen::set_view(view(s));
        let action = match first.take().or_else(screen::pop_queued) {
            Some(t) => screen::Action::Submit(t),
            None => match rx.recv().await {
                Some(a) => a,
                None => return Ok(()),
            },
        };
        match action {
            screen::Action::Quit => return Ok(()),
            screen::Action::Toggle => {
                toggle_mode(o, s);
                // 切り替えられなかったときも、画面の表示を本当のモードに戻す
                screen::set_view(view(s));
            }
            screen::Action::Submit(text) => {
                screen::echo(&text);
                if text.starts_with('/') {
                    if slash(&text, s).await? {
                        return Ok(());
                    }
                } else {
                    let t0 = std::time::Instant::now();
                    let stopped = send(s, StoredMessage::new("user", text)).await;
                    if !stopped {
                        screen::done(t0);
                    }
                }
            }
        }
    }
}

/// 端末でないとき：「♪」を出して 1 行ずつ読む
async fn plain_loop(o: &Options, s: &mut Session) -> R {
    if !o.rest.is_empty() {
        send(s, StoredMessage::new("user", o.rest.join(" "))).await;
    }
    loop {
        term::out(if s.conversation.mode == ConversationMode::Work { "work ♪  " } else { "♪  " });
        let Some(line) = tokio::task::spawn_blocking(term::read_line).await.ok().flatten() else {
            return Ok(());
        };
        let text = line.trim().to_string();
        if text.is_empty() {
            continue;
        }
        if text.starts_with('/') {
            if slash(&text, s).await? {
                return Ok(());
            }
        } else {
            send(s, StoredMessage::new("user", text)).await;
        }
    }
}

/// shift+tab：会話モードと作業モードを入れかえる
fn toggle_mode(o: &Options, s: &mut Session) {
    let c = &mut s.conversation;
    if c.mode == ConversationMode::Work {
        c.mode = ConversationMode::Chat;
        return;
    }
    if c.workspace.is_none() {
        match workspace(o) {
            Ok(w) => c.workspace = Some(w),
            Err(e) => {
                term::note(&e.message);
                return;
            }
        }
    }
    c.mode = ConversationMode::Work;
    term::note(&(L("作業フォルダ：", "work folder: ") + &tilde(c.workspace.as_deref().unwrap_or(""))));
}

/// 送って答えを待つ。止めたら true
async fn send(s: &mut Session, m: StoredMessage) -> bool {
    suggest_model(s, &m).await;
    match s.send(m).await {
        Ok(stopped) => stopped,
        Err(e) => {
            term::err(&format!("{}{}", term::red(&L("エラー：", "error: ")), CLIError::from(e).message));
            false
        }
    }
}

/// 頼みに合うモデルがほかにあれば、送る前に切り替えるか選んでもらう
async fn suggest_model(s: &mut Session, m: &StoredMessage) {
    use lisorizon_core::conversation::AttachmentKind;
    use lisorizon_core::recommend::{self, Installed};
    if !s.config.cli.suggest_model || s.suggest_off || !screen::active() {
        return;
    }
    let work = s.conversation.mode == ConversationMode::Work;
    let has_image = m.attachments.iter().any(|a| a.kind == AttachmentKind::Image);
    let Some(need) = recommend::need(&m.text, work, has_image) else { return };
    let Ok(st) = s.client.get("/api/v1/status").await else { return };
    let models: Vec<Installed> = st["models"].as_array().map(|a| a.iter().filter_map(Installed::from_status).collect()).unwrap_or_default();
    let current = s.conversation.model.clone().unwrap_or_default();
    let Some((pick, why)) = recommend::suggest(need, work, &current, &models) else { return };
    if s.declined_models.contains(&pick) {
        return;
    }
    term::out(&format!(
        "{}  {}\n   {}\n   {}\n",
        term::sky("◆"),
        term::bold(&term::white(&L(&format!("この頼みには {pick} のほうがよいと思います"), &format!("{pick} would suit this request better")))),
        term::gray(&why),
        term::gray(&L(&format!("いま：{current} · 切り替えますか？"), &format!("now: {current} · switch?"))),
    ));
    let options = vec![
        L(&format!("はい、{pick} に切り替えて送る"), &format!("Yes, switch to {pick} and send")),
        L(&format!("いいえ、{current} のまま送る"), &format!("No, send with {current}")),
        L("この会話ではもう聞かない", "Don't ask again in this conversation"),
    ];
    match screen::choose(options).await {
        Some(0) => {
            s.conversation.model = Some(pick.clone());
            term::note(&(L("モデル：", "model: ") + &pick));
        }
        Some(2) => s.suggest_off = true,
        _ => {
            s.declined_models.insert(pick);
        }
    }
    term::out("\n");
}

/// ドット絵の鈴（上下 2 マスを 1 文字にする）。. = 空き、A = 青、W = 光、L = 薄い青
const BELL: [&str; 8] = [".....AA.....", "...AAAAAA...", "..AAAAAAAA..", "..AAWAAAAA..", "..AAAAAAAA..", ".AAAAAAAAAA.", "AAAAAAAAAAAA", ".....LL....."];

fn bell_lines() -> Vec<String> {
    let rgb = |c: u8| -> Option<(u8, u8, u8)> {
        match c {
            b'A' => Some((77, 159, 255)),
            b'W' => Some((255, 255, 255)),
            b'L' => Some((185, 218, 255)),
            _ => None,
        }
    };
    (0..4)
        .map(|r| {
            let (top, bot) = (BELL[r * 2].as_bytes(), BELL[r * 2 + 1].as_bytes());
            let mut line = String::new();
            for i in 0..top.len() {
                let (t, b) = (rgb(top[i]), rgb(bot[i]));
                if !term::color() {
                    line.push(match (t, b) { (None, None) => ' ', (Some(_), None) => '▀', (None, Some(_)) => '▄', _ => '█' });
                    continue;
                }
                line += &match (t, b) {
                    (None, None) => " ".to_string(),
                    (Some(t), None) => format!("\x1b[38;2;{};{};{}m▀\x1b[0m", t.0, t.1, t.2),
                    (None, Some(b)) => format!("\x1b[38;2;{};{};{}m▄\x1b[0m", b.0, b.1, b.2),
                    (Some(t), Some(b)) if t == b => format!("\x1b[38;2;{};{};{}m█\x1b[0m", t.0, t.1, t.2),
                    (Some(t), Some(b)) => format!("\x1b[38;2;{};{};{};48;2;{};{};{}m▀\x1b[0m", t.0, t.1, t.2, b.0, b.1, b.2),
                };
            }
            line
        })
        .collect()
}

fn banner(s: &Session) {
    let c = &s.conversation;
    let ver = env!("CARGO_PKG_VERSION");
    let sep = term::gray(" · ");
    let mode = if c.mode == ConversationMode::Work { L("作業モード", "work mode") } else { L("会話モード", "chat mode") };
    // いまのフォルダは、本当の大文字・小文字で（作業フォルダの表示とそろえる）
    let here = std::env::current_dir().ok().map(|d| std::fs::canonicalize(&d).unwrap_or(d).display().to_string().trim_start_matches(r"\\?\").to_string());
    let folder = c.workspace.clone().or(here).unwrap_or_default();
    let info = [
        String::new(),
        format!("{} {}  {}", term::bold(&term::white("lisorizon")), term::gray(&format!("v{ver}")), term::pale("りぞりぞん")),
        format!("{}{sep}{}", term::sky(&c.model.clone().unwrap_or_else(|| "?".into())), term::white(&mode)),
        term::gray(&tilde(&folder)),
    ];
    term::err("");
    for (b, i) in bell_lines().iter().zip(info.iter()) {
        term::err(&format!("  {b}   {i}"));
    }
    term::err("");
}

/// スラッシュコマンド。終わるなら true
async fn slash(text: &str, s: &mut Session) -> R<bool> {
    let (cmd, arg) = match text.split_once(' ') {
        Some((c, a)) => (c, a.trim()),
        None => (text, ""),
    };
    match cmd {
        "/quit" | "/exit" | "/q" => return Ok(true),
        "/help" => outln!("{}", align_help(&slash_help())),
        "/new" => {
            let c = &s.conversation;
            s.conversation = Conversation::new(c.mode, c.model.clone(), c.workspace.clone());
            s.allowed.clear();
            term::note(&L("新しい会話にしました。", "Started a new conversation."));
        }
        "/model" => {
            if arg.is_empty() {
                term::note(&s.conversation.model.clone().unwrap_or_else(|| "?".into()));
            } else {
                s.conversation.model = Some(arg.to_string());
                term::note(&(L("モデル：", "model: ") + arg));
            }
        }
        "/models" => list_models(&s.client, false).await?,
        "/approval" => match ApprovalMode::parse(arg) {
            Some(m) => {
                s.conversation.approval = Some(m);
                term::note(&(L("許す範囲：", "approval: ") + m.as_str()));
            }
            None => term::note("ask | auto-edit | full-auto"),
        },
        "/lang" => match arg {
            "ja" | "en" | "auto" => {
                lisorizon_core::lang::set(arg);
                s.config.cli.language = arg.to_string();
                let mut c = config::file::load().unwrap_or_default();
                c.cli.language = arg.to_string();
                if let Err(e) = config::file::save(&c) {
                    term::err(&e.to_string());
                }
                term::note(&match arg {
                    "ja" => "日本語にしました。".to_string(),
                    "en" => "Switched to English.".to_string(),
                    _ => L("Windows の言語に合わせます。", "Following the Windows language."),
                });
            }
            _ => term::note(&L("/lang ja（日本語）・/lang en（英語）・/lang auto（Windows に合わせる）", "/lang ja (Japanese) · /lang en (English) · /lang auto (follow Windows)")),
        },
        "/suggest" => match arg {
            "on" | "off" => {
                let on = arg == "on";
                s.config.cli.suggest_model = on;
                s.suggest_off = false;
                let mut c = config::file::load().unwrap_or_default();
                c.cli.suggest_model = on;
                if let Err(e) = config::file::save(&c) {
                    term::err(&e.to_string());
                }
                term::note(&if on { L("頼みに合うモデルをすすめます。", "Will suggest a better-suited model.") } else { L("モデルをすすめるのをやめました。", "Stopped suggesting models.") });
            }
            _ => term::note(&L("/suggest on（モデルをすすめる）・/suggest off（すすめない）", "/suggest on · /suggest off")),
        },
        "/tools" => {
            s.conversation.tools = Some(arg != "off");
            term::note(&(L("道具：", "tools: ") + if arg == "off" { "off" } else { "on" }));
        }
        "/compact" => {
            if let Err(e) = s.compact().await {
                term::err(&CLIError::from(e).message);
            }
        }
        "/review" => {
            let (ConversationMode::Work, Some(w)) = (s.conversation.mode, s.conversation.workspace.clone()) else {
                term::note(&L("/review は作業モード（lisorizon agent）で使えます。", "/review works in work mode (lisorizon agent)."));
                return Ok(false);
            };
            let m = lisorizon_core::tools::command::review_message(std::path::Path::new(&w), arg).await;
            send(s, m).await;
        }
        "/status" => status(&Options::default()).await?,
        "/history" => history(arg),
        "/resume" => match ConversationStore::new(paths::conversations()).find(arg) {
            Some(c) => {
                term::note(&(L("再開：", "resumed: ") + &c.title));
                s.conversation = c;
                s.allowed.clear();
            }
            None => term::note(&L("見つかりません。/history で一覧を見てください。", "Not found. See /history.")),
        },
        "/memory" => memory_command(&arg.split_whitespace().map(String::from).collect::<Vec<_>>())?,
        "/attach" => {
            let a = attachments::load(std::path::Path::new(arg)).map_err(CLIError::new)?;
            let q = if screen::active() {
                screen::ask(L("この添付について聞くこと（Enter で送る）", "What to ask about it (Enter to send)")).await
            } else {
                tokio::task::spawn_blocking(|| term::ask(&L("この添付について聞くこと：", "What to ask about it:"))).await.ok().flatten()
            };
            if let Some(q) = q {
                send(s, StoredMessage::user(q, vec![a])).await;
            }
        }
        "/undo" => s.undo(),
        "/export" => {
            let path = if arg.is_empty() { format!("{}.md", s.conversation.id.simple()) } else { arg.to_string() };
            match std::fs::write(&path, s.conversation.to_markdown()) {
                Ok(()) => term::note(&(L("書き出しました：", "exported: ") + &path)),
                Err(e) => term::err(&e.to_string()),
            }
        }
        "/skills" => {
            let list = s.context().skills;
            if list.is_empty() {
                term::note(&L("スキルはまだありません。アプリの設定の「エージェント」で足せます。", "No skills yet. Add them in the app's Agent settings."));
            }
            for k in list {
                outln!("/{:<18} {}", k.name, k.description);
            }
        }
        _ => {
            // 「/スキルの名前 頼み」
            if lisorizon_core::skills::invoked(text, &s.context().skills).is_some() {
                send(s, StoredMessage::new("user", text)).await;
            } else {
                term::note(&L("知らないコマンドです。/help を見てください。", "Unknown command. See /help."));
            }
        }
    }
    Ok(false)
}

/// 1 回だけ頼む（標準入力からも読める）
async fn exec(o: &Options) -> R {
    use std::io::Read;
    let cfg = config(o)?;
    let mut prompt = o.rest.join(" ");
    if prompt == "-" || (prompt.is_empty() && !term::interactive()) {
        prompt.clear();
        std::io::stdin().read_to_string(&mut prompt)?;
    } else if !term::interactive() {
        // パイプで渡された文は、頼みに添える
        let mut piped = String::new();
        let _ = std::io::stdin().read_to_string(&mut piped);
        if !piped.is_empty() {
            prompt += &format!("\n\n```\n{piped}\n```");
        }
    }
    if prompt.trim().is_empty() {
        return Err(CLIError::usage(L("頼むことを書いてください。", "Write what to ask.")));
    }
    let client = connection::connect(&cfg, cfg.cli.launch_app).await?;
    let mut conv = Conversation::new(if o.work { ConversationMode::Work } else { ConversationMode::Chat }, None, None);
    if o.work {
        conv.workspace = Some(workspace(o)?);
    }
    let profile_model = o.profile.as_ref().and_then(|p| cfg.profiles.get(p)).and_then(|p| p.model.clone());
    conv.model = Some(connection::model(&client, o.model.clone().or(profile_model)).await?);
    if o.tools.is_some() {
        conv.tools = o.tools;
    }
    let mut s = Session::new(cfg, client, conv, term::has_tty(), o.json);
    let _ = s.send(StoredMessage::new("user", prompt)).await?;
    let answer = s.conversation.messages.iter().rev().find(|m| m.role == "assistant" && !m.text.is_empty()).map(|m| m.text.clone()).unwrap_or_default();
    if o.json {
        let uses: Vec<Value> = s
            .conversation
            .messages
            .iter()
            .filter_map(|m| m.tool_use.as_ref().map(|u| json!({"tool": m.tool_name, "summary": u.summary, "status": u.status})))
            .collect();
        outln!("{}", json!({"conversation": s.conversation.id, "model": s.conversation.model, "text": answer, "tools": uses}));
    } else if term::color() || !answer.ends_with('\n') {
        term::out("\n");
    }
    Ok(())
}

async fn resume(o: &Options) -> R {
    let Some(id) = o.rest.first() else {
        history("");
        term::note(&L("lisorizon resume <番号の頭> で再開します。", "Run lisorizon resume <id prefix> to resume."));
        return Ok(());
    };
    let c = ConversationStore::new(paths::conversations())
        .find(id)
        .ok_or_else(|| CLIError::usage(L(&format!("会話が見つからないか、ひとつに決まりません：{id}"), &format!("No single conversation matches: {id}"))))?;
    let shown: Vec<_> = c.messages.iter().filter(|m| !m.compacted && m.role != "tool" && !m.text.is_empty()).collect();
    for m in &shown[shown.len().saturating_sub(6)..] {
        term::err(&format!("{}{}", if m.role == "user" { term::bold("› ") } else { String::new() }, m.text.chars().take(500).collect::<String>()));
    }
    let mode = c.mode;
    // 番号は頼みではない（そのあとに書いた言葉だけを送る）
    let mut rest = o.clone();
    rest.rest.remove(0);
    chat(&rest, mode, Some(c)).await
}

fn history(query: &str) {
    let list = ConversationStore::new(paths::conversations()).list(query);
    if list.is_empty() {
        term::note(&L("保存した会話はありません。", "No saved conversations."));
        return;
    }
    for h in list.iter().take(50) {
        let when = h.updated.with_timezone(&chrono::Local).format("%Y-%m-%d %H:%M");
        let mode = if h.mode == ConversationMode::Work { "work" } else { "chat" };
        outln!("{}  {when}  {mode}  {}", &h.id.to_string()[..8], h.title);
    }
}

// MARK: モデル・様子

async fn models(o: &Options) -> R {
    let cfg = config(o)?;
    let client = connection::connect(&cfg, cfg.cli.launch_app).await?;
    let name = o.rest.get(1).cloned();
    match o.rest.first().map(String::as_str).unwrap_or("list") {
        "list" | "ls" => list_models(&client, o.json).await?,
        "load" => {
            let name = name.ok_or_else(|| CLIError::usage("lisorizon models load <name>"))?;
            term::note(&L("読み込んでいます…", "Loading…"));
            client.post("/api/v1/models/load", json!({"model": name})).await?;
            term::note(&(L("読み込みました：", "Loaded: ") + &name));
        }
        "unload" => {
            client.post("/api/v1/models/unload", name.map(|n| json!({"model": n})).unwrap_or(json!({}))).await?;
            term::note(&L("降ろしました。", "Unloaded."));
        }
        "pull" | "download" => {
            let name = name.ok_or_else(|| CLIError::usage("lisorizon models pull <author/name[:QUANT]>"))?;
            client.post("/api/v1/models/pull", json!({"model": name})).await?;
            loop {
                tokio::time::sleep(std::time::Duration::from_secs(1)).await;
                let d = client.get("/api/v1/status").await?["download"].clone();
                if let Some(e) = d["error"].as_str() {
                    term::out("\n");
                    return Err(CLIError::new(e));
                }
                if let Some(p) = d["progress"].as_f64() {
                    term::out(&format!("\r{}{}%   ", L("ダウンロード中 ", "Downloading "), (p * 100.0) as i64));
                }
                if d["done"] == json!(true) || d.is_null() {
                    term::out("\n");
                    break;
                }
            }
            term::note(&L("できました。lisorizon models load で読み込めます。", "Done. Load it with lisorizon models load."));
        }
        _ => return Err(CLIError::usage("lisorizon models [list|load <name>|unload [name]|pull <author/name[:QUANT]>]")),
    }
    Ok(())
}

async fn list_models(client: &APIClient, json_out: bool) -> R {
    let s = client.get("/api/v1/status").await?;
    if json_out {
        outln!("{}", serde_json::to_string_pretty(&s).unwrap_or_default());
        return Ok(());
    }
    let models = s["models"].as_array().cloned().unwrap_or_default();
    if models.is_empty() {
        term::note(&L("モデルがありません。lisorizon models pull ggml-org/gemma-4-E2B-it-GGUF などで取れます。", "No models. Try lisorizon models pull ggml-org/gemma-4-E2B-it-GGUF."));
        return Ok(());
    }
    for m in models {
        let mark = if m["state"].as_str() == Some("not_loaded") { "  ".to_string() } else { term::green("● ") };
        let size = m["size_gb"].as_f64().map(|g| format!("{g:5.1} GB")).unwrap_or_default();
        let ctx = match (m["context"]["chat"].as_u64(), m["context"]["work"].as_u64()) {
            (Some(c), Some(w)) => term::dim(&format!("  ctx {}k/{}k", c / 1024, w / 1024)),
            _ => String::new(),
        };
        let fits = if m["fits"] == json!(false) { term::yellow(&L("  大きすぎ", "  too large")) } else { String::new() };
        outln!("{mark}{}  {}{ctx}{fits}", m["id"].as_str().unwrap_or(""), term::dim(&size));
    }
    Ok(())
}

async fn status(o: &Options) -> R {
    let cfg = config(o)?;
    let client = connection::connect(&cfg, false).await?;
    let s = client.get("/api/v1/status").await?;
    if o.json {
        outln!("{}", serde_json::to_string_pretty(&s).unwrap_or_default());
        return Ok(());
    }
    let p = &s["protection"];
    let label = match p["state"].as_str() {
        Some("paused") => term::red(&L("停止中", "paused")),
        Some("slowed") => term::yellow(&L("速さを落としています", "slowed")),
        _ => term::green(&L("全速", "full speed")),
    };
    let mut line = L("保護：", "Protection: ") + &label;
    if let Some(sp) = p["speed"].as_f64() {
        line += &format!(" ({}%)", (sp * 100.0).round() as i64);
    }
    if let Some(c) = p["chip_c"].as_f64() {
        line += &format!("{}{}℃", L("  チップ ", "  chip "), c as i64);
    }
    if let Some(w) = p["swap_gb"].as_f64() {
        line += &format!("{}{w:.1} GB", L("  スワップ ", "  swap "));
    }
    outln!("{line}");
    if let Some(r) = p["reasons"].as_array().filter(|r| !r.is_empty()) {
        outln!("{}", term::dim(&format!("  {}", r.iter().filter_map(Value::as_str).collect::<Vec<_>>().join(", "))));
    }
    if let Some(models) = s["models"].as_array() {
        let loaded: Vec<&str> = models.iter().filter(|m| m["state"].as_str() != Some("not_loaded")).filter_map(|m| m["id"].as_str()).collect();
        outln!("{}{}", L("読み込み済み：", "Loaded: "), if loaded.is_empty() { "-".to_string() } else { loaded.join(", ") });
    }
    if let Some(w) = s["waiting"].as_u64().filter(|w| *w > 0) {
        outln!("{}{w}", L("順番待ち：", "Waiting: "));
    }
    outln!("API: {}/v1  (lisorizon-winX {})", client.base(), s["version"].as_str().unwrap_or("?"));
    Ok(())
}

async fn serve() -> R {
    let cfg = config::file::load().unwrap_or_default();
    let client = connection::connect(&cfg, true).await?;
    outln!("{}{}/v1", L("API が動いています：", "API is running: "), client.base());
    Ok(())
}

// MARK: 設定

fn config_command(o: &Options) -> R {
    let mut c = config::file::load().unwrap_or_default();
    match o.rest.first().map(String::as_str).unwrap_or("list") {
        "list" | "show" => outln!("{}", serde_json::to_string_pretty(&config::file::get(&c, "")?).unwrap_or_default()),
        "path" => outln!("{}", paths::config().display()),
        "get" => {
            let [_, key] = o.rest.as_slice() else { return Err(CLIError::usage("lisorizon config get <key>")) };
            let v = config::file::get(&c, key)?;
            outln!("{}", v.as_str().map(String::from).unwrap_or_else(|| serde_json::to_string_pretty(&v).unwrap_or_default()));
        }
        "set" => {
            if o.rest.len() < 3 {
                return Err(CLIError::usage("lisorizon config set <key> <value>"));
            }
            c = config::file::set(&c, &o.rest[1], &o.rest[2..].join(" "))?;
            config::file::save(&c)?;
            let v = config::file::get(&c, &o.rest[1])?;
            term::note(&format!("{} = {}", o.rest[1], v.as_str().map(String::from).unwrap_or_else(|| v.to_string())));
        }
        "reset" => {
            let sections: Vec<String> = match o.rest.get(1) {
                Some(s) => vec![s.clone()],
                None => AppConfig::SECTIONS.iter().map(|s| s.to_string()).collect(),
            };
            for s in &sections {
                if !AppConfig::SECTIONS.contains(&s.as_str()) {
                    return Err(CLIError::usage(L("項目のまとまりは：", "Sections: ") + &AppConfig::SECTIONS.join(", ")));
                }
                c.reset(s);
            }
            config::file::save(&c)?;
            term::note(&(L("おすすめの設定に戻しました：", "Restored recommended settings: ") + &sections.join(", ")));
        }
        "edit" => {
            if config::file::load().is_none() {
                config::file::save(&c)?;
            }
            let editor = std::env::var("EDITOR").unwrap_or_else(|_| "notepad".into());
            std::process::Command::new("cmd").args(["/d", "/c", &editor]).arg(paths::config()).status()?;
            if config::file::load().is_none() {
                return Err(CLIError::new(L("設定のファイルが読めません。書き方を確かめてください。", "The settings file can't be read. Check its syntax.")));
            }
        }
        _ => return Err(CLIError::usage("lisorizon config [list|get <key>|set <key> <value>|reset [section]|path|edit]")),
    }
    Ok(())
}

fn memory_command(rest: &[String]) -> R {
    let m = MemoryStore::new(paths::memory());
    match rest.first().map(String::as_str).unwrap_or("list") {
        "list" => {
            let items = m.items();
            if items.is_empty() {
                term::note(&L("覚えていることはありません。", "Nothing saved."));
            }
            for i in items {
                outln!("{}  {}", &i.id.to_string()[..8], i.text);
            }
        }
        "add" => m.add(&rest[1..].join(" "))?,
        "forget" | "rm" => {
            let p = rest.get(1).map(|s| s.to_lowercase()).ok_or_else(|| CLIError::usage("lisorizon memory forget <id>"))?;
            let i = m.items().into_iter().find(|i| i.id.to_string().starts_with(&p)).ok_or_else(|| CLIError::usage("lisorizon memory forget <id>"))?;
            m.remove(&i.id)?;
        }
        "clear" => m.remove_all()?,
        _ => return Err(CLIError::usage("lisorizon memory [list|add <text>|forget <id>|clear]")),
    }
    Ok(())
}

// MARK: 説明

fn help() -> String {
    let path = paths::config().display().to_string();
    L(
        &format!(
            r#"lisorizon — PC を守りながら、この PC で AI を使う（lisorizon-winX の CLI）

使い方:
  lisorizon                        端末で会話する
  lisorizon "質問"                  1 回だけ聞く（exec と同じ）
  lisorizon agent                  いまのフォルダで作業する（ファイル・コマンド）
  lisorizon exec [--work] "頼み"    1 回だけ頼む。"-" で標準入力から読む
  lisorizon resume [id]            保存した会話を再開する（id なしで一覧）
  lisorizon history [言葉]          保存した会話の一覧
  lisorizon models [list|load 名前|unload [名前]|pull 作者/名前[:量子化]]
  lisorizon status                 保護とモデルの様子
  lisorizon serve                  アプリの API を始める（動いていなければ窓なしで起こす）
  lisorizon config [list|get|set|reset|path|edit]
  lisorizon memory [list|add|forget|clear]

オプション:
  -m, --model 名前                  使うモデル
  -p, --profile 名前                設定のプロファイル（config の profiles）
  -a, --approval ask|auto-edit|full-auto   許す範囲（--full-auto も同じ）
  -w, --work                       作業モード（exec・chat で）
  -C, --cd フォルダ                  作業フォルダ（初めはいまのフォルダ）
  --no-tools                       道具を使わない
  --json                           結果を JSON で出す（exec・models・status）

AI はアプリ（lisorizon-winX）の API を通して動くので、PC の保護・メモリの上限・順番待ちがそのまま効きます。
設定はアプリと同じファイル（{path}）です。"#
        ),
        &format!(
            r#"lisorizon — run AI on this PC while protecting it (the lisorizon-winX CLI)

Usage:
  lisorizon                        chat in the terminal
  lisorizon "question"             ask once (same as exec)
  lisorizon agent                  work in the current folder (files and commands)
  lisorizon exec [--work] "task"   run one request; "-" reads standard input
  lisorizon resume [id]            resume a saved conversation (lists them without an id)
  lisorizon history [words]        list saved conversations
  lisorizon models [list|load NAME|unload [NAME]|pull AUTHOR/NAME[:QUANT]]
  lisorizon status                 protection and model status
  lisorizon serve                  start the app's API (starts the app without a window if needed)
  lisorizon config [list|get|set|reset|path|edit]
  lisorizon memory [list|add|forget|clear]

Options:
  -m, --model NAME                 model to use
  -p, --profile NAME               settings profile (profiles in the config)
  -a, --approval ask|auto-edit|full-auto   what runs without asking (also --full-auto)
  -w, --work                       work mode (for exec and chat)
  -C, --cd DIR                     work folder (default: the current folder)
  --no-tools                       don't use tools
  --json                           print JSON (exec, models, status)

The AI runs through the app's API, so PC protection, memory limits and queueing all apply.
Settings are shared with the app ({path})."#
        ),
    )
}

/// 「コマンド  説明」の説明の頭を、表示の幅でそろえる（全角は 2 マス）
fn align_help(text: &str) -> String {
    text.lines()
        .map(|l| match l.split_once("  ") {
            Some((cmd, desc)) => format!("{cmd}{}{}", " ".repeat(20usize.saturating_sub(term::cols(cmd)).max(1)), desc.trim_start()),
            None => l.to_string(),
        })
        .collect::<Vec<_>>()
        .join("\n")
}

fn slash_help() -> String {
    L(
        "/new              新しい会話にする
/model [名前]      モデルを見る・変える
/models           モデルの一覧
/approval モード   許す範囲（ask・auto-edit・full-auto）
/tools on|off     道具を使う・使わない
/lang ja|en|auto  日本語・英語・Windows に合わせる
/suggest on|off    頼みに合うモデルをすすめる・すすめない
/attach ファイル    ファイルを添えて聞く
/review [注目点]   変更を点検してもらう（作業モード）
/compact          会話を要約して縮める
/history [言葉]    保存した会話の一覧
/resume id        会話を再開する
/memory           覚えていること
/skills           スキルの一覧（/名前 で使う）
/undo             最後の頼みでのファイルの変更を戻す
/export [ファイル]  会話を Markdown に書き出す
/status           保護とモデルの様子
/quit             終わる",
        "/new              start a new conversation
/model [NAME]     show or change the model
/models           list models
/approval MODE    what runs without asking (ask, auto-edit, full-auto)
/tools on|off     use tools or not
/lang ja|en|auto  Japanese, English, or follow Windows
/suggest on|off    Suggest a better-suited model, or not
/attach FILE      ask about a file
/review [FOCUS]   review the changes (work mode)
/compact          summarize and shorten the conversation
/history [WORDS]  list saved conversations
/resume ID        resume a conversation
/memory           saved memory
/skills           list skills (use one with /NAME)
/undo             undo file changes from the last request
/export [FILE]    export the conversation as Markdown
/status           protection and model status
/quit             quit",
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn p(a: &[&str]) -> Options {
        Options::parse(&a.iter().map(|s| s.to_string()).collect::<Vec<_>>()).unwrap()
    }

    #[test]
    fn parses_commands_and_flags() {
        assert_eq!(p(&[]).command, "chat");
        assert_eq!(p(&["agent"]).command, "agent");
        let o = p(&["-m", "gemma", "--full-auto", "what", "is", "this"]);
        assert_eq!(o.command, "exec");
        assert_eq!(o.rest, vec!["what", "is", "this"]);
        assert_eq!(o.model.as_deref(), Some("gemma"));
        assert_eq!(o.approval, Some(ApprovalMode::FullAuto));
        assert!(Options::parse(&["-a".into(), "maybe".into()]).is_err());
        assert!(Options::parse(&["-m".into()]).is_err());
    }
}
