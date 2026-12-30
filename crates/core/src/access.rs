//! アプリごとの鍵。鍵そのものは保存せず、SHA-256 だけを持つ（作ったときに一度だけ見せる）。

use crate::error::APIError;
use crate::scheduling::Priority;
use base64::Engine as _;
use chrono::{DateTime, Utc};
use rand::RngCore;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sha2::{Digest, Sha256};
use uuid::Uuid;

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct APIKey {
    pub id: Uuid,
    /// どのアプリの鍵か（利用者が付ける名前）
    pub name: String,
    pub hash: String,
    /// 鍵の終わりの 4 文字（見分ける用）
    pub hint: String,
    pub priority: Priority,
    /// モデルの読み込み・降ろすを頼めるか
    pub can_manage: bool,
    pub created: DateTime<Utc>,
    /// 頼みに書いたモデルを自動で読み込んでよいか（None なら設定の「名前で読み込む」に従う。新しい鍵は false）
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub auto_load: Option<bool>,
    /// 使ってよいモデル（None ならすべて）
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub models: Option<Vec<String>>,
    /// 1 回の返事の長さの上限（字句。None なら上限なし）
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_tokens: Option<u32>,
}

impl APIKey {
    /// 新しい鍵を作る。secret は利用者に一度だけ見せ、保存しない
    pub fn make(name: &str, priority: Priority, can_manage: bool) -> (APIKey, String) {
        let mut bytes = [0u8; 32];
        rand::thread_rng().fill_bytes(&mut bytes);
        let secret = format!("lsk-{}", base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(bytes));
        let key = APIKey {
            id: Uuid::new_v4(),
            name: name.to_string(),
            hash: Self::digest(&secret),
            hint: secret[secret.len() - 4..].to_string(),
            priority,
            can_manage,
            created: Utc::now(),
            // 新しい鍵は、すでに読み込んだモデルだけ使える（勝手に大きなモデルを読み込ませない）
            auto_load: Some(false),
            models: None,
            max_tokens: None,
        };
        (key, secret)
    }

    pub fn digest(secret: &str) -> String {
        let d = Sha256::digest(secret.as_bytes());
        d.iter().map(|b| format!("{b:02x}")).collect()
    }
}

/// 頼んできた相手
#[derive(Clone, Debug, PartialEq)]
pub struct Caller {
    /// 鍵の名前（鍵なしなら None）
    pub name: Option<String>,
    pub priority: Priority,
    pub can_manage: bool,
    pub auto_load: Option<bool>,
    pub models: Option<Vec<String>>,
    pub max_tokens: Option<u32>,
}

impl Caller {
    /// 頼みの数や順番を数えるときの名前
    pub fn owner(&self) -> String {
        self.name.as_ref().map(|n| format!("key:{n}")).unwrap_or_else(|| "anonymous".into())
    }
    /// このモデルを使ってよいか
    pub fn may_use(&self, model: &str) -> bool {
        self.models.as_ref().map(|m| m.iter().any(|x| x == model)).unwrap_or(true)
    }
}

/// Authorization の見出しから相手を決める。
/// - required が false なら、鍵が無くても通す（正しい鍵があれば、その優先度を使う）。
/// - required が true なら、正しい鍵が要る。
pub fn caller(authorization: Option<&str>, keys: &[APIKey], required: bool) -> Result<Caller, APIError> {
    let anonymous = Caller { name: None, priority: Priority::Normal, can_manage: !required, auto_load: None, models: None, max_tokens: None };
    let header = authorization.map(str::trim).unwrap_or("");
    if header.is_empty() {
        if required {
            return Err(APIError::new(401, "an API key is required (Authorization: Bearer <key>)"));
        }
        return Ok(anonymous);
    }
    let mut parts = header.splitn(2, ' ');
    let scheme = parts.next().unwrap_or("");
    let Some(token) = parts.next().filter(|_| scheme.eq_ignore_ascii_case("bearer")) else {
        if required {
            return Err(APIError::new(401, "use Authorization: Bearer <key>"));
        }
        return Ok(anonymous);
    };
    let hash = APIKey::digest(token.trim());
    if let Some(k) = keys.iter().find(|k| k.hash == hash) {
        return Ok(Caller {
            name: Some(k.name.clone()),
            priority: k.priority,
            can_manage: k.can_manage,
            auto_load: k.auto_load,
            models: k.models.clone(),
            max_tokens: k.max_tokens,
        });
    }
    // 鍵の要らない設定でも、間違った鍵は断る（設定の誤りに気づけるように）
    Err(APIError::new(401, "the API key is not valid"))
}

/// 管理の頼み（読み込む・降ろす）の本文から、モデルの名前を読む
/// メモリを空ける頼み（POST /api/v1/memory/reclaim）。need_gb を書かなければ、登録したものを全部閉じる
pub fn reclaim_need(body: &[u8]) -> Result<Option<f64>, APIError> {
    if body.is_empty() {
        return Ok(None);
    }
    let v: Value = serde_json::from_slice(body).map_err(|_| APIError::new(400, "body must be a JSON object"))?;
    let Some(o) = v.as_object() else { return Err(APIError::new(400, "body must be a JSON object")) };
    match o.get("need_gb") {
        None | Some(Value::Null) => Ok(None),
        Some(n) => match n.as_f64() {
            Some(x) if x.is_finite() && x > 0.0 => Ok(Some(x)),
            _ => Err(APIError::new(400, "need_gb must be a positive number")),
        },
    }
}

/// Web を探す・ページを読む頼み（POST /api/v1/web/search・/api/v1/web/fetch）
#[derive(Debug, Clone, PartialEq)]
pub enum WebRequest {
    Search(String),
    Fetch(String),
}

impl WebRequest {
    pub fn search(body: &[u8]) -> Result<Self, APIError> {
        text_field(body, "query", 500).map(Self::Search)
    }
    pub fn fetch(body: &[u8]) -> Result<Self, APIError> {
        text_field(body, "url", 4000).map(Self::Fetch)
    }
}

fn text_field(body: &[u8], name: &str, limit: usize) -> Result<String, APIError> {
    let v: Value = serde_json::from_slice(body).unwrap_or_default();
    let Some(o) = v.as_object() else { return Err(APIError::new(400, "body must be a JSON object")) };
    let Some(s) = o.get(name).and_then(Value::as_str).map(str::trim).filter(|s| !s.is_empty()) else {
        return Err(APIError::new(400, format!("{name} is required")));
    };
    if s.chars().count() > limit {
        return Err(APIError::new(400, format!("{name} is too long")));
    }
    Ok(s.to_string())
}

pub fn manage_model(body: &[u8]) -> Result<Option<String>, APIError> {
    if body.is_empty() {
        return Ok(None);
    }
    let v: Value = serde_json::from_slice(body).map_err(|_| APIError::new(400, "body must be a JSON object"))?;
    let Some(o) = v.as_object() else { return Err(APIError::new(400, "body must be a JSON object")) };
    match o.get("model") {
        None | Some(Value::Null) => Ok(None),
        Some(Value::String(s)) if !s.is_empty() => Ok(Some(s.clone())),
        _ => Err(APIError::new(400, "model must be a model id")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keys_and_callers() {
        let (k, secret) = APIKey::make("editor", Priority::High, false);
        assert!(secret.starts_with("lsk-"));
        assert_eq!(k.hint, &secret[secret.len() - 4..]);
        let keys = vec![k];
        let c = caller(Some(&format!("Bearer {secret}")), &keys, true).unwrap();
        assert_eq!(c.priority, Priority::High);
        assert_eq!(c.owner(), "key:editor");
        assert!(caller(None, &keys, true).is_err());
        assert_eq!(caller(None, &keys, false).unwrap().owner(), "anonymous");
        assert_eq!(caller(Some("Bearer wrong"), &keys, false).unwrap_err().status, 401);
    }

    #[test]
    fn manage_body() {
        assert_eq!(manage_model(b"").unwrap(), None);
        assert_eq!(reclaim_need(b"").unwrap(), None);
        assert_eq!(reclaim_need(br#"{"need_gb":2.5}"#).unwrap(), Some(2.5));
        assert!(reclaim_need(br#"{"need_gb":-1}"#).is_err());
        assert!(reclaim_need(br#"{"need_gb":"x"}"#).is_err());
        assert_eq!(WebRequest::search(r#"{"query":" 天気 "}"#.as_bytes()).unwrap(), WebRequest::Search("天気".into()));
        assert_eq!(WebRequest::fetch(br#"{"url":"https://example.com"}"#).unwrap(), WebRequest::Fetch("https://example.com".into()));
        for bad in ["", "[]", "{}", r#"{"query":""}"#, r#"{"query":1}"#] {
            assert_eq!(WebRequest::search(bad.as_bytes()).unwrap_err().status, 400);
        }
        assert!(WebRequest::search(format!(r#"{{"query":"{}"}}"#, "あ".repeat(501)).as_bytes()).is_err());
        assert_eq!(manage_model(br#"{"model":"m"}"#).unwrap(), Some("m".into()));
        assert!(manage_model(br#"{"model":""}"#).is_err());
        assert!(manage_model(b"[]").is_err());
    }
}
