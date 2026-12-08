//! MCP の道具をくれるプログラムと、標準入出力（1 行 1 つの JSON-RPC）で話す

use crate::agent::{AgentTool, ToolContext, ToolError, ToolOutput, ToolRisk, ToolSpec};
use crate::config::MCPServer;
use async_trait::async_trait;
use parking_lot::Mutex;
use serde_json::{json, Value};
use std::collections::HashMap;
use std::process::Stdio;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use std::time::Duration;
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::process::{Child, ChildStdin, Command};
use tokio::sync::oneshot;

type Pending = Arc<Mutex<Option<HashMap<u64, oneshot::Sender<Result<Value, ToolError>>>>>>;

pub struct MCPClient {
    pub server: MCPServer,
    child: Mutex<Option<Child>>,
    stdin: tokio::sync::Mutex<Option<ChildStdin>>,
    pending: Pending,
    next: AtomicU64,
}

impl MCPClient {
    pub async fn start(server: MCPServer) -> Result<Arc<Self>, ToolError> {
        // Windows では npx などは .cmd なので、cmd を通して起こす
        let mut cmd = if cfg!(windows) {
            let mut c = Command::new("cmd");
            c.arg("/d").arg("/c").arg(&server.command).args(&server.args);
            c
        } else {
            let mut c = Command::new(&server.command);
            c.args(&server.args);
            c
        };
        cmd.envs(&server.env).stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped()).kill_on_drop(true);
        #[cfg(windows)]
        cmd.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
        let mut child = cmd.spawn().map_err(|e| ToolError(format!("Could not start the MCP server {}: {e}", server.name)))?;
        let stdout = child.stdout.take().unwrap();
        let mut stderr = child.stderr.take().unwrap();
        let stdin = child.stdin.take();
        let pending: Pending = Arc::new(Mutex::new(Some(HashMap::new())));
        let client = Arc::new(MCPClient { server: server.clone(), child: Mutex::new(Some(child)), stdin: tokio::sync::Mutex::new(stdin), pending: pending.clone(), next: AtomicU64::new(1) });

        // 読み捨てる（詰まらないように）
        tokio::spawn(async move {
            let mut buf = vec![0u8; 8192];
            while matches!(stderr.read(&mut buf).await, Ok(n) if n > 0) {}
        });
        // 答えを読む
        let weak = Arc::downgrade(&client);
        let name = server.name.clone();
        tokio::spawn(async move {
            let mut lines = BufReader::new(stdout).lines();
            while let Ok(Some(line)) = lines.next_line().await {
                let Ok(msg) = serde_json::from_str::<Value>(&line) else { continue };
                let Some(id) = msg.get("id").and_then(Value::as_u64) else { continue };
                if msg.get("method").is_some() {
                    // 相手からの頼み（使っていない）には「無い」と答える
                    if let Some(c) = weak.upgrade() {
                        let _ = c.send(json!({"jsonrpc": "2.0", "id": id, "error": {"code": -32601, "message": "not supported"}})).await;
                    }
                    continue;
                }
                let r = match msg.get("error") {
                    Some(e) => Err(ToolError(e["message"].as_str().unwrap_or("MCP error").to_string())),
                    None => Ok(msg.get("result").cloned().unwrap_or(json!({}))),
                };
                let tx = pending.lock().as_mut().and_then(|p| p.remove(&id));
                if let Some(tx) = tx {
                    let _ = tx.send(r);
                }
            }
            // 止まった：待っている頼みをすべて終わらせる
            let all = pending.lock().take();
            for (_, tx) in all.into_iter().flatten() {
                let _ = tx.send(Err(ToolError(format!("The MCP server {name} stopped."))));
            }
        });

        client
            .request("initialize", json!({"protocolVersion": "2025-06-18", "capabilities": {}, "clientInfo": {"name": "lisorizon-winX", "version": env!("CARGO_PKG_VERSION")}}), 60)
            .await?;
        client.send(json!({"jsonrpc": "2.0", "method": "notifications/initialized"})).await?;
        Ok(client)
    }

    async fn send(&self, msg: Value) -> Result<(), ToolError> {
        let mut g = self.stdin.lock().await;
        let Some(w) = g.as_mut() else { return Err(ToolError("The MCP server stopped.".into())) };
        let line = msg.to_string() + "\n";
        w.write_all(line.as_bytes()).await.map_err(|e| ToolError(e.to_string()))?;
        w.flush().await.map_err(|e| ToolError(e.to_string()))
    }

    async fn request(&self, method: &str, params: Value, timeout: u64) -> Result<Value, ToolError> {
        let id = self.next.fetch_add(1, Ordering::SeqCst);
        let (tx, rx) = oneshot::channel();
        {
            let mut p = self.pending.lock();
            let Some(p) = p.as_mut() else { return Err(ToolError(format!("The MCP server {} stopped.", self.server.name))) };
            p.insert(id, tx);
        }
        // 取り消されたら、待ちの札を外す
        struct Remove<'a>(&'a Pending, u64);
        impl Drop for Remove<'_> {
            fn drop(&mut self) {
                if let Some(p) = self.0.lock().as_mut() {
                    p.remove(&self.1);
                }
            }
        }
        let _guard = Remove(&self.pending, id);
        self.send(json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params})).await?;
        match tokio::time::timeout(Duration::from_secs(timeout), rx).await {
            Ok(Ok(r)) => r,
            Ok(Err(_)) => Err(ToolError(format!("The MCP server {} stopped.", self.server.name))),
            Err(_) => Err(ToolError("The MCP server did not answer in time.".into())),
        }
    }

    pub async fn tools(self: &Arc<Self>) -> Result<Vec<MCPTool>, ToolError> {
        let mut out = vec![];
        let mut cursor: Option<String> = None;
        loop {
            let params = match &cursor {
                Some(c) => json!({"cursor": c}),
                None => json!({}),
            };
            let r = self.request("tools/list", params, 60).await?;
            for t in r["tools"].as_array().cloned().unwrap_or_default() {
                let Some(name) = t["name"].as_str() else { continue };
                let read_only = t.pointer("/annotations/readOnlyHint") == Some(&Value::Bool(true));
                out.push(MCPTool::new(self.clone(), name, t["description"].as_str().unwrap_or(""), t.get("inputSchema").cloned().unwrap_or(json!({"type": "object"})), read_only));
            }
            cursor = r["nextCursor"].as_str().map(String::from);
            if cursor.is_none() || out.len() >= 500 {
                break;
            }
        }
        Ok(out)
    }

    pub async fn call(&self, name: &str, args: &Value) -> Result<String, ToolError> {
        let r = self.request("tools/call", json!({"name": name, "arguments": args}), 600).await?;
        let mut text = vec![];
        for p in r["content"].as_array().cloned().unwrap_or_default() {
            match p["type"].as_str() {
                Some("text") => text.push(p["text"].as_str().unwrap_or("").to_string()),
                Some("resource") => text.push(p.pointer("/resource/text").and_then(Value::as_str).unwrap_or("(resource)").to_string()),
                Some(t) => text.push(format!("({t} content)")),
                None => {}
            }
        }
        let joined = text.join("\n");
        if r["isError"] == Value::Bool(true) {
            return Err(ToolError(if joined.is_empty() { "The tool failed.".into() } else { joined }));
        }
        Ok(joined)
    }

    pub fn stop(&self) {
        if let Some(mut c) = self.child.lock().take() {
            let _ = c.start_kill();
        }
        let all = self.pending.lock().take();
        for (_, tx) in all.into_iter().flatten() {
            let _ = tx.send(Err(ToolError("cancelled".into())));
        }
    }
}

impl Drop for MCPClient {
    fn drop(&mut self) {
        self.stop();
    }
}

pub struct MCPTool {
    client: Arc<MCPClient>,
    pub remote_name: String,
    spec: ToolSpec,
}

impl MCPTool {
    fn new(client: Arc<MCPClient>, remote: &str, description: &str, schema: Value, read_only: bool) -> Self {
        // モデルのテンプレートが読める名前にする
        let raw = format!("{}_{}", client.server.name, remote);
        let safe: String = raw.chars().map(|c| if c.is_alphanumeric() || c == '_' || c == '-' { c } else { '_' }).take(64).collect();
        let spec = ToolSpec {
            name: safe,
            description: format!("[{}] {description}", client.server.name),
            parameters: schema,
            risk: if read_only { ToolRisk::Read } else { ToolRisk::Execute },
        };
        MCPTool { client, remote_name: remote.into(), spec }
    }
}

#[async_trait]
impl AgentTool for MCPTool {
    fn spec(&self) -> &ToolSpec {
        &self.spec
    }
    fn summary(&self, _a: &Value) -> String {
        format!("MCP {}：{}", self.client.server.name, self.remote_name)
    }
    async fn preview(&self, a: &Value, _c: &ToolContext) -> Option<String> {
        let t = a.to_string();
        Some(if t.chars().count() > 2000 { t.chars().take(2000).collect::<String>() + "…" } else { t })
    }
    async fn run(&self, a: &Value, _c: &ToolContext) -> Result<ToolOutput, ToolError> {
        Ok(ToolOutput::new(self.client.call(&self.remote_name, a).await?))
    }
}

/// 設定にある MCP のプログラムを起こし、道具を集める
#[derive(Default)]
pub struct MCPHub {
    inner: tokio::sync::Mutex<HubState>,
}

#[derive(Default)]
struct HubState {
    clients: HashMap<String, Arc<MCPClient>>,
    cache: HashMap<String, Vec<Arc<MCPTool>>>,
    problems: HashMap<String, String>,
}

impl MCPHub {
    pub fn new() -> Self {
        Self::default()
    }

    pub async fn tools(&self, servers: &[MCPServer]) -> Vec<Arc<dyn AgentTool>> {
        let wanted: Vec<&MCPServer> = servers.iter().filter(|s| s.enabled).collect();
        let mut st = self.inner.lock().await;
        // 設定から消えたもの・変わったものは止める
        let stale: Vec<String> = st.clients.iter().filter(|(n, c)| !wanted.iter().any(|w| &w.name == *n && **w == c.server)).map(|(n, _)| n.clone()).collect();
        for n in stale {
            if let Some(c) = st.clients.remove(&n) {
                c.stop();
            }
            st.cache.remove(&n);
        }
        let mut out: Vec<Arc<dyn AgentTool>> = vec![];
        for s in wanted {
            if let Some(t) = st.cache.get(&s.name) {
                out.extend(t.iter().map(|t| t.clone() as Arc<dyn AgentTool>));
                continue;
            }
            let started = async {
                let c = MCPClient::start(s.clone()).await?;
                match c.tools().await {
                    Ok(t) => Ok((c, t)),
                    Err(e) => {
                        c.stop();
                        Err(e)
                    }
                }
            };
            match tokio::time::timeout(Duration::from_secs(90), started).await {
                Ok(Ok((c, t))) => {
                    let t: Vec<Arc<MCPTool>> = t.into_iter().map(Arc::new).collect();
                    out.extend(t.iter().map(|t| t.clone() as Arc<dyn AgentTool>));
                    st.clients.insert(s.name.clone(), c);
                    st.cache.insert(s.name.clone(), t);
                    st.problems.remove(&s.name);
                }
                Ok(Err(e)) => {
                    st.problems.insert(s.name.clone(), e.0);
                }
                Err(_) => {
                    st.problems.insert(s.name.clone(), "The MCP server did not start in time.".into());
                }
            }
        }
        out
    }

    pub async fn problems(&self) -> HashMap<String, String> {
        self.inner.lock().await.problems.clone()
    }

    pub async fn stop_all(&self) {
        let mut st = self.inner.lock().await;
        for c in st.clients.values() {
            c.stop();
        }
        st.clients.clear();
        st.cache.clear();
    }
}
