//! モデルの読み込み・待ち・降ろしの記録（lisorizon-MLX の ModelLog.swift と同じ形）

use crate::load_queue::Reason;
use parking_lot::Mutex;
use std::io::Write;
use std::path::{Path, PathBuf};

/// モデルを降ろした理由（記録と /api/v1/status の last_unload に出す）
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum UnloadReason {
    /// しばらく使っていない
    Idle,
    /// 別のモデルに入れ替えるため
    Replaced,
    /// アプリの画面・API で頼まれた（終了を含む）
    Requested,
    /// Windows のメモリが足りなくなりそう
    MemoryPressure,
    /// ページファイルへ書き出していた
    Swapping,
    /// 読み込んでからページファイルの使用が増えた
    SwapGrew,
    /// 書き出し・メモリの保護で止まったままだった
    Protection,
}

impl UnloadReason {
    pub fn code(&self) -> &'static str {
        match self {
            UnloadReason::Idle => "idle",
            UnloadReason::Replaced => "replaced",
            UnloadReason::Requested => "requested",
            UnloadReason::MemoryPressure => "memory_pressure",
            UnloadReason::Swapping => "swapping",
            UnloadReason::SwapGrew => "swap_grew",
            UnloadReason::Protection => "protection",
        }
    }
}

/// 最後に降ろしたときのこと
#[derive(Clone, Debug, PartialEq)]
pub struct LastUnload {
    pub models: Vec<String>,
    pub reason: UnloadReason,
    /// そのときの空き・書き出しなど
    pub detail: String,
    /// 降ろした時刻（起動してからの秒）
    pub at: f64,
}

/// 1 行 1 件の文字のファイル。モデルの名前と理由だけを書き、会話の中身は書かない。
/// 大きくなったら、1 つ前の分だけ残して新しくする
pub struct ModelLog {
    path: PathBuf,
    max_bytes: u64,
    lock: Mutex<()>,
}

impl ModelLog {
    pub fn new(path: PathBuf) -> Self {
        Self::with_limit(path, 1_000_000)
    }
    pub fn with_limit(path: PathBuf, max_bytes: u64) -> Self {
        ModelLog { path, max_bytes, lock: Mutex::new(()) }
    }
    pub fn path(&self) -> &Path {
        &self.path
    }
    /// 1 つ前の分の場所（models.log → models.1.log）
    pub fn previous(&self) -> PathBuf {
        self.path.with_extension("1.log")
    }

    /// 書けなくても、アプリの動きは止めない
    pub fn write(&self, text: &str) {
        let line = format!("{} {}\n", chrono::Local::now().format("%Y-%m-%d %H:%M:%S"), text.replace(['\r', '\n'], " "));
        let _guard = self.lock.lock();
        if let Some(dir) = self.path.parent() {
            let _ = std::fs::create_dir_all(dir);
        }
        let size = std::fs::metadata(&self.path).map(|m| m.len()).unwrap_or(0);
        if size > 0 && size + line.len() as u64 > self.max_bytes {
            let _ = std::fs::rename(&self.path, self.previous());
        }
        if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(&self.path) {
            let _ = f.write_all(line.as_bytes());
        }
    }
}

// 行の形（Mac 版と Windows 版で同じにする）

pub fn waiting(model: &str, reason: Reason, need_gb: Option<f64>, free_gb: Option<f64>) -> String {
    let mut s = format!("wait model={model} reason={}", reason.code());
    if let Some(n) = need_gb {
        s += &format!(" need_gb={n:.1}");
    }
    if let Some(f) = free_gb {
        s += &format!(" free_gb={f:.1}");
    }
    s
}
pub fn loaded(model: &str, waited: f64, took: f64, free_gb: Option<f64>) -> String {
    format!("load model={model} waited_s={} took_s={}", waited as i64, took as i64) + &free_gb.map(|f| format!(" free_gb={f:.1}")).unwrap_or_default()
}
pub fn failed(model: &str, waited: f64, why: &str) -> String {
    format!("fail model={model} waited_s={} why={why}", waited as i64)
}
pub fn unloaded(u: &LastUnload) -> String {
    let mut s = format!("unload model={} reason={}", u.models.join(","), u.reason.code());
    if !u.detail.is_empty() {
        s += &format!(" {}", u.detail);
    }
    s
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lines() {
        assert_eq!(waiting("gpt-oss", Reason::Memory, Some(14.88), Some(14.5)), "wait model=gpt-oss reason=memory need_gb=14.9 free_gb=14.5");
        assert_eq!(waiting("gpt-oss", Reason::ModelInUse, None, None), "wait model=gpt-oss reason=model_in_use");
        assert_eq!(loaded("a", 300.4, 10.9, Some(2.04)), "load model=a waited_s=300 took_s=10 free_gb=2.0");
        let u = LastUnload { models: vec!["a".into(), "b".into()], reason: UnloadReason::MemoryPressure, detail: "free_gb=1.9".into(), at: 0.0 };
        assert_eq!(unloaded(&u), "unload model=a,b reason=memory_pressure free_gb=1.9");
    }

    #[test]
    fn appends_and_keeps_one_previous() {
        let dir = tempfile::tempdir().unwrap();
        let log = ModelLog::with_limit(dir.path().join("logs").join("models.log"), 120);
        for i in 0..10 {
            log.write(&format!("line {i}\nx"));
        }
        let now = std::fs::read_to_string(log.path()).unwrap();
        let old = std::fs::read_to_string(log.previous()).unwrap();
        assert_eq!(log.previous().file_name().unwrap(), "models.1.log");
        assert!(now.contains("line 9 x\n") && now.len() <= 120 && old.len() <= 120);
    }
}
