use serde_json::{json, Value};
use std::fmt;

/// API の失敗。OpenAI と同じ形で返す
#[derive(Clone, Debug, PartialEq)]
pub struct APIError {
    pub status: u16,
    pub message: String,
    /// 失敗の種類（OpenAI の code。会話が長すぎるときは context_length_exceeded）
    pub code: Option<String>,
    /// 何秒後に試してよいか（Retry-After で返す）
    pub retry_after: Option<u64>,
}

impl APIError {
    pub const CONTEXT_LENGTH_EXCEEDED: &'static str = "context_length_exceeded";
    /// PC の保護のため止まっている
    pub const PROTECTION_PAUSED: &'static str = "protection_paused";
    /// Web の検索が設定で切ってある
    pub const WEB_DISABLED: &'static str = "web_disabled";
    /// 空いているメモリが足りない
    pub const MEMORY_LOW: &'static str = "memory_low";
    /// 保護のためモデルを降ろした直後で、まだ読み込み直せない
    pub const MODEL_COOLDOWN: &'static str = "model_cooldown";
    /// 使ったばかりのモデルなので、まだ入れ替えられない
    pub const MODEL_IN_USE: &'static str = "model_in_use";
    /// 順番が来るのを待ちすぎた
    pub const QUEUE_TIMEOUT: &'static str = "queue_timeout";
    /// 待っている頼みが多すぎる
    pub const TOO_MANY_REQUESTS: &'static str = "too_many_requests";

    pub fn new(status: u16, message: impl Into<String>) -> Self {
        APIError { status, message: message.into(), code: None, retry_after: None }
    }
    pub fn with_code(mut self, code: &str) -> Self {
        self.code = Some(code.to_string());
        self
    }
    pub fn retry(mut self, seconds: u64) -> Self {
        self.retry_after = Some(seconds.max(1));
        self
    }

    pub fn json(&self) -> Value {
        let mut body = json!({
            "message": self.message,
            "type": if self.status < 500 { "invalid_request_error" } else { "server_error" },
            "code": self.code,
            "param": null,
        });
        if let Some(r) = self.retry_after {
            body["retry_after"] = json!(r);
        }
        json!({ "error": body })
    }
}

impl fmt::Display for APIError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for APIError {}

/// 取り消された（利用者が止めた・相手が切った）
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Cancelled;

impl fmt::Display for Cancelled {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("cancelled")
    }
}
impl std::error::Error for Cancelled {}
