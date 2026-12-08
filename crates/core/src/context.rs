//! 会話の長さの上限（字句数）を決める

use serde::{Deserialize, Serialize};

/// 頼みの種類。会話の長さの上限を、作業に合わせて変える
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum TaskKind {
    /// ふつうの会話（控えめ）
    Chat,
    /// 作業モード・ファイルを読む作業・ほかのアプリからの頼み（大きく）
    Work,
}

impl TaskKind {
    pub fn as_str(&self) -> &'static str {
        match self {
            TaskKind::Chat => "chat",
            TaskKind::Work => "work",
        }
    }
}

/// モデルの形のうち、会話の記憶（KV キャッシュ）の大きさを決めるもの
#[derive(Clone, Debug, PartialEq)]
pub struct ModelShape {
    pub layers: u64,
    pub kv_heads: u64,
    pub head_dim: u64,
    /// モデルが扱える一番長い入力（分からなければ None）
    pub max_positions: Option<u64>,
    /// 層ごとに数えた、1 字句ごとの記憶の大きさ（層ごとに頭の数や大きさが違うモデル・記憶を分け合う層があるモデル）
    pub layer_bytes: Option<u64>,
}

impl ModelShape {
    /// 1 字句ごとに要る記憶の大きさ（バイト。キーと値・16 ビットとして見る）
    pub fn bytes_per_token(&self) -> u64 {
        self.layer_bytes.unwrap_or(2 * self.layers * self.kv_heads * self.head_dim * 2)
    }
}

/// 会話の長さの上限の決め方
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "lowercase")]
pub enum ContextMode {
    /// メモリとモデルから決める（おすすめ）
    #[default]
    Auto,
    /// 利用者が決めた数（メモリの上限は超えない）
    Manual,
}

/// どんなときもこれより短くしない
pub const FLOOR: u32 = 4_096;
/// 自動で決めるときの上限
pub const CEILING: u32 = 131_072;
/// ふつうの会話の、自動のときの上限
pub const CHAT_CEILING: u32 = 32_768;
/// 形が分からないモデルの上限
pub const UNKNOWN: u32 = 16_384;
/// 余っているメモリのうち、会話の記憶に使ってよい割合（残りは計算の作業用）
pub const SHARE: f64 = 0.5;

/// メモリから決めた、このモデルの一番長い上限
/// - used_gb: いま読み込んでいるモデル（このモデルを含む）が使うメモリの見込み
/// - budget_gb: モデルに使ってよいメモリの合計
pub fn memory_limit(shape: Option<&ModelShape>, used_gb: f64, budget_gb: f64) -> u32 {
    let Some(shape) = shape.filter(|s| s.bytes_per_token() > 0) else { return UNKNOWN };
    let spare = (budget_gb - used_gb).max(0.0) * SHARE * 1_073_741_824.0;
    let mut tokens = (spare / shape.bytes_per_token() as f64) as u64;
    tokens = tokens.min(shape.max_positions.unwrap_or(CEILING as u64)).min(CEILING as u64);
    (FLOOR as u64).max(tokens / 1024 * 1024) as u32
}

/// 頼みの種類と設定から、使う上限を決める
pub fn limit(mode: ContextMode, manual: u32, grow_for_work: bool, memory_limit: u32, task: TaskKind) -> u32 {
    match mode {
        ContextMode::Auto => {
            if task == TaskKind::Chat { memory_limit.min(CHAT_CEILING) } else { memory_limit }
        }
        ContextMode::Manual => {
            let chosen = manual.max(FLOOR).min(memory_limit);
            if task == TaskKind::Work && grow_for_work { memory_limit } else { chosen }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn limits_follow_memory() {
        let shape = ModelShape { layers: 32, kv_heads: 8, head_dim: 128, max_positions: Some(40_960), layer_bytes: None };
        assert_eq!(shape.bytes_per_token(), 131_072);
        // 4 GB の半分 = 2 GB / 128 KB = 16384
        assert_eq!(memory_limit(Some(&shape), 6.0, 10.0), 16_384);
        assert_eq!(memory_limit(Some(&shape), 0.0, 100.0), 40_960);
        assert_eq!(memory_limit(Some(&shape), 10.0, 10.0), FLOOR);
        assert_eq!(memory_limit(None, 0.0, 10.0), UNKNOWN);
    }

    #[test]
    fn task_and_mode() {
        assert_eq!(limit(ContextMode::Auto, 0, true, 100_000, TaskKind::Chat), CHAT_CEILING);
        assert_eq!(limit(ContextMode::Auto, 0, true, 100_000, TaskKind::Work), 100_000);
        assert_eq!(limit(ContextMode::Manual, 8192, true, 100_000, TaskKind::Chat), 8192);
        assert_eq!(limit(ContextMode::Manual, 8192, true, 100_000, TaskKind::Work), 100_000);
        assert_eq!(limit(ContextMode::Manual, 8192, false, 100_000, TaskKind::Work), 8192);
        assert_eq!(limit(ContextMode::Manual, 1000, false, 100_000, TaskKind::Chat), FLOOR);
    }
}
