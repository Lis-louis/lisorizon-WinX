//! MCP の道具をくれるものと話す。プログラムなら標準入出力（1 行 1 つの JSON-RPC）、住所なら HTTP（Streamable HTTP）

use crate::agent::{AgentTool, ToolContext, ToolError, ToolOutput, ToolRisk, ToolSpec};
use crate::config::MCPServer;
use async_trait::async_trait;
use futures::StreamExt;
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

const PROTOCOL: &str = "2025-06-18";

/// HTTP でつなぐときの様子
struct Http {
    client: reqwest::Client,
    url: String,
    headers: reqwest::header::HeaderMap,
    /// 相手が決めた会話の札（Mcp-Session-Id）
    session: Mutex<Option<String>>,
    /// 取り決めた版
    version: Mutex<Option<String>>,
}

impl Http {
    fn new(server: &MCPServer, url: &str) -> Result<Http, ToolError> {
        let parsed = url::Url::parse(url).map_err(|_| ToolError(format!("The MCP address {url} is not valid.")))?;
        if parsed.scheme() != "https" && parsed.scheme() != "http" {
            return Err(ToolError("The MCP address must start with https:// or http://.".into()));
        }
        let mut headers = reqwest::header::HeaderMap::new();
        for (k, v) in &server.headers {
            let name = reqwest::header::HeaderName::from_bytes(k.trim().as_bytes()).map_err(|_| ToolError(format!("Bad header name: {k}")))?;
            let value = reqwest::header::HeaderValue::from_str(v.trim()).map_err(|_| ToolError(format!("Bad header value for {k}")))?;
            headers.insert(name, value);
        }
        let client = reqwest::Client::builder()
            .connect_timeout(Duration::from_secs(20))
            .user_agent(concat!("lisorizon-winX/", env!("CARGO_PKG_VERSION")))
            .build()
            .map_err(|e| ToolError(e.to_string()))?;
        Ok(Http { client, url: url.to_string(), headers, session: Mutex::new(None), version: Mutex::new(None) })
    }

    async fn post(&self, msg: &Value) -> Result<reqwest::Response, ToolError> {
        let mut req = self
            .client
            .post(&self.url)
            .headers(self.headers.clone())
            .header("Content-Type", "application/json")
            .header("Accept", "application/json, text/event-stream")
            .body(msg.to_string());
        if let Some(s) = self.session.lock().clone() {
            req = req.header("Mcp-Session-Id", s);
        }
        if let Some(v) = self.version.lock().clone() {
            req = req.header("MCP-Protocol-Version", v);
        }
        let resp = req.send().await.map_err(|e| ToolError(format!("Could not reach the MCP server: {e}")))?;
        if let Some(s) = resp.headers().get("mcp-session-id").and_then(|v| v.to_str().ok()) {
            *self.session.lock() = Some(s.to_string());
        }
        let status = resp.status();
        if status == reqwest::StatusCode::UNAUTHORIZED || status == reqwest::StatusCode::FORBIDDEN {
            return Err(ToolError(format!("The MCP server refused access ({status}). Check the Authorization header or token.")));
        }
        if !status.is_success() {
            let body = resp.text().await.unwrap_or_default();
            return Err(ToolError(format!("The MCP server answered {status}: {}", body.chars().take(300).collect::<String>())));
        }
        Ok(resp)
    }

    async fn notify(&self, msg: &Value) -> Result<(), ToolError> {
        self.post(msg).await.map(|_| ())
    }

    /// 頼んで、同じ id の答えを待つ（JSON でも SSE でも）
    async fn request(&self, id: u64, msg: &Value) -> Result<Value, ToolError> {
        let resp = self.post(msg).await?;
        let sse = resp.headers().get("content-type").and_then(|v| v.to_str().ok()).is_some_and(|c| c.starts_with("text/event-stream"));
        if !sse {
            let v: Value = resp.json().await.map_err(|e| ToolError(format!("The MCP server sent something unreadable: {e}")))?;
            let found = match v {
                Value::Array(a) => a.into_iter().find(|m| m.get("id").and_then(Value::as_u64) == Some(id)),
                m => Some(m),
            };
            return found.map(answer).unwrap_or_else(|| Err(ToolError("The MCP server did not answer.".into())));
        }
        let mut stream = resp.bytes_stream();
        let mut buf = String::new();
        while let Some(chunk) = stream.next().await {
            let chunk = chunk.map_err(|e| ToolError(e.to_string()))?;
            buf.push_str(&String::from_utf8_lossy(&chunk));
            let normalized = buf.replace("\r\n", "\n");
            let mut rest = normalized.as_str();
            while let Some(end) = rest.find("\n\n") {
                let event = &rest[..end];
                rest = &rest[end + 2..];
                let data: String = event.lines().filter_map(|l| l.strip_prefix("data:")).map(|d| d.trim_start()).collect::<Vec<_>>().join("\n");
                if data.is_empty() {
                    continue;
                }
                if let Ok(m) = serde_json::from_str::<Value>(&data) {
                    if m.get("id").and_then(Value::as_u64) == Some(id) && m.get("method").is_none() {
                        return answer(m);
                    }
                }
            }
            buf = rest.to_string();
        }
        Err(ToolError("The MCP server closed the stream without answering.".into()))
    }
}

fn answer(msg: Value) -> Result<Value, ToolError> {
    match msg.get("error") {
        Some(e) => Err(ToolError(e["message"].as_str().unwrap_or("MCP error").to_string())),
        None => Ok(msg.get("result").cloned().unwrap_or(json!({}))),
    }
}

pub struct MCPClient {
    pub server: MCPServer,
    child: Mutex<Option<Child>>,
    stdin: tokio::sync::Mutex<Option<ChildStdin>>,
    http: Option<Http>,
    pending: Pending,
    next: AtomicU64,
}

impl MCPClient {
    pub async fn start(server: MCPServer) -> Result<Arc<Self>, ToolError> {
        if let Some(url) = server.http_url() {
            let http = Http::new(&server, url)?;
            let client = Arc::new(MCPClient {
                server: server.clone(),
                child: Mutex::new(None),
                stdin: tokio::sync::Mutex::new(None),
                http: Some(http),
                pending: Arc::new(Mutex::new(Some(HashMap::new()))),
                next: AtomicU64::new(1),
            });
            client.initialize().await?;
            return Ok(client);
        }
        if server.command.trim().is_empty() {
            return Err(ToolError(format!("The MCP server {} has no command or address.", server.name)));
        }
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
        let client = Arc::new(MCPClient { server: server.clone(), child: Mutex::new(Some(child)), stdin: tokio::sync::Mutex::new(stdin), http: None, pending: pending.clone(), next: AtomicU64::new(1) });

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
                let r = answer(msg);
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

        client.initialize().await?;
        Ok(client)
    }

    async fn initialize(&self) -> Result<(), ToolError> {
        let r = self.request("initialize", json!({"protocolVersion": PROTOCOL, "capabilities": {}, "clientInfo": {"name": "lisorizon-winX", "version": env!("CARGO_PKG_VERSION")}}), 60).await?;
        if let Some(h) = &self.http {
            *h.version.lock() = Some(r["protocolVersion"].as_str().unwrap_or(PROTOCOL).to_string());
        }
        self.send(json!({"jsonrpc": "2.0", "method": "notifications/initialized"})).await
    }

    async fn send(&self, msg: Value) -> Result<(), ToolError> {
        if let Some(h) = &self.http {
            return h.notify(&msg).await;
        }
        let mut g = self.stdin.lock().await;
        let Some(w) = g.as_mut() else { return Err(ToolError("The MCP server stopped.".into())) };
        let line = msg.to_string() + "\n";
        w.write_all(line.as_bytes()).await.map_err(|e| ToolError(e.to_string()))?;
        w.flush().await.map_err(|e| ToolError(e.to_string()))
    }

    async fn request(&self, method: &str, params: Value, timeout: u64) -> Result<Value, ToolError> {
        let id = self.next.fetch_add(1, Ordering::SeqCst);
        let msg = json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params});
        if let Some(h) = &self.http {
            return match tokio::time::timeout(Duration::from_secs(timeout), h.request(id, &msg)).await {
                Ok(r) => r,
                Err(_) => Err(ToolError("The MCP server did not answer in time.".into())),
            };
        }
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
        self.send(msg).await?;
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
        // HTTP：会話の札を返す（相手が覚えていれば）
        if let Some(h) = &self.http {
            if let Some(s) = h.session.lock().take() {
                let req = h.client.delete(&h.url).headers(h.headers.clone()).header("Mcp-Session-Id", s);
                if let Ok(rt) = tokio::runtime::Handle::try_current() {
                    rt.spawn(async move {
                        let _ = req.send().await;
                    });
                }
            }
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

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    /// とても小さな MCP の HTTP サーバー（初めは JSON、あとは SSE で答える）
    async fn serve(listener: tokio::net::TcpListener) {
        loop {
            let Ok((mut sock, _)) = listener.accept().await else { return };
            tokio::spawn(async move {
                let mut buf = vec![0u8; 65536];
                let mut got = 0;
                let body = loop {
                    let n = sock.read(&mut buf[got..]).await.unwrap_or(0);
                    if n == 0 {
                        return;
                    }
                    got += n;
                    let text = String::from_utf8_lossy(&buf[..got]).to_string();
                    if let Some(i) = text.find("\r\n\r\n") {
                        let len: usize = text.lines().find_map(|l| l.to_lowercase().strip_prefix("content-length:").map(|v| v.trim().parse().unwrap_or(0))).unwrap_or(0);
                        if text.len() >= i + 4 + len {
                            break (text[..i].to_string(), text[i + 4..i + 4 + len].to_string());
                        }
                    }
                };
                let (head, body) = body;
                let msg: Value = serde_json::from_str(&body).unwrap_or(json!({}));
                let method = msg["method"].as_str().unwrap_or("");
                let reply = |ct: &str, extra: &str, b: String| format!("HTTP/1.1 200 OK\r\nContent-Type: {ct}\r\n{extra}Content-Length: {}\r\nConnection: close\r\n\r\n{b}", b.len());
                let out = match method {
                    "initialize" => reply("application/json", "Mcp-Session-Id: s1\r\n", json!({"jsonrpc": "2.0", "id": msg["id"], "result": {"protocolVersion": "2025-06-18"}}).to_string()),
                    "notifications/initialized" => "HTTP/1.1 202 Accepted\r\nContent-Length: 0\r\nConnection: close\r\n\r\n".to_string(),
                    _ => {
                        assert!(head.to_lowercase().contains("mcp-session-id: s1"));
                        assert!(head.to_lowercase().contains("authorization: bearer t"));
                        let result = if method == "tools/list" {
                            json!({"tools": [{"name": "hello", "description": "Say hello", "inputSchema": {"type": "object"}, "annotations": {"readOnlyHint": true}}]})
                        } else {
                            json!({"content": [{"type": "text", "text": format!("hello {}", msg["params"]["arguments"]["who"].as_str().unwrap_or(""))}]})
                        };
                        let ev = format!("event: message\ndata: {}\n\n", json!({"jsonrpc": "2.0", "method": "notifications/progress"}))
                            + &format!("event: message\ndata: {}\n\n", json!({"jsonrpc": "2.0", "id": msg["id"], "result": result}));
                        reply("text/event-stream", "", ev)
                    }
                };
                let _ = sock.write_all(out.as_bytes()).await;
            });
        }
    }

    #[tokio::test]
    async fn talks_streamable_http() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        tokio::spawn(serve(listener));
        let mut headers = std::collections::BTreeMap::new();
        headers.insert("Authorization".to_string(), "Bearer t".to_string());
        let server = MCPServer { name: "web".into(), command: String::new(), args: vec![], env: Default::default(), url: Some(format!("http://127.0.0.1:{port}/mcp")), headers, enabled: true };
        let c = MCPClient::start(server).await.unwrap();
        let tools = c.tools().await.unwrap();
        assert_eq!(tools.len(), 1);
        assert_eq!(tools[0].spec().name, "web_hello");
        assert_eq!(tools[0].spec().risk, ToolRisk::Read);
        assert_eq!(c.call("hello", &json!({"who": "you"})).await.unwrap(), "hello you");
    }
}
