//! アプリの API につなぐ。動いていなければ、窓を出さずに起こす

use crate::term;
use crate::{CLIError, L};
use lisorizon_core::client::APIClient;
use lisorizon_core::config::{paths, AppConfig};
use serde_json::Value;
use std::path::PathBuf;
use std::time::Duration;

fn token() -> Option<String> {
    std::fs::read_to_string(paths::cli_token()).ok().map(|s| s.trim().to_string()).filter(|s| !s.is_empty())
}

fn running() -> Option<Value> {
    serde_json::from_slice(&std::fs::read(paths::running()).ok()?).ok()
}

/// 動いているアプリの口（--port で始めたときは設定と違う）
fn port(config: &AppConfig) -> u16 {
    running().and_then(|r| r["port"].as_u64()).map(|p| p as u16).unwrap_or_else(|| config.port())
}

pub async fn connect(config: &AppConfig, launch: bool) -> Result<APIClient, CLIError> {
    let mut client = APIClient::new(port(config), token());
    if client.reachable().await {
        return Ok(client);
    }
    if !launch {
        return Err(CLIError::new(L(
            "lisorizon-winX の API につながりません。アプリを開いて「ほかのアプリから使う」をオンにするか、lisorizon serve を実行してください。",
            "Can't reach the lisorizon-winX API. Open the app and turn on \"Allow other apps\", or run lisorizon serve.",
        )));
    }
    start()?;
    term::note(&L("lisorizon-winX を起こしています…", "Starting lisorizon-winX…"));
    for _ in 0..60 {
        tokio::time::sleep(Duration::from_millis(500)).await;
        // 初めて起こしたときは、鍵のファイルや口があとからできる
        let (t, p) = (token(), port(config));
        if t != client.token || p != client.port {
            client = APIClient::new(p, t);
        }
        if client.reachable().await {
            return Ok(client);
        }
    }
    Err(CLIError::new(L(
        &format!("lisorizon-winX が API を始めませんでした。ポート {} がほかで使われていないか確かめてください。", config.port()),
        &format!("lisorizon-winX didn't start the API. Check that port {} is free.", config.port()),
    )))
}

/// アプリの場所：CLI はアプリの隣の bin にある。開発中は同じフォルダ。前に動いたアプリの場所も見る
fn app_exe() -> Option<PathBuf> {
    let me = std::env::current_exe().ok()?;
    let dir = me.parent()?;
    let mut places = vec![dir.join("lisorizon-winX.exe")];
    if let Some(up) = dir.parent() {
        places.push(up.join("lisorizon-winX.exe"));
    }
    if let Some(p) = running().and_then(|r| r["exe"].as_str().map(PathBuf::from)) {
        places.push(p);
    }
    if let Some(l) = std::env::var_os("LOCALAPPDATA") {
        places.push(PathBuf::from(l).join("lisorizon-winX").join("lisorizon-winX.exe"));
    }
    places.into_iter().find(|p| p.is_file())
}

/// アプリが動いていれば API を始めてもらい（2 つめの起動は動いている方に渡る）、動いていなければ窓を出さずに起こす
pub fn start() -> Result<(), CLIError> {
    let Some(exe) = app_exe() else {
        return Err(CLIError::new(L(
            "lisorizon-winX のアプリが見つかりません。アプリを入れてから、もう一度試してください。",
            "The lisorizon-winX app was not found. Install it and try again.",
        )));
    };
    std::process::Command::new(exe)
        .args(["--serve", "--hidden"])
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn()
        .map_err(|e| CLIError::new(e.to_string()))?;
    Ok(())
}

/// 使うモデルを決める：指定 → 最後に使ったモデル → 読み込み済みの最初 → 設定の前のモデル
pub async fn model(client: &APIClient, wanted: Option<String>) -> Result<String, CLIError> {
    if let Some(w) = wanted.filter(|w| !w.is_empty()) {
        return Ok(w);
    }
    let s = client.get("/api/v1/status").await.map_err(CLIError::from)?;
    let models = s["models"].as_array().cloned().unwrap_or_default();
    if let Some(r) = s["recent"].as_str() {
        return Ok(r.to_string());
    }
    if let Some(first) = models.iter().find(|m| matches!(m["state"].as_str(), Some("loaded" | "busy"))) {
        return Ok(first["id"].as_str().unwrap_or_default().to_string());
    }
    if let Some(m) = lisorizon_core::config::file::load().and_then(|c| c.chat.model) {
        if models.iter().any(|x| x["id"].as_str() == Some(&m)) {
            return Ok(m);
        }
    }
    Err(CLIError::new(L(
        "読み込んだモデルがありません。lisorizon models で一覧を見て、lisorizon models load <名前> で読み込むか、-m <名前> で選んでください。",
        "No model is loaded. See lisorizon models, then run lisorizon models load <name> or pass -m <name>.",
    )))
}
