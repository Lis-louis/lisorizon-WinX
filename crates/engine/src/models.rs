//! この PC にあるモデル（GGUF）を探す・Hugging Face から取る

use futures::StreamExt;
use lisorizon_core::error::APIError;
use lisorizon_core::training::AdapterInfo;
use parking_lot::Mutex;
use regex::Regex;
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;
use tokio::io::AsyncWriteExt;

#[derive(Clone, Debug, PartialEq, serde::Serialize)]
pub struct ModelInfo {
    pub name: String,
    /// 重みのファイル（分かれていれば 1 つめ）
    pub path: PathBuf,
    /// 画像を読む部品
    pub mmproj: Option<PathBuf>,
    pub gb: f64,
    /// 学習した追加分（LoRA）。元のモデルと一緒に読み込む
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub adapter: Option<PathBuf>,
}

fn multipart(name: &str) -> Option<(String, u32, u32)> {
    let re = Regex::new(r"(?i)^(.*)-(\d{5})-of-(\d{5})\.gguf$").unwrap();
    let c = re.captures(name)?;
    Some((c[1].to_string(), c[2].parse().ok()?, c[3].parse().ok()?))
}

fn is_gguf(p: &Path) -> bool {
    p.extension().map(|e| e.eq_ignore_ascii_case("gguf")).unwrap_or(false)
}

fn lower_name(p: &Path) -> String {
    p.file_name().map(|n| n.to_string_lossy().to_lowercase()).unwrap_or_default()
}

/// 画像の部品・先読みの部品（モデルそのものではない）
fn is_part(p: &Path) -> bool {
    let n = lower_name(p);
    n.starts_with("mmproj") || n.contains("-mmproj") || n.starts_with("mtp-") || n.contains("draft")
}

fn size(p: &Path) -> u64 {
    std::fs::metadata(p).map(|m| m.len()).unwrap_or(0)
}

/// 1 つのフォルダの中のモデル
fn in_folder(dir: &Path) -> Vec<ModelInfo> {
    let Ok(rd) = std::fs::read_dir(dir) else { return vec![] };
    let files: Vec<PathBuf> = rd.filter_map(|e| e.ok()).map(|e| e.path()).filter(|p| p.is_file() && is_gguf(p)).collect();
    let mmproj = {
        let mut m: Vec<&PathBuf> = files.iter().filter(|p| lower_name(p).contains("mmproj")).collect();
        // 細かい方（F16・BF16）より、Q8 を選ぶ（軽い）
        m.sort_by_key(|p| (!lower_name(p).contains("q8"), lower_name(p)));
        m.first().map(|p| (*p).clone())
    };
    let mut groups: BTreeMap<String, (PathBuf, u32, Vec<PathBuf>)> = BTreeMap::new();
    for f in files.iter().filter(|p| !is_part(p)) {
        let name = f.file_name().unwrap().to_string_lossy().to_string();
        match multipart(&name) {
            Some((stem, part, total)) => {
                let e = groups.entry(stem).or_insert((f.clone(), total, vec![]));
                if part == 1 {
                    e.0 = f.clone();
                }
                e.2.push(f.clone());
            }
            None => {
                let stem = name[..name.len() - 5].to_string();
                groups.insert(stem, (f.clone(), 1, vec![f.clone()]));
            }
        }
    }
    let folder = dir.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default();
    let single = groups.len() == 1;
    groups
        .into_iter()
        // 分かれたモデルは、全部そろっているものだけ出す（ダウンロードの途中を出さない）
        .filter(|(_, (_, total, parts))| parts.len() as u32 >= *total)
        .map(|(stem, (first, _, parts))| ModelInfo {
            name: if single && !folder.is_empty() { folder.clone() } else { stem },
            path: first,
            mmproj: mmproj.clone(),
            gb: parts.iter().map(|p| size(p)).sum::<u64>() as f64 / 1_073_741_824.0,
            adapter: None,
        })
        .collect()
}

impl ModelInfo {
    /// 埋め込みのモデル（会話はできない）か。GGUF を配る人の名前の付け方で見分ける
    pub fn is_embedding(&self) -> bool {
        let n = format!("{} {}", self.name, self.path.file_name().unwrap_or_default().to_string_lossy()).to_lowercase();
        ["embed", "bge-", "all-minilm", "e5-small", "e5-base", "e5-large", "gte-"].iter().any(|k| n.contains(k)) && !n.contains("rerank")
    }
}

/// フォルダの中のモデルを探す（4 段まで）
pub fn scan(folder: &Path) -> Vec<ModelInfo> {
    let mut found = vec![];
    let mut level = vec![folder.to_path_buf()];
    for _ in 0..4 {
        let mut next = vec![];
        for d in &level {
            found.extend(in_folder(d));
            if let Ok(rd) = std::fs::read_dir(d) {
                for e in rd.filter_map(|e| e.ok()) {
                    let p = e.path();
                    let hidden = p.file_name().map(|n| n.to_string_lossy().starts_with('.')).unwrap_or(true);
                    // 画像・動画のモデル（media）は、会話のモデルとして出さない
                    if p.is_dir() && !hidden && p != folder.join("media") {
                        next.push(p);
                    }
                }
            }
        }
        next.sort();
        next.truncate(500);
        level = next;
    }
    // 同じ名前は最初の 1 つだけ（名前で選ぶため）
    found.sort_by(|a, b| a.path.cmp(&b.path));
    let mut seen = std::collections::HashSet::new();
    found.retain(|m| seen.insert(m.name.clone()));
    found.sort_by(|a, b| a.name.to_lowercase().cmp(&b.name.to_lowercase()));
    found
}

/// 学習した追加分を、「元のモデル＋名前」のモデルとして足す。元が無いか、学習したときから変わっていれば出さない
pub fn with_adapters(mut list: Vec<ModelInfo>, folder: &Path) -> Vec<ModelInfo> {
    let mut marks = std::collections::HashMap::new();
    for (a, dir) in AdapterInfo::all(folder) {
        let Some(b) = list.iter().find(|m| m.name == a.base && m.adapter.is_none()).cloned() else { continue };
        let mark = marks.entry(b.path.clone()).or_insert_with(|| AdapterInfo::fingerprint(&b.path));
        if mark.as_ref() == Some(&a.fingerprint) && !list.iter().any(|m| m.name == a.model()) {
            list.push(ModelInfo { name: a.model(), adapter: Some(dir.join(AdapterInfo::WEIGHTS)), ..b });
        }
    }
    list.sort_by(|a, b| a.name.to_lowercase().cmp(&b.name.to_lowercase()));
    list
}

// MARK: Hugging Face

/// "作者/名前" または "作者/名前:Q4_K_M"
pub fn parse_repo(raw: &str) -> Option<(String, Option<String>)> {
    let raw = raw.trim();
    let raw = raw.strip_prefix("https://huggingface.co/").unwrap_or(raw);
    let (repo, quant) = match raw.split_once(':') {
        Some((r, q)) => (r, Some(q.trim().to_string()).filter(|q| !q.is_empty())),
        None => (raw, None),
    };
    let ok = Regex::new(r"^[A-Za-z0-9][A-Za-z0-9_.\-]*/[A-Za-z0-9][A-Za-z0-9_.\-]*$").unwrap().is_match(repo) && !repo.contains("..");
    let quant_ok = quant.as_ref().map(|q| Regex::new(r"^[A-Za-z0-9_.\-]+$").unwrap().is_match(q)).unwrap_or(true);
    if ok && quant_ok {
        Some((repo.to_string(), quant))
    } else {
        None
    }
}

/// 取るファイルを選ぶ。量子化の指定がなければ Q4_K_M、無ければ最初の 1 つ
pub fn choose_files(files: &[String], quant: Option<&str>) -> Option<Vec<String>> {
    let ggufs: Vec<&String> = files.iter().filter(|f| f.to_lowercase().ends_with(".gguf")).collect();
    let models: Vec<&String> = ggufs.iter().copied().filter(|f| !is_part(Path::new(f.as_str()))).collect();
    let pick = |q: &str| -> Option<&String> {
        let q = q.to_lowercase();
        let mut m: Vec<&&String> = models.iter().filter(|f| f.to_lowercase().contains(&q)).collect();
        m.sort_by_key(|f| (multipart(f.rsplit('/').next().unwrap_or(f)).map(|x| x.1).unwrap_or(0), f.len()));
        m.first().map(|f| **f)
    };
    let first = match quant {
        Some(q) => pick(q)?,
        None => pick("q4_k_m").or_else(|| pick("q4_0")).or_else(|| {
            let mut m = models.clone();
            m.sort();
            m.first().copied()
        })?,
    };
    let mut out = vec![first.clone()];
    // 分かれていれば、残りも
    if let Some((stem, _, _)) = multipart(first.rsplit('/').next().unwrap_or(first)) {
        for f in &models {
            let n = f.rsplit('/').next().unwrap_or(f);
            if multipart(n).map(|m| m.0 == stem).unwrap_or(false) && *f != first {
                out.push((*f).clone());
            }
        }
    }
    // 画像の部品（あれば 1 つ。Q8 を選ぶ）
    let mut mm: Vec<&&String> = ggufs.iter().filter(|f| f.to_lowercase().contains("mmproj")).collect();
    mm.sort_by_key(|f| (!f.to_lowercase().contains("q8"), f.len()));
    if let Some(m) = mm.first() {
        out.push((**m).clone());
    }
    Some(out)
}

/// 取得の様子
#[derive(Clone, Debug, Default, serde::Serialize)]
pub struct DownloadState {
    pub model: String,
    pub progress: f64,
    pub done: bool,
    pub error: Option<String>,
}

impl DownloadState {
    pub fn json(&self) -> Value {
        let mut v = json!({"model": self.model, "progress": (self.progress * 1000.0).round() / 1000.0});
        if self.done {
            v["done"] = json!(true);
        }
        if let Some(e) = &self.error {
            v["error"] = json!(e);
        }
        v
    }
}

#[derive(Default)]
pub struct Downloader {
    pub state: Mutex<Option<DownloadState>>,
    cancel: Mutex<Option<Arc<AtomicBool>>>,
}

impl Downloader {
    pub fn busy(&self) -> bool {
        self.cancel.lock().is_some()
    }

    pub fn cancel(&self) {
        if let Some(c) = self.cancel.lock().as_ref() {
            c.store(true, Ordering::SeqCst);
        }
    }

    /// 取り始める。終わったら `done` を呼ぶ
    pub fn start(self: &Arc<Self>, raw: &str, folder: PathBuf, done: impl FnOnce(Result<(), String>) + Send + 'static) -> Result<(), APIError> {
        // 画像・動画のモデルは、決まった部品だけを取る
        let media = lisorizon_core::media::find(raw.trim());
        let Some((repo, quant)) = media.map(|m| (m.id.to_string(), None)).or_else(|| parse_repo(raw)) else {
            return Err(APIError::new(400, lisorizon_core::lang::say("「作者/モデル名」の形で入れてください（例：ggml-org/gemma-4-E2B-it-GGUF）。", "Use the form author/model-name (for example ggml-org/gemma-4-E2B-it-GGUF).")));
        };
        let flag = Arc::new(AtomicBool::new(false));
        {
            let mut c = self.cancel.lock();
            if c.is_some() {
                return Err(APIError::new(409, lisorizon_core::lang::say("ほかのモデルを取っています。", "Another download is in progress.")));
            }
            *c = Some(flag.clone());
        }
        *self.state.lock() = Some(DownloadState { model: raw.trim().to_string(), ..Default::default() });
        let me = self.clone();
        tokio::spawn(async move {
            let r = match media {
                Some(m) => {
                    let tell = me.clone();
                    let client = reqwest::Client::builder().connect_timeout(Duration::from_secs(20)).user_agent(format!("lisorizon-winX/{}", lisorizon_core::VERSION)).build();
                    match client {
                        Ok(c) => crate::media::fetch(&c, m, &folder, &flag, &move |p| {
                            if let Some(s) = tell.state.lock().as_mut() {
                                s.progress = p.min(0.999);
                            }
                        }).await,
                        Err(e) => Err(e.to_string()),
                    }
                }
                None => me.run(&repo, quant.as_deref(), &folder, &flag).await,
            };
            {
                let mut s = me.state.lock();
                if let Some(s) = s.as_mut() {
                    match &r {
                        Ok(()) => {
                            s.done = true;
                            s.progress = 1.0;
                        }
                        Err(e) => s.error = Some(e.clone()),
                    }
                }
            }
            *me.cancel.lock() = None;
            done(r);
        });
        Ok(())
    }

    async fn run(&self, repo: &str, quant: Option<&str>, folder: &Path, cancel: &AtomicBool) -> Result<(), String> {
        let client = reqwest::Client::builder().connect_timeout(Duration::from_secs(20)).user_agent(format!("lisorizon-winX/{}", lisorizon_core::VERSION)).build().map_err(|e| e.to_string())?;
        let info: Value = client
            .get(format!("https://huggingface.co/api/models/{repo}"))
            .send()
            .await
            .map_err(|e| e.to_string())?
            .error_for_status()
            .map_err(|e| if e.status().map(|s| s.as_u16()) == Some(404) { lisorizon_core::lang::say("そのモデルは見つかりませんでした。", "The model was not found.") } else { e.to_string() })?
            .json()
            .await
            .map_err(|e| e.to_string())?;
        let files: Vec<String> = info["siblings"].as_array().map(|l| l.iter().filter_map(|s| s["rfilename"].as_str().map(String::from)).collect()).unwrap_or_default();
        let Some(chosen) = choose_files(&files, quant) else {
            return Err(lisorizon_core::lang::say("このモデルには GGUF のファイルがありません。GGUF 版（名前に GGUF の付いたもの）を選んでください。", "This model has no GGUF files. Choose a GGUF version (usually named …-GGUF)."));
        };
        let dir = folder.join(repo.replace('/', std::path::MAIN_SEPARATOR_STR));
        tokio::fs::create_dir_all(&dir).await.map_err(|e| e.to_string())?;
        // 全体の大きさ（進み具合のため）
        let mut sizes = vec![];
        for f in &chosen {
            let r = client.head(format!("https://huggingface.co/{repo}/resolve/main/{f}")).send().await.map_err(|e| e.to_string())?;
            let n = r.headers().get("x-linked-size").or_else(|| r.headers().get("content-length")).and_then(|v| v.to_str().ok()).and_then(|v| v.parse::<u64>().ok()).unwrap_or(0);
            sizes.push(n);
        }
        let total: u64 = sizes.iter().sum::<u64>().max(1);
        let mut before = 0u64;
        for (f, sz) in chosen.iter().zip(&sizes) {
            let name = f.rsplit('/').next().unwrap_or(f);
            let target = dir.join(name);
            if target.exists() && (*sz == 0 || size(&target) == *sz) {
                before += sz;
                continue;
            }
            let part = dir.join(format!("{name}.part"));
            let mut have = if part.exists() { size(&part) } else { 0 };
            let mut req = client.get(format!("https://huggingface.co/{repo}/resolve/main/{f}"));
            if have > 0 {
                req = req.header("Range", format!("bytes={have}-"));
            }
            let resp = req.send().await.map_err(|e| e.to_string())?;
            if resp.status().as_u16() == 200 {
                have = 0; // 続きから取れない：はじめから
            } else if !resp.status().is_success() {
                return Err(format!("Hugging Face answered {}", resp.status()));
            }
            let mut file = tokio::fs::OpenOptions::new().create(true).write(true).append(have > 0).truncate(have == 0).open(&part).await.map_err(|e| e.to_string())?;
            let mut stream = resp.bytes_stream();
            let mut got = have;
            while let Some(chunk) = stream.next().await {
                if cancel.load(Ordering::SeqCst) {
                    return Err("cancelled".into());
                }
                let chunk = chunk.map_err(|e| e.to_string())?;
                file.write_all(&chunk).await.map_err(|e| e.to_string())?;
                got += chunk.len() as u64;
                if let Some(s) = self.state.lock().as_mut() {
                    s.progress = ((before + got) as f64 / total as f64).min(0.999);
                }
            }
            file.flush().await.map_err(|e| e.to_string())?;
            drop(file);
            tokio::fs::rename(&part, &target).await.map_err(|e| e.to_string())?;
            before += sz;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn repo_names() {
        assert_eq!(parse_repo("ggml-org/gemma-4-E2B-it-GGUF"), Some(("ggml-org/gemma-4-E2B-it-GGUF".into(), None)));
        assert_eq!(parse_repo("a/b:Q8_0"), Some(("a/b".into(), Some("Q8_0".into()))));
        assert_eq!(parse_repo("../x"), None);
        assert_eq!(parse_repo("a/b/c"), None);
    }

    #[test]
    fn tells_embedding_models() {
        let m = |n: &str| ModelInfo { name: n.into(), path: PathBuf::from("x.gguf"), mmproj: None, gb: 1.0, adapter: None }.is_embedding();
        assert!(m("Qwen3-Embedding-0.6B-GGUF") && m("nomic-embed-text-v1.5-GGUF") && m("bge-m3-GGUF"));
        assert!(!m("gemma-4-E2B-it-GGUF") && !m("bge-reranker-v2-m3-GGUF"));
    }

    #[test]
    fn chooses_quant_and_mmproj() {
        let files: Vec<String> = ["README.md", "m-Q8_0.gguf", "m-Q4_K_M.gguf", "mmproj-m-F16.gguf", "mmproj-m-Q8_0.gguf"].iter().map(|s| s.to_string()).collect();
        assert_eq!(choose_files(&files, None).unwrap(), vec!["m-Q4_K_M.gguf", "mmproj-m-Q8_0.gguf"]);
        assert_eq!(choose_files(&files, Some("Q8_0")).unwrap(), vec!["m-Q8_0.gguf", "mmproj-m-Q8_0.gguf"]);
        let split: Vec<String> = ["big-Q4_K_M-00002-of-00002.gguf", "big-Q4_K_M-00001-of-00002.gguf"].iter().map(|s| s.to_string()).collect();
        assert_eq!(choose_files(&split, None).unwrap(), vec!["big-Q4_K_M-00001-of-00002.gguf", "big-Q4_K_M-00002-of-00002.gguf"]);
    }

    #[test]
    fn scans_folders() {
        let d = tempfile::tempdir().unwrap();
        let a = d.path().join("org").join("gemma-GGUF");
        std::fs::create_dir_all(&a).unwrap();
        std::fs::write(a.join("gemma-Q4_0.gguf"), b"x").unwrap();
        std::fs::write(a.join("mmproj-gemma-Q8_0.gguf"), b"x").unwrap();
        let b = d.path().join("split");
        std::fs::create_dir_all(&b).unwrap();
        std::fs::write(b.join("s-00001-of-00002.gguf"), b"x").unwrap(); // 途中
        let m = d.path().join("media").join("FLUX");
        std::fs::create_dir_all(&m).unwrap();
        std::fs::write(m.join("flux.gguf"), b"x").unwrap();
        let found = scan(d.path());
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].name, "gemma-GGUF");
        assert!(found[0].mmproj.is_some());
    }
}
