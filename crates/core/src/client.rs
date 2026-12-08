//! アプリの API（この PC の中）に頼む。CLI が使う

use crate::agent::{CompletionBody, ModelClient, ModelEvent, ModelStream};
use crate::context::{TaskKind, UNKNOWN};
use crate::error::APIError;
use crate::openai::FunctionCall;
use async_trait::async_trait;
use futures::StreamExt;
use parking_lot::Mutex;
use serde_json::{json, Value};
use std::collections::{BTreeMap, HashMap};
use std::time::Duration;
use tokio::sync::mpsc;

pub struct APIClient {
    pub port: u16,
    pub token: Option<String>,
    http: reqwest::Client,
    limits: Mutex<HashMap<String, u32>>,
}

impl APIClient {
    pub fn new(port: u16, token: Option<String>) -> Self {
        let http = reqwest::Client::builder()
            // 保護で止まっている間や順番待ちも待つ
            .timeout(Duration::from_secs(6 * 3600))
            .user_agent("lisorizon-cli")
            .no_proxy()
            .build()
            .expect("http client");
        APIClient { port, token, http, limits: Mutex::new(HashMap::new()) }
    }

    pub fn base(&self) -> String {
        format!("http://127.0.0.1:{}", self.port)
    }

    fn request(&self, method: reqwest::Method, path: &str, body: Option<&Value>) -> reqwest::RequestBuilder {
        let mut r = self.http.request(method, self.base() + path);
        if let Some(t) = &self.token {
            r = r.bearer_auth(t);
        }
        if let Some(b) = body {
            r = r.header("Content-Type", "application/json").body(b.to_string());
        }
        r
    }

    pub fn error(status: u16, data: &[u8]) -> APIError {
        let j: Value = serde_json::from_slice(data).unwrap_or(Value::Null);
        let mut e = APIError::new(status, j.pointer("/error/message").and_then(Value::as_str).map(String::from).unwrap_or_else(|| format!("HTTP {status}")));
        e.code = j.pointer("/error/code").and_then(Value::as_str).map(String::from);
        e
    }

    async fn send(&self, method: reqwest::Method, path: &str, body: Option<&Value>) -> anyhow::Result<Value> {
        let r = self.request(method, path, body).send().await?;
        let status = r.status().as_u16();
        let d = r.bytes().await?;
        if status != 200 {
            return Err(Self::error(status, &d).into());
        }
        Ok(serde_json::from_slice(&d).unwrap_or(Value::Null))
    }

    pub async fn get(&self, path: &str) -> anyhow::Result<Value> {
        self.send(reqwest::Method::GET, path, None).await
    }
    pub async fn post(&self, path: &str, body: Value) -> anyhow::Result<Value> {
        self.send(reqwest::Method::POST, path, Some(&body)).await
    }
    pub async fn delete(&self, path: &str) -> anyhow::Result<Value> {
        self.send(reqwest::Method::DELETE, path, None).await
    }

    /// 動いているか
    pub async fn reachable(&self) -> bool {
        self.request(reqwest::Method::GET, "/api/v1/status", None).timeout(Duration::from_secs(2)).send().await.is_ok()
    }
}

#[async_trait]
impl ModelClient for APIClient {
    async fn context_limit(&self, model: Option<&str>, task: TaskKind) -> u32 {
        let key = format!("{}/{}", model.unwrap_or(""), task.as_str());
        if let Some(v) = self.limits.lock().get(&key) {
            return *v;
        }
        let Ok(s) = self.get("/api/v1/status").await else { return UNKNOWN };
        let models = s["models"].as_array().cloned().unwrap_or_default();
        let m = models.iter().find(|m| m["id"].as_str() == model).or_else(|| models.iter().find(|m| m["state"].as_str() != Some("not_loaded")));
        let Some(v) = m.and_then(|m| m["context"][task.as_str()].as_u64()) else { return UNKNOWN };
        self.limits.lock().insert(key, v as u32);
        v as u32
    }

    fn complete(&self, body: CompletionBody) -> ModelStream {
        let (tx, rx) = mpsc::channel(64);
        let req = self.request(reqwest::Method::POST, "/v1/chat/completions", Some(&body.json(true)));
        tokio::spawn(async move {
            let run = async {
                let r = req.send().await?;
                let status = r.status().as_u16();
                if status != 200 {
                    let d = r.bytes().await.unwrap_or_default();
                    return Err(anyhow::Error::from(Self::error(status, &d)));
                }
                let mut parser = SSEParser::default();
                let mut stream = r.bytes_stream();
                let mut buf: Vec<u8> = vec![];
                'outer: while let Some(chunk) = stream.next().await {
                    buf.extend_from_slice(&chunk?);
                    while let Some(nl) = buf.iter().position(|b| *b == b'\n') {
                        let line: Vec<u8> = buf.drain(..=nl).collect();
                        let line = String::from_utf8_lossy(&line).trim_end().to_string();
                        for e in parser.push(&line)? {
                            if tx.send(Ok(e)).await.is_err() {
                                return Ok(());
                            }
                        }
                        if parser.done {
                            break 'outer;
                        }
                    }
                }
                for e in parser.finish() {
                    let _ = tx.send(Ok(e)).await;
                }
                Ok(())
            };
            tokio::select! {
                r = run => if let Err(e) = r { let _ = tx.send(Err(e)).await; },
                _ = tx.closed() => {}
            }
        });
        rx
    }
}

/// /v1/chat/completions の少しずつの返事を読む
#[derive(Default)]
pub struct SSEParser {
    calls: BTreeMap<u64, (String, String, String)>,
    model: String,
    reason: Option<String>,
    prompt_tokens: u32,
    speed: f64,
    pub done: bool,
}

impl SSEParser {
    pub fn push(&mut self, line: &str) -> anyhow::Result<Vec<ModelEvent>> {
        let Some(payload) = line.strip_prefix("data:") else { return Ok(vec![]) };
        let payload = payload.trim();
        if payload == "[DONE]" {
            self.done = true;
            return Ok(vec![]);
        }
        let Ok(j) = serde_json::from_str::<Value>(payload) else { return Ok(vec![]) };
        if let Some(e) = j.get("error") {
            let mut err = APIError::new(400, e["message"].as_str().unwrap_or("error"));
            err.code = e["code"].as_str().map(String::from);
            return Err(err.into());
        }
        if let Some(m) = j["model"].as_str() {
            self.model = m.into();
        }
        if let Some(u) = j.get("usage").filter(|u| u.is_object()) {
            if let Some(p) = u["prompt_tokens"].as_u64() {
                self.prompt_tokens = p as u32;
            }
            if let Some(s) = u["tokens_per_second"].as_f64() {
                self.speed = s;
            }
        }
        let mut out = vec![];
        let Some(c) = j["choices"].as_array().and_then(|c| c.first()) else { return Ok(out) };
        let d = &c["delta"];
        if let Some(t) = d["reasoning_content"].as_str().filter(|t| !t.is_empty()) {
            out.push(ModelEvent::Reasoning(t.into()));
        }
        if let Some(t) = d["content"].as_str().filter(|t| !t.is_empty()) {
            out.push(ModelEvent::Text(t.into()));
        }
        if let Some(tc) = d["tool_calls"].as_array() {
            for (n, t) in tc.iter().enumerate() {
                let i = t["index"].as_u64().unwrap_or(n as u64);
                let cur = self.calls.entry(i).or_default();
                if let Some(id) = t["id"].as_str() {
                    cur.0 = id.into();
                }
                if let Some(name) = t.pointer("/function/name").and_then(Value::as_str) {
                    cur.1 += name;
                }
                if let Some(a) = t.pointer("/function/arguments").and_then(Value::as_str) {
                    cur.2 += a;
                }
            }
        }
        if let Some(r) = c["finish_reason"].as_str() {
            self.reason = Some(r.into());
        }
        Ok(out)
    }

    pub fn finish(&self) -> Vec<ModelEvent> {
        let mut out = vec![];
        let calls: Vec<FunctionCall> = self
            .calls
            .iter()
            .filter(|(_, c)| !c.1.is_empty())
            .map(|(k, c)| FunctionCall { id: if c.0.is_empty() { format!("call_{k}") } else { c.0.clone() }, name: c.1.clone(), arguments: if c.2.is_empty() { "{}".into() } else { c.2.clone() } })
            .collect();
        if !calls.is_empty() {
            out.push(ModelEvent::ToolCalls(calls));
        }
        out.push(ModelEvent::Finished { model: self.model.clone(), reason: self.reason.clone().unwrap_or_else(|| "stop".into()), prompt_tokens: self.prompt_tokens, tokens_per_second: self.speed });
        out
    }
}

/// 送る本文を作る（テスト用にも使う）
pub fn chat_body(model: &str, text: &str) -> Value {
    json!({"model": model, "messages": [{"role": "user", "content": text}]})
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_stream() {
        let mut p = SSEParser::default();
        let mut ev = vec![];
        for l in [
            r#"data: {"model":"m","choices":[{"delta":{"reasoning_content":"hm"}}]}"#,
            r#"data: {"choices":[{"delta":{"content":"Hi"}}]}"#,
            r#"data: {"choices":[{"delta":{"tool_calls":[{"index":0,"id":"c1","function":{"name":"calc","arguments":"{\"a\""}}]}}]}"#,
            r#"data: {"choices":[{"delta":{"tool_calls":[{"index":0,"function":{"arguments":":1}"}}]},"finish_reason":"tool_calls"}]}"#,
            r#"data: {"choices":[],"usage":{"prompt_tokens":12,"tokens_per_second":30.5}}"#,
            "data: [DONE]",
        ] {
            ev.extend(p.push(l).unwrap());
        }
        assert!(p.done);
        ev.extend(p.finish());
        assert_eq!(ev[0], ModelEvent::Reasoning("hm".into()));
        assert_eq!(ev[1], ModelEvent::Text("Hi".into()));
        assert_eq!(ev[2], ModelEvent::ToolCalls(vec![FunctionCall { id: "c1".into(), name: "calc".into(), arguments: "{\"a\":1}".into() }]));
        assert_eq!(ev[3], ModelEvent::Finished { model: "m".into(), reason: "tool_calls".into(), prompt_tokens: 12, tokens_per_second: 30.5 });
    }

    #[test]
    fn stream_errors() {
        let mut p = SSEParser::default();
        assert!(p.push(r#"data: {"error":{"message":"too long","code":"context_length_exceeded"}}"#).is_err());
    }
}
