//! エージェント：会話を進める。モデルが道具を呼べば使い、結果を渡してまた頼む

use crate::config::{AppConfig, ApprovalMode};
use crate::context::{TaskKind, UNKNOWN};
use crate::conversation::{AttachmentKind, Conversation, ConversationMode, MemoryStore, StoredMessage, ToolStatus, ToolUse};
use crate::error::{APIError, Cancelled};
use crate::hooks::{self, HookEvent};
use crate::lang::say;
use crate::openai::FunctionCall;
use async_trait::async_trait;
use chrono::Local;
use serde_json::{json, Map, Value};
use std::collections::HashSet;
use std::path::PathBuf;
use std::sync::Arc;
use tokio::sync::mpsc;
use uuid::Uuid;

// MARK: モデルとのやりとり

/// モデルに渡す頼み（OpenAI の形）
#[derive(Clone, Debug)]
pub struct CompletionBody {
    pub model: Option<String>,
    pub messages: Vec<Value>,
    pub tools: Vec<Value>,
    pub temperature: f64,
    pub max_tokens: u32,
    pub task: TaskKind,
}

impl CompletionBody {
    /// /v1/chat/completions に送る本文
    pub fn json(&self, stream: bool) -> Value {
        let mut o = json!({"messages": self.messages, "temperature": self.temperature, "max_tokens": self.max_tokens,
                           "stream": stream, "lisorizon_task": self.task.as_str()});
        if let Some(m) = &self.model {
            o["model"] = json!(m);
        }
        if !self.tools.is_empty() {
            o["tools"] = json!(self.tools);
        }
        if stream {
            o["stream_options"] = json!({"include_usage": true});
        }
        o
    }
}

#[derive(Clone, Debug, PartialEq)]
pub enum ModelEvent {
    Text(String),
    Reasoning(String),
    ToolCalls(Vec<FunctionCall>),
    /// 終わり。どのモデルが答えたか・入力の字句数・速さ
    Finished { model: String, reason: String, prompt_tokens: u32, tokens_per_second: f64 },
}

pub type ModelStream = mpsc::Receiver<anyhow::Result<ModelEvent>>;

/// モデルに頼むところ。アプリの中では直接、CLI では API を通す
#[async_trait]
pub trait ModelClient: Send + Sync {
    fn complete(&self, body: CompletionBody) -> ModelStream;
    /// このモデルとこの種類の頼みの、入力の長さの上限
    async fn context_limit(&self, model: Option<&str>, task: TaskKind) -> u32;
}

// MARK: 道具

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ToolRisk {
    /// 読むだけ（許したフォルダの中）
    Read,
    /// 書き換える
    Write,
    /// コマンドを動かす
    Execute,
    /// PC の外のネットを使う（設定でオンにしたときだけ出す）
    Network,
    /// クリップボードなど、個人の情報を読む
    Personal,
    /// 覚えておく
    Memory,
}

#[derive(Clone, Debug)]
pub struct ToolSpec {
    pub name: String,
    pub description: String,
    /// 引数の形（JSON Schema）
    pub parameters: Value,
    pub risk: ToolRisk,
}

impl ToolSpec {
    /// モデルに渡す形
    pub fn json(&self) -> Value {
        json!({"type": "function", "function": {"name": self.name, "description": self.description, "parameters": self.parameters}})
    }
}

/// 道具を使うときに分かっていること
#[derive(Clone, Default)]
pub struct ToolContext {
    pub mode: ConversationMode,
    /// 作業モードの作業フォルダ
    pub workspace: Option<PathBuf>,
    /// ふだんの会話で使ってよいフォルダ
    pub folders: Vec<PathBuf>,
    pub config: AppConfig,
    pub memory: Option<Arc<MemoryStore>>,
    /// 使えるスキル
    pub skills: Vec<crate::skills::Skill>,
    /// ファイルを変える前の控え（あれば）
    pub checkpoint: Option<Arc<crate::checkpoint::Recorder>>,
    /// 会話の入っているプロジェクト
    pub project: Option<crate::project::Project>,
}

impl ToolContext {
    /// 読み書きしてよい場所
    pub fn roots(&self) -> Vec<PathBuf> {
        if self.mode == ConversationMode::Work { self.workspace.iter().cloned().collect() } else { self.folders.clone() }
    }
}

#[derive(Clone, Debug, Default)]
pub struct ToolOutput {
    pub text: String,
    pub diff: Option<String>,
    /// 会話に見せる画像・動画（作ったもののフォルダの中の名前）
    pub images: Vec<String>,
}

impl ToolOutput {
    pub fn new(text: impl Into<String>) -> Self {
        ToolOutput { text: text.into(), ..Default::default() }
    }
}

#[derive(Clone, Debug)]
pub struct ToolError(pub String);

impl std::fmt::Display for ToolError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}
impl std::error::Error for ToolError {}

pub fn tool_err<T>(m: impl Into<String>) -> Result<T, ToolError> {
    Err(ToolError(m.into()))
}

#[async_trait]
pub trait AgentTool: Send + Sync {
    fn spec(&self) -> &ToolSpec;
    /// 許可をたずねるときに見せる説明
    fn summary(&self, args: &Value) -> String;
    /// 書き換える前に見せる差分など（あれば）
    async fn preview(&self, _args: &Value, _ctx: &ToolContext) -> Option<String> {
        None
    }
    async fn run(&self, args: &Value, ctx: &ToolContext) -> Result<ToolOutput, ToolError>;
}

// MARK: 許可

#[derive(Clone, Debug, serde::Serialize)]
pub struct ApprovalRequest {
    pub tool: String,
    pub risk: ToolRisk,
    pub summary: String,
    pub detail: Option<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum ApprovalDecision {
    Allow,
    /// この会話のあいだは、この道具をたずねずに使う
    AllowForConversation,
    Deny,
}

/// 使う前にたずねるか
pub fn needs_approval(risk: ToolRisk, mode: ApprovalMode) -> bool {
    match risk {
        ToolRisk::Read | ToolRisk::Network => false, // ネットは設定でオンにしたことを許しとみなす
        ToolRisk::Memory => true,                    // 覚えることは、いつもたずねる
        ToolRisk::Personal => mode != ApprovalMode::FullAuto,
        ToolRisk::Write => mode == ApprovalMode::Ask,
        ToolRisk::Execute => mode != ApprovalMode::FullAuto,
    }
}

// MARK: 進み具合

#[derive(Clone, Debug, PartialEq, serde::Serialize)]
#[serde(tag = "kind", content = "text", rename_all = "camelCase")]
pub enum AgentStatus {
    Thinking,
    RunningTool(String),
    WaitingApproval,
    Compacting,
    Idle,
}

/// 会話への変更。エージェントと画面の両方が apply で同じように当てる
#[derive(Clone, Debug)]
pub enum AgentEvent {
    Append(StoredMessage),
    /// 最後の発言に足す
    Delta { text: String, thinking: String },
    /// 最後の発言の道具の呼び出しを決める
    ToolCalls(Vec<FunctionCall>),
    /// 古い発言を要約に置きかえた
    Compacted { summary: String, ids: Vec<Uuid> },
    Model(String),
    /// 最後の発言を消す（長すぎて送れなかった空の返事）
    DropLast,
    Status(AgentStatus),
    Usage { prompt_tokens: u32, limit: u32, tokens_per_second: f64 },
}

impl Conversation {
    pub fn apply(&mut self, e: &AgentEvent) {
        match e {
            AgentEvent::Append(m) => {
                self.messages.push(m.clone());
                if self.title.is_empty() && m.role == "user" {
                    let t = if m.text.is_empty() { m.attachments.first().map(|a| a.name.clone()).unwrap_or_default() } else { m.text.clone() };
                    self.title = Conversation::title_from(&t);
                }
                self.updated = chrono::Utc::now();
            }
            AgentEvent::Delta { text, thinking } => {
                if let Some(last) = self.messages.last_mut() {
                    last.text.push_str(text);
                    last.thinking.push_str(thinking);
                }
            }
            AgentEvent::ToolCalls(c) => {
                if let Some(last) = self.messages.last_mut() {
                    last.tool_calls = c.clone();
                }
            }
            AgentEvent::Compacted { summary, ids } => {
                self.summary = Some(summary.clone());
                for m in self.messages.iter_mut() {
                    if ids.contains(&m.id) {
                        m.compacted = true;
                    }
                }
            }
            AgentEvent::Model(m) => self.model = Some(m.clone()),
            AgentEvent::DropLast => {
                self.messages.pop();
            }
            AgentEvent::Status(_) | AgentEvent::Usage { .. } => {}
        }
    }
}

/// エージェントを動かす側（画面・CLI）
#[async_trait]
pub trait AgentHost: Send + Sync {
    async fn approve(&self, request: ApprovalRequest) -> ApprovalDecision;
    async fn handle(&self, event: AgentEvent);
}

// MARK: エージェント

pub struct AgentRunner {
    pub client: Arc<dyn ModelClient>,
    pub tools: Vec<Arc<dyn AgentTool>>,
    pub context: ToolContext,
    pub host: Arc<dyn AgentHost>,
    /// 道具ごとに「この会話では許す」（同じ会話の次の頼みに引き継げる）
    pub allowed: HashSet<String>,
    /// 字句の数の見積もり（バイト数あたり）。返事の usage で合わせる
    tokens_per_byte: f64,
}

/// 道具の結果の長さの上限（文字）
pub const MAX_TOOL_OUTPUT: usize = 24_000;

fn is_context_error(e: &anyhow::Error) -> bool {
    e.downcast_ref::<APIError>().and_then(|a| a.code.as_deref()) == Some(APIError::CONTEXT_LENGTH_EXCEEDED)
}

impl AgentRunner {
    pub fn new(client: Arc<dyn ModelClient>, tools: Vec<Arc<dyn AgentTool>>, context: ToolContext, host: Arc<dyn AgentHost>) -> Self {
        AgentRunner { client, tools, context, host, allowed: HashSet::new(), tokens_per_byte: 1.0 / 3.0 }
    }

    fn config(&self) -> &AppConfig {
        &self.context.config
    }
    fn task(&self) -> TaskKind {
        if self.context.mode == ConversationMode::Work { TaskKind::Work } else { TaskKind::Chat }
    }
    fn uses_tools(&self, c: &Conversation) -> bool {
        c.tools.unwrap_or(self.config().agent.tools) && !self.tools.is_empty()
    }

    async fn emit(&self, c: &mut Conversation, e: AgentEvent) {
        c.apply(&e);
        self.host.handle(e).await;
    }

    /// 発言を足して、答え終わるまで進める。変えた会話を返す
    pub async fn send(&mut self, message: StoredMessage, start: Conversation) -> anyhow::Result<Conversation> {
        let mut c = start;
        self.emit(&mut c, AgentEvent::Append(message)).await;
        let use_tools = self.uses_tools(&c);
        let approval = c.approval.unwrap_or(self.config().agent.approval);
        let max_steps = self.config().agent.max_steps.max(1) as usize;
        let mut retried = false;
        // 小さいモデルが道具を使わずに止まったとき、続けるよう 1 回だけ促す（会話には残さない）
        let mut nudge: Option<String> = None;
        let mut nudged = 0;
        let mut used_tools = false;
        for step in 0..max_steps {
            let limit = self.client.context_limit(c.model.as_deref(), self.task()).await;
            if self.config().chat.auto_compact && self.estimate(&c, use_tools) > (limit as f64 * 0.8) as usize {
                if let Some((summary, ids)) = self.summarize(&c, limit, false).await? {
                    self.emit(&mut c, AgentEvent::Compacted { summary, ids }).await;
                }
            }
            self.emit(&mut c, AgentEvent::Status(AgentStatus::Thinking)).await;
            self.emit(&mut c, AgentEvent::Append(StoredMessage::new("assistant", ""))).await;
            let mut calls: Vec<FunctionCall> = vec![];
            let mut messages = self.prompt(&c);
            if let Some(n) = nudge.take() {
                messages.push(json!({"role": "user", "content": n}));
            }
            let body = CompletionBody {
                model: c.model.clone(),
                messages,
                tools: if use_tools { self.tools.iter().map(|t| t.spec().json()).collect() } else { vec![] },
                temperature: self.config().chat.temperature,
                max_tokens: self.config().chat.max_output_tokens as u32,
                task: self.task(),
            };
            let mut stream = self.client.complete(body);
            let mut failure: Option<anyhow::Error> = None;
            while let Some(item) = stream.recv().await {
                match item {
                    Ok(ModelEvent::Text(t)) => self.emit(&mut c, AgentEvent::Delta { text: t, thinking: String::new() }).await,
                    Ok(ModelEvent::Reasoning(t)) => self.emit(&mut c, AgentEvent::Delta { text: String::new(), thinking: t }).await,
                    Ok(ModelEvent::ToolCalls(tc)) => calls.extend(tc),
                    Ok(ModelEvent::Finished { model, prompt_tokens, tokens_per_second, .. }) => {
                        if c.model.as_deref() != Some(model.as_str()) && !model.is_empty() {
                            self.emit(&mut c, AgentEvent::Model(model)).await;
                        }
                        let bytes = self.prompt_bytes(&c, use_tools);
                        if prompt_tokens > 0 && bytes > 0 {
                            self.tokens_per_byte = prompt_tokens as f64 / bytes as f64;
                        }
                        self.emit(&mut c, AgentEvent::Usage { prompt_tokens, limit, tokens_per_second }).await;
                    }
                    Err(e) => {
                        failure = Some(e);
                        break;
                    }
                }
            }
            if let Some(e) = failure {
                if is_context_error(&e) && !retried {
                    // 長すぎた：空の返事を消し、縮めてからもう一度
                    self.emit(&mut c, AgentEvent::DropLast).await;
                    retried = true;
                    if let Some((summary, ids)) = self.summarize(&c, limit, true).await? {
                        self.emit(&mut c, AgentEvent::Compacted { summary, ids }).await;
                    }
                    continue;
                }
                return Err(e);
            }
            let text = c.messages.last().filter(|m| m.role == "assistant").map(|m| m.text.clone()).unwrap_or_default();
            if calls.is_empty() && use_tools {
                // 道具を呼ばずに、文の中に呼び出しを書いてしまった
                let specs: Vec<ToolSpec> = self.tools.iter().map(|t| t.spec().clone()).collect();
                calls = crate::textcalls::salvage(&text, &specs);
            }
            if !calls.is_empty() {
                self.emit(&mut c, AgentEvent::ToolCalls(calls.clone())).await;
            }
            if calls.is_empty() {
                if let Some(n) = self.nudge_for(&c, &text, used_tools).filter(|_| use_tools && nudged < 2 && step + 1 < max_steps) {
                    nudged += 1;
                    nudge = Some(n);
                    continue;
                }
                self.run_stop_hooks(&c).await;
                return Ok(c);
            }
            used_tools = true;
            let conv = c.id.to_string();
            for call in &calls {
                let result = self.use_tool(call, approval, &conv).await;
                self.emit(&mut c, AgentEvent::Append(result)).await;
            }
            if step == max_steps - 1 {
                let m = StoredMessage::new("assistant", say("道具を使える回数の上限に達したので、ここで止めました。", "Stopped: reached the limit on tool steps."));
                self.emit(&mut c, AgentEvent::Append(m)).await;
            }
        }
        Ok(c)
    }

    /// 道具を使わずに止まったが、まだ終わっていなさそうなとき、続けさせる一言
    fn nudge_for(&self, c: &Conversation, text: &str, used_tools: bool) -> Option<String> {
        let has = |n: &str| self.tools.iter().any(|t| t.spec().name == n);
        let work = c.mode == ConversationMode::Work;
        let code = text.contains("```");
        let names_tool = self.tools.iter().any(|t| text.contains(&t.spec().name));
        if work && code && has("write_file") && !used_tools {
            return Some("(from the app) You only showed code; nothing was saved. Do not paste code into the reply. Call write_file now to save it into the work folder, then run it with run_command if it can be checked, and keep going until the task is finished.".into());
        }
        if names_tool {
            return Some("(from the app) You described a tool call in text, but no tool ran. Call the tool now using the tool-calling format, not text or JSON in the reply, and keep going until the task is finished.".into());
        }
        if work && !used_tools && has("write_file") && looks_unfinished(text) {
            return Some("(from the app) Don't stop to announce a plan. Do the work now with the tools, step by step, until the task is finished.".into());
        }
        None
    }

    /// 道具を 1 回使い、結果の発言を返す
    /// 返事が終わったときのフック
    async fn run_stop_hooks(&self, c: &Conversation) {
        let hooks = &self.config().agent.hooks;
        if !hooks.iter().any(|h| h.matches(HookEvent::Stop, "")) {
            return;
        }
        let last = c.messages.iter().rev().find(|m| m.role == "assistant").map(|m| m.text.as_str());
        let p = hooks::payload(HookEvent::Stop, "", &Value::Null, last, &c.id.to_string(), self.context.workspace.as_deref());
        hooks::run(hooks, HookEvent::Stop, "", p, self.context.workspace.as_deref()).await;
    }

    async fn use_tool(&mut self, call: &FunctionCall, approval: ApprovalMode, conv: &str) -> StoredMessage {
        // 小さいモデルはスキルの名前を道具の名前として呼ぶことがある：use_skill として扱う
        let redirected;
        let call = if !self.tools.iter().any(|t| t.spec().name == call.name)
            && self.tools.iter().any(|t| t.spec().name == "use_skill")
            && self.context.skills.iter().any(|k| k.name == call.name)
        {
            redirected = FunctionCall { id: call.id.clone(), name: "use_skill".into(), arguments: json!({"name": call.name}).to_string() };
            &redirected
        } else {
            call
        };
        let reply = |text: String, status: ToolStatus, summary: String, diff: Option<String>| {
            let mut m = StoredMessage::new("tool", clip(&text));
            m.tool_call_id = Some(call.id.clone());
            m.tool_name = Some(call.name.clone());
            m.tool_use = Some(ToolUse { status, summary, diff, images: vec![] });
            m
        };
        let Some(tool) = self.tools.iter().find(|t| t.spec().name == call.name).cloned() else {
            return reply(format!("Error: there is no tool named {}.", call.name), ToolStatus::Failed, call.name.clone(), None);
        };
        let args: Value = serde_json::from_str(&call.arguments).ok().filter(Value::is_object).unwrap_or_else(|| Value::Object(Map::new()));
        let summary = tool.summary(&args);
        let hooks = self.config().agent.hooks.clone();
        let cwd = self.context.workspace.clone();
        if hooks.iter().any(|h| h.matches(HookEvent::BeforeTool, &call.name)) {
            let p = hooks::payload(HookEvent::BeforeTool, &call.name, &args, None, conv, cwd.as_deref());
            if let Some(why) = hooks::run(&hooks, HookEvent::BeforeTool, &call.name, p, cwd.as_deref()).await.blocked {
                return reply(format!("NOT DONE: a hook set by the user blocked this action: {why}"), ToolStatus::Denied, summary, None);
            }
        }
        if needs_approval(tool.spec().risk, approval) && !self.allowed.contains(&call.name) {
            self.host.handle(AgentEvent::Status(AgentStatus::WaitingApproval)).await;
            let detail = tool.preview(&args, &self.context).await;
            let request = ApprovalRequest { tool: call.name.clone(), risk: tool.spec().risk, summary: summary.clone(), detail };
            match self.host.approve(request).await {
                ApprovalDecision::Deny => {
                    return reply(
                        "NOT DONE: the user declined this action, so nothing was changed. Tell the user it was not done. Do not try it again unless the user asks.".into(),
                        ToolStatus::Denied,
                        summary,
                        None,
                    )
                }
                ApprovalDecision::AllowForConversation => {
                    self.allowed.insert(call.name.clone());
                }
                ApprovalDecision::Allow => {}
            }
        }
        self.host.handle(AgentEvent::Status(AgentStatus::RunningTool(summary.clone()))).await;
        let (mut text, status, diff, images) = match tool.run(&args, &self.context).await {
            Ok(out) => (if out.text.is_empty() { "(done)".into() } else { out.text }, ToolStatus::Done, out.diff, out.images),
            Err(e) => (format!("Error: {e}"), ToolStatus::Failed, None, vec![]),
        };
        if hooks.iter().any(|h| h.matches(HookEvent::AfterTool, &call.name)) {
            let p = hooks::payload(HookEvent::AfterTool, &call.name, &args, Some(&text), conv, cwd.as_deref());
            for f in hooks::run(&hooks, HookEvent::AfterTool, &call.name, p, cwd.as_deref()).await.feedback {
                text += &format!("\n\n[Hook] {f}");
            }
        }
        let mut m = reply(text, status, summary, diff);
        if let Some(u) = m.tool_use.as_mut() {
            u.images = images;
        }
        m
    }

    // MARK: 入力を作る

    /// モデルに渡す発言（はじめの指示・要約・縮めていない発言）
    pub fn prompt(&self, c: &Conversation) -> Vec<Value> {
        let mut out = vec![json!({"role": "system", "content": self.system(c)})];
        for m in c.messages.iter().filter(|m| !m.compacted) {
            match m.role.as_str() {
                "user" => out.push(user_json(m)),
                "assistant" => {
                    // 返事の途中で止めた空の発言は渡さない
                    if m.text.is_empty() && m.tool_calls.is_empty() {
                        continue;
                    }
                    let mut o = json!({"role": "assistant", "content": m.text});
                    if !m.tool_calls.is_empty() {
                        o["tool_calls"] = Value::Array(m.tool_calls.iter().map(FunctionCall::json).collect());
                    }
                    out.push(o);
                }
                "tool" => {
                    let mut o = json!({"role": "tool", "content": m.text});
                    if let Some(id) = &m.tool_call_id {
                        o["tool_call_id"] = json!(id);
                    }
                    if let Some(n) = &m.tool_name {
                        o["name"] = json!(n);
                    }
                    out.push(o);
                }
                _ => {}
            }
        }
        out
    }

    /// はじめの指示
    pub fn system(&self, c: &Conversation) -> String {
        let now = Local::now();
        let mut s = format!(
            "You are lisorizon, a helpful assistant that runs locally on the user's Windows PC. Your name is written lisorizon and read りぞりぞん (Rizorizon) in Japanese: when you write your name in katakana or hiragana, use only りぞりぞん or リゾリゾン. Reply in the language the user writes in. Be clear and friendly. Current local time: {} (UTC{}).",
            now.format("%Y-%m-%d %A %H:%M"),
            now.format("%:z")
        );
        let use_tools = self.uses_tools(c);
        if use_tools {
            s += "\nYou can use tools. When the user asks for something a tool can do, do it yourself with the tool instead of asking the user or explaining how. For simple questions, just answer. Never claim a tool ran when it did not. You don't need to ask the user for permission: the app asks them before any risky action.";
        }
        if let (ConversationMode::Work, Some(w)) = (c.mode, &self.context.workspace) {
            s += &format!(
                "\n\nYou are working in the folder {}. Paths are relative to it. Carry out the task yourself with the tools: read files with read_file (never ask the user to show them), change them with edit_file or write_file, and run commands with run_command (PowerShell) to check your work. Keep changes small and focused. Never paste file contents or code into the reply instead of saving it: write it with write_file. Keep going on your own, one tool call after another, until the whole task is finished; don't stop to ask whether to continue. When done, briefly say what you changed and what you checked.",
                w.display()
            );
            let mut items: Vec<String> = std::fs::read_dir(w)
                .map(|r| r.filter_map(|e| e.ok()).map(|e| e.file_name().to_string_lossy().to_string()).filter(|n| !n.starts_with('.')).collect())
                .unwrap_or_default();
            items.sort();
            if !items.is_empty() {
                s += &format!("\nTop-level files: {}{}", items.iter().take(60).cloned().collect::<Vec<_>>().join(", "), if items.len() > 60 { ", …" } else { "" });
            }
            for name in ["AGENTS.md", "agents.md"] {
                if let Ok(t) = std::fs::read_to_string(w.join(name)) {
                    if !t.is_empty() {
                        s += &format!("\n\nInstructions from {name} in this folder:\n{}", t.chars().take(8000).collect::<String>());
                        break;
                    }
                }
            }
        } else if use_tools && !self.context.folders.is_empty() {
            s += &format!("\nFolders you may read and organize: {}", self.context.folders.iter().map(|f| f.display().to_string()).collect::<Vec<_>>().join(", "));
        }
        if use_tools && self.tools.iter().any(|t| t.spec().name == "update_plan") {
            s += "\nFor a task with several steps, first write a short plan with update_plan, then update it as you finish each step.";
        }
        if use_tools && self.tools.iter().any(|t| t.spec().name == "use_skill") {
            s += &crate::skills::prompt_list(&self.context.skills);
        }
        let mine = self.config().chat.instructions.trim();
        if !mine.is_empty() {
            s += &format!("\n\nThe user's instructions:\n{mine}");
        }
        if let Some(p) = &self.context.project {
            s += &p.prompt();
        }
        if self.config().chat.memory {
            if let Some(items) = self.context.memory.as_ref().map(|m| m.items()).filter(|i| !i.is_empty()) {
                s += &format!("\n\nThings the user asked you to remember:\n{}", items.iter().map(|m| format!("- {}", m.text)).collect::<Vec<_>>().join("\n"));
            }
        }
        if let Some(sum) = c.summary.as_ref().filter(|s| !s.is_empty()) {
            s += &format!("\n\nSummary of the earlier part of this conversation:\n{sum}");
        }
        s
    }

    // MARK: 縮める

    fn prompt_bytes(&self, c: &Conversation, use_tools: bool) -> usize {
        let msgs = Value::Array(self.prompt(c)).to_string().len();
        let tl = if use_tools { Value::Array(self.tools.iter().map(|t| t.spec().json()).collect()).to_string().len() } else { 0 };
        // 画像は 1 枚 1000 字句ほどとみなす（data: URL の長さで数えると多すぎる）
        let images: Vec<_> = c.messages.iter().filter(|m| !m.compacted).flat_map(|m| m.attachments.iter()).filter(|a| a.kind == AttachmentKind::Image).collect();
        let image_bytes: usize = images.iter().map(|a| a.data_url.as_ref().map(|d| d.len()).unwrap_or(0)).sum();
        (msgs + tl + images.len() * 3000).saturating_sub(image_bytes)
    }

    /// 入力の字句数の見積もり
    pub fn estimate(&self, c: &Conversation, use_tools: bool) -> usize {
        (self.prompt_bytes(c, use_tools) as f64 * self.tokens_per_byte) as usize
    }

    /// 古い発言の要約を作る（最近の発言は残す）。縮めるものが無ければ None
    pub async fn summarize(&self, c: &Conversation, limit: u32, force: bool) -> anyhow::Result<Option<(String, Vec<Uuid>)>> {
        let live: Vec<usize> = (0..c.messages.len()).filter(|&i| !c.messages[i].compacted).collect();
        // 最近の利用者の発言 2 つから後ろは残す（道具の呼び出しと結果を分けない）
        let user_turns: Vec<usize> = live.iter().copied().filter(|&i| c.messages[i].role == "user").collect();
        if user_turns.len() < if force { 1 } else { 2 } {
            if force {
                return Err(APIError::new(400, say("この発言だけで会話の長さの上限を超えています。短くするか、上限を上げてください。", "This message alone is over the conversation length limit. Shorten it or raise the limit."))
                    .with_code(APIError::CONTEXT_LENGTH_EXCEEDED)
                    .into());
            }
            return Ok(None);
        }
        let cut = user_turns[user_turns.len() - if force { 1 } else { 2 }];
        let mut old: Vec<&StoredMessage> = live.iter().filter(|&&i| i < cut).map(|&i| &c.messages[i]).collect();
        // 最後の発言が長すぎるときは、それより前を全部縮める
        if old.is_empty() && force {
            if let Some(&last) = user_turns.last() {
                old = live.iter().filter(|&&i| i < last).map(|&i| &c.messages[i]).collect();
            }
        }
        if old.is_empty() {
            return Ok(None);
        }
        self.host.handle(AgentEvent::Status(AgentStatus::Compacting)).await;
        let mut transcript = String::new();
        for m in &old {
            match m.role.as_str() {
                "user" => transcript += &format!("User: {}\n", m.text),
                "assistant" => {
                    if !m.text.is_empty() {
                        transcript += &format!("Assistant: {}\n", m.text);
                    }
                    for t in &m.tool_calls {
                        transcript += &format!("Assistant used tool {}({})\n", t.name, t.arguments.chars().take(300).collect::<String>());
                    }
                }
                "tool" => transcript += &format!("Tool result ({}): {}\n", m.tool_name.clone().unwrap_or_default(), m.text.chars().take(1500).collect::<String>()),
                _ => {}
            }
        }
        // 要約の頼み自体が長すぎないよう、上限の半分ほどに切る（新しい方を残す）
        let max_chars = 4000usize.max((limit as f64 * 0.5 / self.tokens_per_byte.max(0.1) / 2.0) as usize);
        let count = transcript.chars().count();
        if count > max_chars {
            transcript = "…".to_string() + &transcript.chars().skip(count - max_chars).collect::<String>();
        }
        let earlier = c.summary.as_ref().map(|s| format!("\nEarlier summary:\n{s}\n")).unwrap_or_default();
        let ask = format!(
            "Summarize the conversation below so that you can continue it later without the original text. Keep the user's goals, important facts, decisions, file names, results of tools, and anything unfinished. Copy exact values (names, numbers, dates, codes, passwords the user gave) word for word. Be concise. Write in the language the conversation uses.\n{earlier}\nConversation:\n{transcript}"
        );
        let body = CompletionBody { model: c.model.clone(), messages: vec![json!({"role": "user", "content": ask})], tools: vec![], temperature: 0.2, max_tokens: 1024, task: self.task() };
        let mut stream = self.client.complete(body);
        let mut summary = String::new();
        while let Some(e) = stream.recv().await {
            if let ModelEvent::Text(t) = e? {
                summary += &t;
            }
        }
        let summary = summary.trim().to_string();
        if summary.is_empty() {
            return Err(APIError::new(500, say("会話を要約できませんでした。", "Could not summarize the conversation.")).into());
        }
        Ok(Some((summary, old.iter().map(|m| m.id).collect())))
    }
}

/// 「これからやります」で終わっていて、まだ何もしていなさそうな返事
fn looks_unfinished(text: &str) -> bool {
    let t = text.trim_end();
    let tail: String = t.chars().rev().take(80).collect::<Vec<_>>().into_iter().rev().collect();
    ["始めます", "作成します", "書き込みます", "進めます", "実行します", "作ります", "立てます", "Let me", "I will", "I'll", "Next,"].iter().any(|k| tail.contains(k))
}

pub fn clip(s: &str) -> String {
    let n = s.chars().count();
    if n <= MAX_TOOL_OUTPUT {
        return s.to_string();
    }
    let half = MAX_TOOL_OUTPUT / 2;
    let head: String = s.chars().take(half).collect();
    let tail: String = s.chars().skip(n - half).collect();
    format!("{head}\n…({} characters omitted)…\n{tail}", n - MAX_TOOL_OUTPUT)
}

pub fn user_json(m: &StoredMessage) -> Value {
    let mut text = m.text.clone();
    if let Some(k) = &m.skill {
        // 「/名前」で呼んだスキル：手順書を頼みの前に置く
        let ask = if text.trim().is_empty() { "(Start the skill. Ask me for anything you need.)".to_string() } else { text.clone() };
        text = format!("Follow this skill for my request.\n\n{}\n\n---\nMy request: {}", k.instructions, ask);
    }
    for a in m.attachments.iter().filter(|a| a.kind == AttachmentKind::Text) {
        text += &format!("\n\n[File: {}]\n```\n{}\n```", a.name, a.text.clone().unwrap_or_default());
    }
    let images: Vec<&String> = m.attachments.iter().filter_map(|a| a.data_url.as_ref()).collect();
    if images.is_empty() {
        return json!({"role": "user", "content": text});
    }
    let mut parts: Vec<Value> = images.iter().map(|u| json!({"type": "image_url", "image_url": {"url": u}})).collect();
    parts.push(json!({"type": "text", "text": text}));
    json!({"role": "user", "content": parts})
}

/// 取り消しかどうか
pub fn is_cancelled(e: &anyhow::Error) -> bool {
    e.downcast_ref::<Cancelled>().is_some()
}

/// 何の上限も分からないとき
pub const DEFAULT_LIMIT: u32 = UNKNOWN;

#[cfg(test)]
mod tests {
    use super::*;
    use parking_lot::Mutex;

    /// 決まった返事をするモデル
    struct Script {
        replies: Mutex<Vec<Vec<ModelEvent>>>,
        seen: Mutex<Vec<CompletionBody>>,
    }
    #[async_trait]
    impl ModelClient for Script {
        fn complete(&self, body: CompletionBody) -> ModelStream {
            self.seen.lock().push(body);
            let (tx, rx) = mpsc::channel(32);
            let events = { let mut r = self.replies.lock(); if r.is_empty() { vec![] } else { r.remove(0) } };
            tokio::spawn(async move {
                for e in events {
                    let _ = tx.send(Ok(e)).await;
                }
            });
            rx
        }
        async fn context_limit(&self, _m: Option<&str>, _t: TaskKind) -> u32 {
            32_768
        }
    }

    struct Echo(ToolSpec);
    #[async_trait]
    impl AgentTool for Echo {
        fn spec(&self) -> &ToolSpec {
            &self.0
        }
        fn summary(&self, a: &Value) -> String {
            format!("echo {}", a["text"].as_str().unwrap_or(""))
        }
        async fn run(&self, a: &Value, _c: &ToolContext) -> Result<ToolOutput, ToolError> {
            Ok(ToolOutput::new(a["text"].as_str().unwrap_or("").to_uppercase()))
        }
    }

    struct Host {
        answer: ApprovalDecision,
        asked: Mutex<usize>,
    }
    #[async_trait]
    impl AgentHost for Host {
        async fn approve(&self, _r: ApprovalRequest) -> ApprovalDecision {
            *self.asked.lock() += 1;
            self.answer
        }
        async fn handle(&self, _e: AgentEvent) {}
    }

    fn finished() -> ModelEvent {
        ModelEvent::Finished { model: "m".into(), reason: "stop".into(), prompt_tokens: 100, tokens_per_second: 10.0 }
    }

    fn ctx() -> ToolContext {
        ToolContext::default()
    }

    #[tokio::test]
    async fn runs_tools_and_asks_first() {
        let client = Arc::new(Script {
            replies: Mutex::new(vec![
                vec![ModelEvent::ToolCalls(vec![FunctionCall { id: "c1".into(), name: "echo".into(), arguments: r#"{"text":"hi"}"#.into() }]), finished()],
                vec![ModelEvent::Text("done: HI".into()), finished()],
            ]),
            seen: Mutex::new(vec![]),
        });
        let tool = Arc::new(Echo(ToolSpec { name: "echo".into(), description: "".into(), parameters: json!({"type": "object"}), risk: ToolRisk::Write }));
        let host = Arc::new(Host { answer: ApprovalDecision::AllowForConversation, asked: Mutex::new(0) });
        let mut r = AgentRunner::new(client.clone(), vec![tool], ctx(), host.clone());
        let c = r.send(StoredMessage::user("say hi", vec![]), Conversation::default()).await.unwrap();
        assert_eq!(*host.asked.lock(), 1);
        assert!(r.allowed.contains("echo"));
        let roles: Vec<&str> = c.messages.iter().map(|m| m.role.as_str()).collect();
        assert_eq!(roles, vec!["user", "assistant", "tool", "assistant"]);
        assert_eq!(c.messages[2].text, "HI");
        assert_eq!(c.messages[3].text, "done: HI");
        assert_eq!(c.title, "say hi");
        // 2 回目の頼みには、道具の呼び出しと結果が入っている
        let second = &client.seen.lock()[1];
        assert_eq!(second.messages[2]["tool_calls"][0]["function"]["name"], "echo");
        assert_eq!(second.messages[3]["role"], "tool");
    }

    #[tokio::test]
    async fn denied_tools_do_nothing() {
        let client = Arc::new(Script {
            replies: Mutex::new(vec![
                vec![ModelEvent::ToolCalls(vec![FunctionCall { id: "c1".into(), name: "echo".into(), arguments: "{}".into() }]), finished()],
                vec![ModelEvent::Text("ok".into()), finished()],
            ]),
            seen: Mutex::new(vec![]),
        });
        let tool = Arc::new(Echo(ToolSpec { name: "echo".into(), description: "".into(), parameters: json!({"type": "object"}), risk: ToolRisk::Execute }));
        let host = Arc::new(Host { answer: ApprovalDecision::Deny, asked: Mutex::new(0) });
        let mut r = AgentRunner::new(client, vec![tool], ctx(), host);
        let c = r.send(StoredMessage::user("x", vec![]), Conversation::default()).await.unwrap();
        assert_eq!(c.messages[2].tool_use.as_ref().unwrap().status, ToolStatus::Denied);
    }

    #[tokio::test]
    async fn skills_are_listed_read_and_invoked() {
        let t = tempfile::tempdir().unwrap();
        let dir = t.path().join("notes");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("SKILL.md"), "---\nname: notes\ndescription: Make minutes\n---\nStep one: list decisions.").unwrap();
        let skill = crate::skills::Skill::load(&dir, crate::skills::SkillSource::User).unwrap();
        let client = Arc::new(Script {
            replies: Mutex::new(vec![
                vec![ModelEvent::ToolCalls(vec![FunctionCall { id: "c1".into(), name: "use_skill".into(), arguments: r#"{"name":"notes"}"#.into() }]), finished()],
                vec![ModelEvent::Text("ok".into()), finished()],
                vec![ModelEvent::Text("ok".into()), finished()],
            ]),
            seen: Mutex::new(vec![]),
        });
        let mut context = ctx();
        context.skills = vec![skill];
        let tools: Vec<Arc<dyn AgentTool>> = crate::tools::tools_for(&context, vec![]);
        assert!(tools.iter().any(|t| t.spec().name == "use_skill"));
        let host = Arc::new(Host { answer: ApprovalDecision::Deny, asked: Mutex::new(0) });
        let mut r = AgentRunner::new(client.clone(), tools, context.clone(), host);
        let c = r.send(StoredMessage::user("minutes please", vec![]), Conversation::default()).await.unwrap();
        assert!(client.seen.lock()[0].messages[0]["content"].as_str().unwrap().contains("- notes: Make minutes"));
        assert!(c.messages[2].text.contains("Step one: list decisions."));
        // 「/notes 頼み」
        let mut m = StoredMessage::user("/notes today", vec![]);
        assert!(crate::skills::attach(&mut m, &context.skills).unwrap());
        assert_eq!(m.text, "today");
        let j = user_json(&m);
        assert!(j["content"].as_str().unwrap().contains("Step one") && j["content"].as_str().unwrap().contains("My request: today"));
    }

    #[test]
    fn approval_policy() {
        assert!(!needs_approval(ToolRisk::Read, ApprovalMode::Ask));
        assert!(needs_approval(ToolRisk::Memory, ApprovalMode::FullAuto));
        assert!(!needs_approval(ToolRisk::Write, ApprovalMode::AutoEdit));
        assert!(needs_approval(ToolRisk::Execute, ApprovalMode::AutoEdit));
        assert!(!needs_approval(ToolRisk::Execute, ApprovalMode::FullAuto));
    }

    #[test]
    fn clips_long_output() {
        let s = "a".repeat(MAX_TOOL_OUTPUT + 10);
        assert!(clip(&s).contains("10 characters omitted"));
    }
}
