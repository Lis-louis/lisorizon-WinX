//! OpenAI の形の頼みと返事

use crate::context::TaskKind;
use crate::error::APIError;
use base64::Engine as _;
use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};
use std::collections::HashMap;

/// 道具の呼び出し（返事の中のもの・会話の履歴の中のもの）。arguments は JSON の文
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct FunctionCall {
    pub id: String,
    pub name: String,
    pub arguments: String,
}

impl FunctionCall {
    pub fn json(&self) -> Value {
        json!({"id": self.id, "type": "function", "function": {"name": self.name, "arguments": self.arguments}})
    }
}

/// 埋め込みの頼み（POST /v1/embeddings。OpenAI と同じ形）
#[derive(Clone, Debug, PartialEq)]
pub struct EmbeddingRequest {
    pub model: Option<String>,
    pub input: Vec<String>,
    /// 返す数の個数。モデルの数より少なければ、前から切って長さを 1 にそろえ直す
    pub dimensions: Option<usize>,
    /// 数の並びではなく、base64（little-endian の float32）で返す
    pub base64: bool,
}

/// 長さを 1 にそろえる
pub fn unit(mut v: Vec<f32>) -> Vec<f32> {
    let n = v.iter().map(|x| x * x).sum::<f32>().sqrt();
    if n > 0.0 {
        v.iter_mut().for_each(|x| *x /= n);
    }
    v
}

impl EmbeddingRequest {
    /// 1 回に受ける文の数の上限
    pub const MAX_INPUTS: usize = 256;

    pub fn from_json(data: &[u8]) -> Result<Self, APIError> {
        let mut b: Value = serde_json::from_slice(data).ok().filter(Value::is_object).ok_or_else(|| bad("body must be a JSON object"))?;
        b.as_object_mut().unwrap().retain(|_, x| !x.is_null());
        let model = match b.get("model") {
            None => None,
            Some(m) => Some(m.as_str().filter(|s| !s.is_empty()).ok_or_else(|| bad("model must be a model id"))?.to_string()),
        };
        let input: Vec<String> = match b.get("input") {
            Some(Value::String(s)) => vec![s.clone()],
            Some(Value::Array(l)) if !l.is_empty() && l.iter().all(Value::is_string) => l.iter().filter_map(|x| x.as_str().map(String::from)).collect(),
            Some(_) => return Err(bad("input must be a string or an array of strings")),
            None => return Err(bad("input is required (a string or an array of strings)")),
        };
        if input.len() > Self::MAX_INPUTS {
            return Err(bad(format!("input can have at most {} items", Self::MAX_INPUTS)));
        }
        let dimensions = match b.get("dimensions") {
            None => None,
            Some(d) => Some(d.as_u64().filter(|n| *n > 0).ok_or_else(|| bad("dimensions must be a positive integer"))? as usize),
        };
        let base64 = match b.get("encoding_format").map(|f| f.as_str()) {
            None | Some(Some("float")) => false,
            Some(Some("base64")) => true,
            _ => return Err(bad("encoding_format must be float or base64")),
        };
        Ok(EmbeddingRequest { model, input, dimensions, base64 })
    }

    pub fn reply(&self, model: &str, vectors: Vec<Vec<f32>>, tokens: usize) -> Value {
        let data: Vec<Value> = vectors
            .into_iter()
            .enumerate()
            .map(|(i, mut v)| {
                if let Some(n) = self.dimensions.filter(|n| *n < v.len()) {
                    v.truncate(n);
                    v = unit(v);
                }
                let e = if self.base64 { json!(base64::engine::general_purpose::STANDARD.encode(v.iter().flat_map(|x| x.to_le_bytes()).collect::<Vec<u8>>())) } else { json!(v) };
                json!({"object": "embedding", "index": i, "embedding": e})
            })
            .collect();
        json!({"object": "list", "model": model, "data": data, "usage": {"prompt_tokens": tokens, "total_tokens": tokens}})
    }
}

/// 会話の 1 つの発言
#[derive(Clone, Debug, PartialEq, Default)]
pub struct ChatTurn {
    pub role: String,
    pub content: String,
    /// 画像（data: URL から取り出した中身）
    pub images: Vec<Vec<u8>>,
    /// assistant が出した道具の呼び出し
    pub tool_calls: Vec<FunctionCall>,
    /// role が tool のとき、どの呼び出しへの答えか
    pub tool_call_id: Option<String>,
    pub name: Option<String>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct ChatRequest {
    pub model: Option<String>,
    pub messages: Vec<ChatTurn>,
    /// 道具の定義（OpenAI の形のまま）
    pub tools: Vec<Value>,
    /// テンプレートに渡す値（chat_template_kwargs と reasoning_effort）
    pub template_context: Map<String, Value>,
    pub max_tokens: Option<u32>,
    pub temperature: f32,
    pub top_p: f32,
    pub stop: Vec<String>,
    pub stream: bool,
    pub include_usage: bool,
    /// 頼みの種類（lisorizon だけの "lisorizon_task"。無ければ作業として大きい上限を使う）
    pub task: TaskKind,
    /// 入力の長さの上限（字句数）。受け口がモデルとメモリから決める
    pub context_limit: Option<u32>,
}

/// 画像 1 枚の上限（バイト）
pub const MAX_IMAGE_BYTES: usize = 20 * 1024 * 1024;
const IMAGE_TYPES: [&str; 4] = ["image/png", "image/jpeg", "image/webp", "image/gif"];

fn bad(m: impl Into<String>) -> APIError {
    APIError::new(400, m)
}

impl ChatRequest {
    pub fn has_images(&self) -> bool {
        self.messages.iter().any(|m| !m.images.is_empty())
    }

    pub fn from_json(data: &[u8]) -> Result<Self, APIError> {
        let v: Value = serde_json::from_slice(data).map_err(|_| bad("body must be a JSON object"))?;
        Self::from_value(&v)
    }

    pub fn from_value(v: &Value) -> Result<Self, APIError> {
        let body = v.as_object().ok_or_else(|| bad("body must be a JSON object"))?;
        let raw = body.get("messages").and_then(Value::as_array).filter(|a| !a.is_empty()).ok_or_else(|| bad("messages is required"))?;
        let messages = raw.iter().map(Self::turn).collect::<Result<Vec<_>, _>>()?;
        let mut tools = vec![];
        if let Some(list) = body.get("tools").filter(|v| !v.is_null()) {
            let list = list.as_array().ok_or_else(|| bad("tools must be an array"))?;
            for t in list {
                let ok = t.get("type").and_then(Value::as_str) == Some("function")
                    && t.pointer("/function/name").and_then(Value::as_str).map(|s| !s.is_empty()).unwrap_or(false);
                if !ok {
                    return Err(bad("each tool must be {\"type\": \"function\", \"function\": {\"name\": ...}}"));
                }
                tools.push(t.clone());
            }
        }
        if let Some(choice) = body.get("tool_choice").filter(|v| !v.is_null()) {
            match choice.as_str() {
                Some("none") => tools.clear(),
                Some("auto") => {}
                _ => return Err(bad("tool_choice supports only \"auto\" and \"none\"")),
            }
        }
        let mut context = Map::new();
        if let Some(kwargs) = body.get("chat_template_kwargs").filter(|v| !v.is_null()) {
            let kwargs = kwargs.as_object().ok_or_else(|| bad("chat_template_kwargs must be an object"))?;
            for (k, v) in kwargs {
                context.insert(k.clone(), v.clone());
            }
        }
        if let Some(effort) = body.get("reasoning_effort").filter(|v| !v.is_null()) {
            match effort.as_str() {
                Some(e @ ("low" | "medium" | "high")) => {
                    context.insert("reasoning_effort".into(), json!(e));
                }
                _ => return Err(bad("reasoning_effort must be low, medium or high")),
            }
        }
        let number = |key: &str, lo: f64, hi: f64| -> Result<Option<f64>, APIError> {
            match body.get(key) {
                None | Some(Value::Null) => Ok(None),
                Some(Value::Number(n)) => {
                    let x = n.as_f64().unwrap_or(f64::NAN);
                    if x >= lo && x <= hi { Ok(Some(x)) } else { Err(bad(format!("{key} is out of range"))) }
                }
                _ => Err(bad(format!("{key} is out of range"))),
            }
        };
        let max_tokens = match number("max_completion_tokens", 1.0, 1_000_000.0)? {
            Some(x) => Some(x),
            None => number("max_tokens", 1.0, 1_000_000.0)?,
        }
        .map(|x| x as u32);
        let temperature = number("temperature", 0.0, 2.0)?.unwrap_or(0.7) as f32;
        let top_p = number("top_p", 0.0, 1.0)?.unwrap_or(1.0) as f32;
        let mut stop: Vec<String> = match body.get("stop") {
            Some(Value::String(s)) => vec![s.clone()],
            Some(Value::Array(a)) => a.iter().filter_map(|x| x.as_str().map(String::from)).collect(),
            _ => vec![],
        };
        stop.retain(|s| !s.is_empty());
        let task = match body.get("lisorizon_task") {
            None | Some(Value::Null) => TaskKind::Work,
            Some(Value::String(s)) if s == "chat" => TaskKind::Chat,
            Some(Value::String(s)) if s == "work" => TaskKind::Work,
            _ => return Err(bad("lisorizon_task must be chat or work")),
        };
        Ok(ChatRequest {
            model: body.get("model").and_then(Value::as_str).filter(|s| !s.is_empty()).map(String::from),
            messages,
            tools,
            template_context: context,
            max_tokens,
            temperature,
            top_p,
            stop,
            stream: body.get("stream").and_then(Value::as_bool).unwrap_or(false),
            include_usage: body.get("stream_options").and_then(|o| o.get("include_usage")).and_then(Value::as_bool).unwrap_or(false),
            task,
            context_limit: None,
        })
    }

    fn turn(m: &Value) -> Result<ChatTurn, APIError> {
        let role = m.get("role").and_then(Value::as_str).filter(|r| ["system", "developer", "user", "assistant", "tool"].contains(r))
            .ok_or_else(|| bad("unsupported role"))?;
        let mut turn = ChatTurn { role: if role == "developer" { "system".into() } else { role.into() }, ..Default::default() };
        match m.get("content") {
            Some(Value::String(s)) => turn.content = s.clone(),
            Some(Value::Array(parts)) => {
                for p in parts {
                    match p.get("type").and_then(Value::as_str) {
                        Some("text") => {
                            let t = p.get("text").and_then(Value::as_str).ok_or_else(|| bad("text content needs text"))?;
                            turn.content.push_str(t);
                        }
                        Some("image_url") => {
                            if role != "user" {
                                return Err(bad("images are allowed only in user messages"));
                            }
                            let url = p.pointer("/image_url/url").and_then(Value::as_str).or_else(|| p.get("image_url").and_then(Value::as_str));
                            turn.images.push(image(url)?);
                        }
                        _ => return Err(bad("only text and image_url content are supported")),
                    }
                }
            }
            None | Some(Value::Null) => {
                // 道具を呼んだだけの assistant の発言は、中身が空でよい
                if role != "assistant" {
                    return Err(bad("content is required"));
                }
            }
            _ => return Err(bad("content must be text or an array of parts")),
        }
        if role == "assistant" {
            if let Some(calls) = m.get("tool_calls").filter(|v| !v.is_null()) {
                let calls = calls.as_array().ok_or_else(|| bad("tool_calls must be an array"))?;
                for c in calls {
                    let f = c.get("function").ok_or_else(|| bad("tool_calls need function.name"))?;
                    let name = f.get("name").and_then(Value::as_str).ok_or_else(|| bad("tool_calls need function.name"))?;
                    let args = match f.get("arguments") {
                        Some(Value::String(s)) => s.clone(),
                        Some(Value::Null) | None => "{}".into(),
                        Some(o) => o.to_string(),
                    };
                    turn.tool_calls.push(FunctionCall { id: c.get("id").and_then(Value::as_str).unwrap_or("").into(), name: name.into(), arguments: args });
                }
            }
        }
        if role == "tool" {
            turn.tool_call_id = m.get("tool_call_id").and_then(Value::as_str).map(String::from);
        }
        turn.name = m.get("name").and_then(Value::as_str).map(String::from);
        Ok(turn)
    }
}

/// 画像は data: URL だけ。この PC のファイルやネットの画像は読まない
pub fn image(url: Option<&str>) -> Result<Vec<u8>, APIError> {
    let url = url.unwrap_or("");
    let (Some(rest), Some(comma)) = (url.strip_prefix("data:"), url.find(',')) else {
        return Err(bad("images must be data: URLs (base64). Files and web addresses are not read"));
    };
    let head = url[5..comma].to_lowercase();
    let parts: Vec<&str> = head.split(';').collect();
    if !IMAGE_TYPES.contains(&parts[0]) || !parts.contains(&"base64") {
        return Err(bad("images must be base64 PNG, JPEG, WebP or GIF"));
    }
    let _ = rest;
    let payload = &url[comma + 1..];
    if payload.len() > MAX_IMAGE_BYTES / 3 * 4 + 4 {
        return Err(bad("the image is too large or not valid base64"));
    }
    let data = decode_base64(payload).ok_or_else(|| bad("the image is too large or not valid base64"))?;
    if data.is_empty() {
        return Err(bad("the image is too large or not valid base64"));
    }
    Ok(data)
}

/// base64 を読む（空白と終わりの = のあるなしは気にしない）
pub fn decode_base64(text: &str) -> Option<Vec<u8>> {
    use base64::engine::{general_purpose::GeneralPurposeConfig, DecodePaddingMode, GeneralPurpose};
    let engine = GeneralPurpose::new(&base64::alphabet::STANDARD, GeneralPurposeConfig::new().with_decode_padding_mode(DecodePaddingMode::Indifferent));
    let cleaned: String = text.chars().filter(|c| !c.is_whitespace()).collect();
    engine.decode(cleaned).ok()
}

/// 止める言葉を、区切れて届いても外に出さずに見つける
#[derive(Clone, Debug, Default)]
pub struct StopFilter {
    stops: Vec<String>,
    held: String,
    pub stopped: bool,
}

impl StopFilter {
    pub fn new(stops: Vec<String>) -> Self {
        StopFilter { stops, held: String::new(), stopped: false }
    }

    pub fn push(&mut self, text: &str) -> String {
        if self.stopped {
            return String::new();
        }
        self.held.push_str(text);
        if let Some(hit) = self.stops.iter().filter_map(|s| self.held.find(s.as_str())).min() {
            self.stopped = true;
            let out = self.held[..hit].to_string();
            self.held.clear();
            return out;
        }
        let mut keep = 0usize;
        for s in &self.stops {
            // 止める言葉の頭（文字の区切りで）が、たまった文の終わりにあれば残す
            let chars: Vec<(usize, char)> = s.char_indices().collect();
            for n in (1..chars.len()).rev() {
                let prefix = &s[..chars[n].0];
                if self.held.ends_with(prefix) {
                    keep = keep.max(prefix.len());
                    break;
                }
            }
        }
        let cut = self.held.len() - keep;
        let out = self.held[..cut].to_string();
        self.held = self.held[cut..].to_string();
        out
    }

    pub fn finish(&mut self) -> String {
        let rest = std::mem::take(&mut self.held);
        if self.stopped { String::new() } else { rest }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Default)]
pub struct Usage {
    pub prompt: u32,
    pub completion: u32,
}

impl Usage {
    pub fn json(&self) -> Value {
        json!({"prompt_tokens": self.prompt, "completion_tokens": self.completion, "total_tokens": self.prompt + self.completion})
    }
}

/// 返事の JSON を作る
pub mod out {
    use super::*;

    pub fn models(list: &[(String, bool)]) -> Value {
        json!({"object": "list", "data": list.iter().map(|(id, loaded)| json!({"id": id, "object": "model", "created": 0, "owned_by": "local", "loaded": loaded})).collect::<Vec<_>>()})
    }

    pub fn completion(id: &str, model: &str, created: i64, text: &str, reasoning: &str, finish: &str, usage: Usage, calls: &[FunctionCall]) -> Value {
        let mut message = json!({"role": "assistant", "content": text});
        if !reasoning.is_empty() {
            message["reasoning_content"] = json!(reasoning);
        }
        if !calls.is_empty() {
            message["tool_calls"] = Value::Array(calls.iter().map(FunctionCall::json).collect());
        }
        json!({"id": id, "object": "chat.completion", "created": created, "model": model, "usage": usage.json(),
               "choices": [{"index": 0, "message": message, "finish_reason": finish}]})
    }

    /// 少しずつ返すときの 1 回分（Server-Sent Events）
    pub fn event(body: &Value) -> String {
        format!("data: {body}\n\n")
    }
    pub const DONE: &str = "data: [DONE]\n\n";

    pub fn chunk(id: &str, model: &str, created: i64, delta: Value, finish: Option<&str>) -> String {
        event(&json!({"id": id, "object": "chat.completion.chunk", "created": created, "model": model,
                      "choices": [{"index": 0, "delta": delta, "finish_reason": finish}]}))
    }

    pub fn tool_calls_delta(calls: &[FunctionCall]) -> Value {
        json!({"tool_calls": calls.iter().enumerate().map(|(i, c)| { let mut j = c.json(); j["index"] = json!(i); j }).collect::<Vec<_>>()})
    }

    pub fn usage_chunk(id: &str, model: &str, created: i64, usage: Usage, tokens_per_second: Option<f64>) -> String {
        let mut u = usage.json();
        if let Some(s) = tokens_per_second.filter(|s| s.is_finite()) {
            u["tokens_per_second"] = json!((s * 10.0).round() / 10.0);
        }
        event(&json!({"id": id, "object": "chat.completion.chunk", "created": created, "model": model, "choices": [], "usage": u}))
    }
}

/// ブラウザで開いた悪いサイトから AI を動かされないようにする
pub fn request_rejection(method: &str, headers: &HashMap<String, Vec<String>>, port: u16) -> Option<&'static str> {
    let one = |name: &str| -> Result<Option<&str>, ()> {
        match headers.get(name) {
            None => Ok(None),
            Some(v) if v.len() == 1 => Ok(Some(v[0].as_str())),
            Some(_) => Err(()),
        }
    };
    // 同じ大事な見出しが 2 つあると、読み方が分かれて危ない
    for h in ["host", "content-length", "origin"] {
        if one(h).is_err() {
            return Some("duplicate header");
        }
    }
    let hosts: Vec<String> = ["127.0.0.1", "localhost", "[::1]"].iter().flat_map(|h| [h.to_string(), format!("{h}:{port}")]).collect();
    match one("host").ok().flatten() {
        Some(h) if hosts.contains(&h.to_lowercase()) => {}
        _ => return Some("host not allowed"),
    }
    if headers.contains_key("origin") {
        return Some("browser origins are not allowed");
    }
    if let Some(Some(site)) = one("sec-fetch-site").ok() {
        if site != "none" {
            return Some("browser requests are not allowed");
        }
    }
    if headers.contains_key("transfer-encoding") {
        return Some("Content-Length is required");
    }
    if method == "POST" {
        let t = one("content-type").ok().flatten().unwrap_or("").split(';').next().unwrap_or("").trim().to_lowercase();
        if t != "application/json" {
            return Some("Content-Type must be application/json");
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn embedding_requests() {
        let r = EmbeddingRequest::from_json(br#"{"input":"a","dimensions":2,"model":null}"#).unwrap();
        assert_eq!((r.model.clone(), r.input.len(), r.dimensions, r.base64), (None, 1, Some(2), false));
        let v = r.reply("m", vec![vec![3.0, 4.0, 9.0]], 5);
        assert_eq!(v["data"][0]["embedding"].as_array().unwrap().iter().map(|x| (x.as_f64().unwrap() * 10.0).round()).collect::<Vec<_>>(), [6.0, 8.0]);
        assert_eq!(v["usage"]["total_tokens"], 5);
        let r = EmbeddingRequest::from_json(br#"{"input":["a","b"],"encoding_format":"base64"}"#).unwrap();
        assert_eq!(r.reply("m", vec![vec![1.0], vec![0.0]], 2)["data"][0]["embedding"], "AACAPw==");
        for b in ["[]", "{}", r#"{"input":[]}"#, r#"{"input":[1]}"#, r#"{"input":"a","dimensions":0}"#, r#"{"input":"a","encoding_format":"x"}"#] {
            assert!(EmbeddingRequest::from_json(b.as_bytes()).is_err(), "{b}");
        }
    }

    #[test]
    fn parses_requests() {
        let r = ChatRequest::from_json(br#"{"model":"m","messages":[{"role":"developer","content":"be nice"},{"role":"user","content":[{"type":"text","text":"hi"},{"type":"image_url","image_url":{"url":"data:image/png;base64,iVBORw0KGgo="}}]},{"role":"assistant","content":null,"tool_calls":[{"id":"c1","type":"function","function":{"name":"f","arguments":{"a":1}}}]},{"role":"tool","tool_call_id":"c1","content":"ok"}],"max_tokens":20,"stop":"END","stream":true,"stream_options":{"include_usage":true},"reasoning_effort":"low","lisorizon_task":"chat"}"#).unwrap();
        assert_eq!(r.messages[0].role, "system");
        assert_eq!(r.messages[1].images[0].len(), 8);
        assert_eq!(r.messages[2].tool_calls[0].arguments, r#"{"a":1}"#);
        assert_eq!(r.messages[3].tool_call_id.as_deref(), Some("c1"));
        assert_eq!(r.max_tokens, Some(20));
        assert_eq!(r.stop, vec!["END"]);
        assert!(r.stream && r.include_usage);
        assert_eq!(r.task, TaskKind::Chat);
        assert_eq!(r.template_context["reasoning_effort"], "low");
    }

    #[test]
    fn rejects_bad_requests() {
        assert!(ChatRequest::from_json(b"[]").is_err());
        assert!(ChatRequest::from_json(br#"{"messages":[]}"#).is_err());
        assert!(ChatRequest::from_json(br#"{"messages":[{"role":"user","content":"x"}],"temperature":3}"#).is_err());
        assert!(ChatRequest::from_json(br#"{"messages":[{"role":"user","content":[{"type":"image_url","image_url":{"url":"https://x/y.png"}}]}]}"#).is_err());
        assert!(ChatRequest::from_json(br#"{"messages":[{"role":"user","content":"x"}],"tool_choice":"required"}"#).is_err());
    }

    #[test]
    fn stop_filter_holds_partial_matches() {
        let mut f = StopFilter::new(vec!["STOP".into()]);
        assert_eq!(f.push("hello ST"), "hello ");
        assert_eq!(f.push("OP more"), "");
        assert!(f.stopped);
        let mut g = StopFilter::new(vec!["##".into()]);
        assert_eq!(g.push("a#"), "a");
        assert_eq!(g.push("b"), "#b");
        assert_eq!(g.finish(), "");
        let mut h = StopFilter::new(vec!["終わり".into()]);
        assert_eq!(h.push("これで終"), "これで");
        assert_eq!(h.finish(), "終");
    }

    #[test]
    fn guards_requests() {
        let mut h: HashMap<String, Vec<String>> = HashMap::new();
        h.insert("host".into(), vec!["127.0.0.1:8081".into()]);
        h.insert("content-type".into(), vec!["application/json; charset=utf-8".into()]);
        assert_eq!(request_rejection("POST", &h, 8081), None);
        h.insert("origin".into(), vec!["https://evil.example".into()]);
        assert!(request_rejection("POST", &h, 8081).is_some());
        h.remove("origin");
        h.insert("host".into(), vec!["evil.example".into()]);
        assert_eq!(request_rejection("GET", &h, 8081), Some("host not allowed"));
    }
}
