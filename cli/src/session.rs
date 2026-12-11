//! 会話を進める（端末での 1 回分の頼みと、続けての会話）。許可は端末でたずねる

use crate::term;
use crate::L;
use async_trait::async_trait;
use lisorizon_core::agent::{AgentEvent, AgentHost, AgentRunner, AgentStatus, ApprovalDecision, ApprovalRequest, ModelClient, ToolContext, ToolRisk};
use lisorizon_core::client::APIClient;
use lisorizon_core::config::{paths, AppConfig};
use lisorizon_core::context::TaskKind;
use lisorizon_core::conversation::{Conversation, ConversationMode, ConversationStore, MemoryStore, StoredMessage, ToolStatus};
use lisorizon_core::tools::{self, mcp::MCPHub};
use parking_lot::Mutex;
use std::collections::HashSet;
use std::path::PathBuf;
use std::sync::Arc;
use tokio::sync::Notify;

#[derive(Default)]
struct Line {
    thinking: bool,
    wrote: bool,
    told_no_tty: bool,
    spinner: Option<term::Spinner>,
    md: Option<term::Markdown>,
    /// 返事の折り返し（続きの行も「❀  」の後ろにそろえる）
    wrap: Option<term::Wrap>,
}

pub struct CLIHost {
    show_thinking: bool,
    /// たずねられないとき（端末が無い）は断る
    interactive: bool,
    quiet: bool,
    line: Mutex<Line>,
}

/// 「書く：card.txt」を「書く(card.txt)」にする
fn tool_title(summary: &str) -> String {
    match summary.split_once('：').or_else(|| summary.split_once(": ")) {
        Some((verb, what)) if !what.trim().is_empty() => format!("{} {}{}{}", term::bold(&term::white(verb.trim())), term::gray("("), term::gray(&term::fit(what.trim(), 70)), term::gray(")")),
        _ => term::bold(&term::white(summary)),
    }
}

impl CLIHost {
    pub fn end_line(&self) {
        let mut l = self.line.lock();
        l.spinner = None;
        if let Some(mut md) = l.md.take() {
            let tail = md.finish();
            let tail = match l.wrap.as_mut() {
                Some(w) => w.feed(&tail),
                None => tail,
            };
            term::out(&tail);
        }
        l.wrap = None;
        if l.thinking || l.wrote {
            term::out("\n");
            l.thinking = false;
            l.wrote = false;
        }
    }

    fn spin(&self, label: String) {
        if self.quiet || !self.interactive {
            return;
        }
        let mut l = self.line.lock();
        if l.thinking || l.wrote {
            return;
        }
        l.spinner = None;
        l.spinner = term::Spinner::start(label);
    }
}

#[async_trait]
impl AgentHost for CLIHost {
    async fn approve(&self, r: ApprovalRequest) -> ApprovalDecision {
        if !self.interactive {
            let first = {
                let mut l = self.line.lock();
                !std::mem::replace(&mut l.told_no_tty, true)
            };
            if first {
                term::note(&L("（端末が無いので、許可のいる操作は断ります。--approval で許す範囲を広げられます）", "(no terminal: actions that need approval are denied; see --approval)"));
            }
            return ApprovalDecision::Deny;
        }
        self.end_line();
        let head = L("🔔  許可が必要です", "🔔  Permission needed");
        let what = term::fit(&r.summary, term::width().saturating_sub(8));
        term::err(&term::boxed(&[(head.clone(), term::bold(&term::white(&head))), (what.clone(), what)], term::accent));
        if let Some(d) = r.detail.as_deref().filter(|d| !d.is_empty()) {
            let lines: Vec<&str> = d.lines().collect();
            let shown = lines.iter().take(60).cloned().collect::<Vec<_>>().join("\n");
            let body = if d.starts_with("--- ") { term::diff(&shown) } else { term::gray(&shown) };
            term::err(&body.lines().map(|l| format!("  {l}")).collect::<Vec<_>>().join("\n"));
            if lines.len() > 60 {
                term::err(&term::gray(&format!("  … ({} more lines)", lines.len() - 60)));
            }
        }
        let memory = r.risk == ToolRisk::Memory;
        // 会話の画面では、入力欄のところで ↑↓ か数字で選ぶ
        if crate::screen::active() {
            let mut options = vec![L("はい", "Yes")];
            if !memory {
                options.push(L("はい、この会話ではもう聞かない", "Yes, and don't ask again in this session"));
            }
            options.push(L("いいえ", "No"));
            let n = options.len();
            return match crate::screen::choose(options).await {
                Some(0) => ApprovalDecision::Allow,
                Some(1) if n == 3 => ApprovalDecision::AllowForConversation,
                _ => ApprovalDecision::Deny,
            };
        }
        term::err(&format!("  {} {}", term::ice("1."), term::ice(&L("はい", "Yes"))));
        if !memory {
            term::err(&format!("  {} {}", term::sky("2."), term::sky(&L("はい、この会話ではもう聞かない", "Yes, and don't ask again in this session"))));
        }
        term::err(&format!("  {} {}", term::pale(if memory { "2." } else { "3." }), term::pale(&L("いいえ", "No"))));
        loop {
            let prompt = term::white("❯") + " ";
            let Some(a) = tokio::task::spawn_blocking(move || term::ask_inline(&prompt)).await.ok().flatten() else { return ApprovalDecision::Deny };
            match (a.trim().to_lowercase().as_str(), memory) {
                ("1" | "y" | "yes" | "はい", _) => return ApprovalDecision::Allow,
                ("2" | "a" | "always", false) => return ApprovalDecision::AllowForConversation,
                ("3" | "n" | "no" | "" | "いいえ", false) | ("2" | "n" | "no" | "" | "いいえ", true) => return ApprovalDecision::Deny,
                _ => {}
            }
        }
    }

    async fn handle(&self, e: AgentEvent) {
        if self.quiet {
            return;
        }
        match e {
            AgentEvent::Status(AgentStatus::Thinking) => self.spin(L("考えています…", "Thinking…")),
            AgentEvent::Status(AgentStatus::RunningTool(s)) => {
                self.end_line();
                self.spin(term::fit(&s, 60) + "…");
            }
            AgentEvent::Status(AgentStatus::WaitingApproval) => {
                self.line.lock().spinner = None;
            }
            AgentEvent::Delta { text, thinking } => {
                let mut l = self.line.lock();
                if !thinking.is_empty() && self.show_thinking {
                    l.spinner = None;
                    if !l.thinking {
                        term::out(&format!("{}  ", term::sky("∘")));
                        l.thinking = true;
                        l.wrap = Some(term::Wrap::new(3, 3));
                    }
                    let shown = term::rgb(&thinking.replace('\n', "\n   "), 130, 145, 175);
                    let shown = match l.wrap.as_mut() {
                        Some(w) => w.feed(&shown),
                        None => shown,
                    };
                    term::out(&shown);
                }
                if !text.is_empty() {
                    l.spinner = None;
                    if l.thinking {
                        term::out("\n\n");
                        l.thinking = false;
                    }
                    let first = !l.wrote;
                    if first {
                        term::out(&format!("{}  ", term::pale("❀")));
                        l.wrote = true;
                        l.wrap = Some(term::Wrap::new(3, 3));
                    }
                    let md = l.md.get_or_insert_with(term::Markdown::new);
                    let shown = md.feed(if first { text.trim_start_matches('\n') } else { &text });
                    let shown = match l.wrap.as_mut() {
                        Some(w) => w.feed(&shown),
                        None => shown,
                    };
                    term::out(&shown);
                }
            }
            AgentEvent::Append(m) if m.role == "tool" => {
                self.end_line();
                let status = m.tool_use.as_ref().map(|u| u.status);
                let dot = match status {
                    Some(ToolStatus::Done) => term::accent("●"),
                    Some(ToolStatus::Denied) => term::yellow("●"),
                    _ => term::red("●"),
                };
                let summary = m.tool_use.as_ref().map(|u| u.summary.clone()).or(m.tool_name.clone()).unwrap_or_default();
                // ● は Windows Terminal の字体で幅広に描かれるので、2 マスあける
                term::err(&format!("{dot}  {}", tool_title(&summary)));
                let corner = term::gray("  └ ");
                let pad = "    ";
                if m.tool_name.as_deref() == Some("update_plan") && status == Some(ToolStatus::Done) {
                    let rows: Vec<String> = m
                        .text
                        .lines()
                        .filter_map(|l| {
                            if let Some(t) = l.strip_prefix("- [x] ") {
                                Some(format!("{} {}", term::ice("☒"), term::gray(t)))
                            } else if let Some(t) = l.strip_prefix("- [>] ") {
                                Some(format!("{} {}", term::white("☐"), term::bold(&term::white(t))))
                            } else {
                                l.strip_prefix("- [ ] ").map(|t| format!("{} {t}", term::gray("☐")))
                            }
                        })
                        .collect();
                    for (i, r) in rows.iter().enumerate() {
                        term::err(&format!("{}{r}", if i == 0 { corner.clone() } else { pad.to_string() }));
                    }
                } else if let (Some(d), Some(ToolStatus::Done)) = (m.tool_use.as_ref().and_then(|u| u.diff.clone()).filter(|d| !d.is_empty()), status) {
                    let first = m.text.lines().next().unwrap_or("").to_string();
                    term::err(&format!("{corner}{}", term::gray(&first)));
                    let lines: Vec<&str> = d.lines().filter(|l| !l.starts_with("---") && !l.starts_with("+++")).collect();
                    let shown = term::diff(&lines[..lines.len().min(30)].join("\n"));
                    term::err(&shown.lines().map(|l| format!("{pad}{l}")).collect::<Vec<_>>().join("\n"));
                    if lines.len() > 30 {
                        term::err(&term::gray(&format!("{pad}… ({} more lines)", lines.len() - 30)));
                    }
                } else {
                    let lines: Vec<&str> = m.text.lines().filter(|l| !l.trim().is_empty()).collect();
                    let first = lines.first().map(|l| term::fit(l.trim(), term::width().saturating_sub(10))).unwrap_or_default();
                    let more = if lines.len() > 1 { term::gray(&format!(" … +{} {}", lines.len() - 1, L("行", "lines"))) } else { String::new() };
                    let text = if status == Some(ToolStatus::Done) { term::gray(&first) } else { term::red(&first) };
                    term::err(&format!("{corner}{text}{more}"));
                }
                term::err("");
            }
            AgentEvent::Status(AgentStatus::Compacting) => {
                self.end_line();
                self.spin(L("会話を要約して縮めています…", "Summarizing earlier messages…"));
            }
            _ => {}
        }
    }
}

pub struct Session {
    pub config: AppConfig,
    pub client: Arc<APIClient>,
    pub store: ConversationStore,
    pub memory: Arc<MemoryStore>,
    pub mcp: MCPHub,
    pub conversation: Conversation,
    pub allowed: HashSet<String>,
    pub host: Arc<CLIHost>,
    /// 「いいえ」と言われた、すすめたモデル（この会話ではもう聞かない）
    pub declined_models: HashSet<String>,
    /// 「この会話ではもう聞かない」
    pub suggest_off: bool,
}

/// Ctrl-C：生成中なら止める
pub static STOP: std::sync::OnceLock<Arc<Notify>> = std::sync::OnceLock::new();
pub static GENERATING: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

impl Session {
    pub fn new(config: AppConfig, client: APIClient, conversation: Conversation, interactive: bool, quiet: bool) -> Self {
        let host = Arc::new(CLIHost { show_thinking: config.cli.show_thinking, interactive, quiet, line: Mutex::new(Line::default()) });
        Session {
            config,
            client: Arc::new(client),
            store: ConversationStore::new(paths::conversations()),
            memory: Arc::new(MemoryStore::new(paths::memory())),
            mcp: MCPHub::new(),
            conversation,
            allowed: HashSet::new(),
            host,
            declined_models: HashSet::new(),
            suggest_off: false,
        }
    }

    pub fn context(&self) -> ToolContext {
        let mut cfg = self.config.clone();
        if let Some(a) = self.conversation.approval {
            cfg.agent.approval = a;
        }
        let c_project = self.conversation.project.and_then(|id| cfg.projects.iter().find(|p| p.id == id).cloned());
        let workspace = self.conversation.workspace.as_ref().map(PathBuf::from);
        let skills = lisorizon_core::skills::enabled(&cfg, if self.conversation.mode == ConversationMode::Work { workspace.as_deref() } else { None });
        ToolContext {
            mode: self.conversation.mode,
            workspace,
            folders: cfg.agent.folders.iter().map(PathBuf::from).collect(),
            memory: if cfg.chat.memory { Some(self.memory.clone()) } else { None },
            config: cfg,
            skills,
            checkpoint: None,
            project: c_project,
        }
    }

    /// 1 つの発言を送って、答え終わるまで待つ。Ctrl-C・Esc で止める（止めたら true）
    pub async fn send(&mut self, mut message: StoredMessage) -> anyhow::Result<bool> {
        let mut ctx = self.context();
        ctx.checkpoint = Some(lisorizon_core::checkpoint::Recorder::new(self.conversation.id, message.id));
        if message.role == "user" && message.skill.is_none() {
            if let Err(e) = lisorizon_core::skills::attach(&mut message, &ctx.skills) {
                term::note(&e);
            }
        }
        let use_tools = self.conversation.tools.unwrap_or(self.config.agent.tools);
        let mcp_tools = if use_tools { self.mcp.tools(&self.config.agent.mcp).await } else { vec![] };
        for (name, p) in self.mcp.problems().await {
            term::note(&format!("MCP {name}: {p}"));
        }
        let tools = if use_tools { tools::tools_for(&ctx, mcp_tools) } else { vec![] };
        let mut runner = AgentRunner::new(self.client.clone(), tools, ctx, self.host.clone());
        runner.allowed = self.allowed.clone();
        let stop = STOP.get_or_init(|| Arc::new(Notify::new())).clone();
        let watch = tokio::spawn(watch_protection(self.client.clone(), self.host.clone()));
        GENERATING.store(true, std::sync::atomic::Ordering::SeqCst);
        let result = tokio::select! {
            r = runner.send(message, self.conversation.clone()) => Some(r),
            _ = stop.notified() => None,
        };
        GENERATING.store(false, std::sync::atomic::Ordering::SeqCst);
        watch.abort();
        self.allowed = runner.allowed.clone();
        self.host.end_line();
        match result {
            Some(Ok(c)) => {
                self.conversation = c;
                self.save();
                Ok(false)
            }
            Some(Err(e)) => Err(e),
            None => {
                term::err(&format!("  {}", term::gray(&L("└ 止めました · 次はどうしますか？", "└ Interrupted · What should lisorizon do instead?"))));
                Ok(true)
            }
        }
    }

    /// 最後の頼みでの、ファイルの変更を戻す
    pub fn undo(&mut self) {
        let conv = self.conversation.id;
        let have = lisorizon_core::checkpoint::turns(conv);
        let Some(last) = self.conversation.messages.iter().rev().find(|m| m.role == "user" && have.contains(&m.id)).map(|m| m.id) else {
            term::note(&L("戻せる変更はありません。", "Nothing to undo."));
            return;
        };
        let r = lisorizon_core::checkpoint::restore(conv, &[last]);
        term::note(&L(&format!("ファイルを戻しました（{} 件）。", r.changed), &format!("Restored {} file(s).", r.changed)));
        for f in &r.failed {
            term::err(f);
        }
        let note = L(&format!("（ファイルを前の頼みの前に戻しました：{} 件）", r.changed), &format!("(Files were restored to before the last request: {})", r.changed));
        self.conversation.messages.push(StoredMessage::new("assistant", note));
        self.save();
    }

    pub fn save(&self) {
        if self.config.chat.save_history && !self.conversation.messages.is_empty() {
            let _ = self.store.save(&self.conversation);
        }
    }

    pub async fn compact(&mut self) -> anyhow::Result<()> {
        let runner = AgentRunner::new(self.client.clone(), vec![], self.context(), self.host.clone());
        let task = if self.conversation.mode == ConversationMode::Work { TaskKind::Work } else { TaskKind::Chat };
        let limit = self.client.context_limit(self.conversation.model.as_deref(), task).await;
        match runner.summarize(&self.conversation, limit, true).await? {
            Some((summary, ids)) => {
                self.conversation.apply(&AgentEvent::Compacted { summary: summary.clone(), ids });
                self.save();
                term::note(&(L("会話を要約しました：", "Summarized:") + "\n" + &summary));
            }
            None => term::note(&L("縮めるほどの会話がありません。", "Nothing to shorten yet.")),
        }
        Ok(())
    }
}

/// 保護で止まっていたら知らせる
async fn watch_protection(client: Arc<APIClient>, host: Arc<CLIHost>) {
    let mut told = false;
    loop {
        tokio::time::sleep(std::time::Duration::from_secs(3)).await;
        let Ok(s) = client.get("/api/v1/status").await else { continue };
        let paused = s["protection"]["state"].as_str() == Some("paused");
        if paused && !told {
            host.end_line();
            term::note(&L("（PC の保護のため一時停止中です。落ち着いたら続けます）", "(paused to protect your PC; it will continue once things settle)"));
            told = true;
        }
        if !paused {
            told = false;
        }
    }
}
