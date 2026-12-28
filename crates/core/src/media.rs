//! 画像・動画を作る頼み・モデルの表・補助プログラム（lisorizon-media）とのやり取りの形（MLX と同じ）

use crate::error::APIError;
use crate::openai;
use parking_lot::Mutex;
use serde_json::{json, Value};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

pub const MAX_PROMPT: usize = 8_000;

fn bad(m: impl Into<String>) -> APIError {
    APIError::new(400, m)
}

fn body(data: &[u8]) -> Result<Value, APIError> {
    let mut v: Value = serde_json::from_slice(data).ok().filter(Value::is_object).ok_or_else(|| bad("body must be a JSON object"))?;
    // null は、書いていないのと同じ
    v.as_object_mut().unwrap().retain(|_, x| !x.is_null());
    Ok(v)
}

fn prompt(b: &Value) -> Result<String, APIError> {
    let p = b["prompt"].as_str().map(str::trim).filter(|p| !p.is_empty()).ok_or_else(|| bad("prompt is required"))?;
    if p.chars().count() > MAX_PROMPT {
        return Err(bad(format!("prompt can have at most {MAX_PROMPT} characters")));
    }
    Ok(p.to_string())
}

fn model(b: &Value) -> Result<Option<String>, APIError> {
    match b.get("model") {
        None => Ok(None),
        Some(m) => m.as_str().filter(|s| !s.is_empty()).map(|s| Some(s.to_string())).ok_or_else(|| bad("model must be a model id")),
    }
}

fn whole(b: &Value, key: &str, lo: i64, hi: i64) -> Result<Option<i64>, APIError> {
    match b.get(key) {
        None => Ok(None),
        Some(v) => v.as_i64().filter(|n| (lo..=hi).contains(n)).map(Some).ok_or_else(|| bad(format!("{key} must be an integer from {lo} to {hi}"))),
    }
}

/// 画像を作る頼み（POST /v1/images/generations。OpenAI の形に seed と image を足したもの）
#[derive(Clone, Debug, PartialEq)]
pub struct ImageRequest {
    pub model: Option<String>,
    pub prompt: String,
    pub width: u32,
    pub height: u32,
    pub count: u32,
    /// 同じ種なら同じ絵になる。None なら毎回変える
    pub seed: Option<i64>,
    /// 元にする画像
    pub source: Option<Vec<u8>>,
    /// 使う絵柄の名前と強さ（1 が学習したまま）
    pub style: Option<String>,
    pub style_strength: f64,
}

/// 画像の絵柄（Mac 版で学習した追加分）。1 つのフォルダに style.json と style.safetensors
#[derive(Clone, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct Style {
    pub name: String,
    pub trigger: String,
    pub model: String,
    #[serde(skip)]
    pub file: PathBuf,
}

impl Style {
    pub const INFO: &'static str = "style.json";
    pub const WEIGHTS: &'static str = "style.safetensors";

    /// フォルダを読む。形が違えば None
    pub fn read(dir: &Path) -> Option<Style> {
        let file = dir.join(Self::WEIGHTS);
        let info = dir.join(Self::INFO);
        if std::fs::metadata(&info).ok()?.len() > 65_536 || !file.is_file() {
            return None;
        }
        let mut s: Style = serde_json::from_slice(&std::fs::read(info).ok()?).ok()?;
        let named = !s.name.trim().is_empty() && s.name.chars().count() <= 40;
        let trigger = !s.trigger.is_empty() && s.trigger.len() <= 24 && s.trigger.chars().all(|c| c.is_ascii_alphanumeric());
        s.file = file;
        (named && trigger).then_some(s)
    }
    /// folder の中の絵柄（名前の順）
    pub fn all(folder: &Path) -> Vec<Style> {
        let mut v: Vec<Style> = std::fs::read_dir(folder).into_iter().flatten().flatten().filter_map(|e| Self::read(&e.path())).collect();
        v.sort_by(|a, b| a.name.cmp(&b.name));
        v
    }
    /// 合言葉が文に無ければ、頭に足す（Mac 版が学習のときに使う形と同じにする）
    pub fn prompt(&self, p: &str) -> String {
        if p.to_lowercase().contains(&self.trigger.to_lowercase()) { p.into() } else { format!("{} style, {p}", self.trigger) }
    }
}

impl ImageRequest {
    pub const SIDES: std::ops::RangeInclusive<u32> = 256..=1536;
    pub const STEP: u32 = 16;
    /// 縦横の画素の合計の上限（計算とメモリが急に増えるのを防ぐ）
    pub const MAX_PIXELS: u32 = 1024 * 1024;
    pub const MAX_COUNT: u32 = 4;

    pub fn new(prompt: &str, width: u32, height: u32) -> Self {
        ImageRequest { model: None, prompt: prompt.into(), width, height, count: 1, seed: None, source: None, style: None, style_strength: 1.0 }
    }
    pub fn valid_size(w: u32, h: u32) -> bool {
        Self::SIDES.contains(&w) && Self::SIDES.contains(&h) && w % Self::STEP == 0 && h % Self::STEP == 0 && w * h <= Self::MAX_PIXELS
    }
    pub fn from_json(data: &[u8]) -> Result<Self, APIError> {
        let b = body(data)?;
        let mut r = Self::new(&prompt(&b)?, 1024, 1024);
        r.model = model(&b)?;
        if let Some(s) = b.get("size").filter(|s| s.as_str() != Some("auto")) {
            let size = s.as_str().and_then(|s| s.split_once('x')).and_then(|(w, h)| Some((w.parse().ok()?, h.parse().ok()?))).filter(|(w, h)| Self::valid_size(*w, *h));
            (r.width, r.height) = size.ok_or_else(|| {
                bad(format!("size must be WIDTHxHEIGHT, each side {} to {} in steps of {}, at most {} pixels in total", Self::SIDES.start(), Self::SIDES.end(), Self::STEP, Self::MAX_PIXELS))
            })?;
        }
        r.count = whole(&b, "n", 1, Self::MAX_COUNT as i64)?.unwrap_or(1) as u32;
        r.seed = whole(&b, "seed", 0, i32::MAX as i64)?;
        if b.get("response_format").is_some_and(|f| f != "b64_json") {
            return Err(bad("response_format supports only b64_json"));
        }
        if b.get("output_format").is_some_and(|f| f != "png") {
            return Err(bad("output_format supports only png"));
        }
        if b.get("stream").is_some_and(|s| s != false) {
            return Err(bad("stream is not supported for images"));
        }
        r.source = b.get("image").map(|i| openai::image(i.as_str())).transpose()?;
        if let Some(s) = b.get("style") {
            r.style = Some(s.as_str().filter(|s| !s.is_empty() && s.chars().count() <= 40).ok_or_else(|| bad("style must be the name of a trained style"))?.into());
        }
        if let Some(n) = b.get("style_strength") {
            r.style_strength = n.as_f64().filter(|n| (0.0..=2.0).contains(n)).ok_or_else(|| bad("style_strength must be a number from 0 to 2"))?;
        }
        Ok(r)
    }
}

/// 動画を作る頼み（POST /v1/videos。OpenAI の形に seed を足したもの）
#[derive(Clone, Debug, PartialEq)]
pub struct VideoRequest {
    pub model: Option<String>,
    pub prompt: String,
    pub width: u32,
    pub height: u32,
    pub seconds: u32,
    pub seed: Option<i64>,
    /// 初めのコマにする画像。縦横の割合がちがえば、真ん中を使う
    pub source: Option<Vec<u8>>,
}

impl VideoRequest {
    /// 使える大きさ（このモデルは縦横とも 32 の倍数）
    pub const SIZES: [(u32, u32); 4] = [(832, 480), (480, 832), (1280, 704), (704, 1280)];
    pub const SECONDS: std::ops::RangeInclusive<u32> = 1..=5;
    pub const DEFAULT_SECONDS: u32 = 2;
    pub const FPS: u32 = 24;

    pub fn new(prompt: &str) -> Self {
        let (width, height) = Self::SIZES[0];
        VideoRequest { model: None, prompt: prompt.into(), width, height, seconds: Self::DEFAULT_SECONDS, seed: None, source: None }
    }
    /// コマ数（このモデルは 4 の倍数 + 1）
    pub fn frames(&self) -> u32 {
        self.seconds * Self::FPS + 1
    }
    pub fn size(&self) -> String {
        format!("{}x{}", self.width, self.height)
    }
    pub fn from_json(data: &[u8]) -> Result<Self, APIError> {
        let b = body(data)?;
        let mut r = Self::new(&prompt(&b)?);
        r.model = model(&b)?;
        if let Some(s) = b.get("size") {
            let found = Self::SIZES.iter().find(|(w, h)| s.as_str() == Some(&format!("{w}x{h}")));
            (r.width, r.height) = *found.ok_or_else(|| bad(format!("size must be one of {}", Self::SIZES.map(|(w, h)| format!("{w}x{h}")).join(", "))))?;
        }
        if let Some(s) = b.get("seconds") {
            // OpenAI は文字列（"4"）で送る
            let n = s.as_u64().or_else(|| s.as_str().and_then(|s| s.parse().ok())).and_then(|n| u32::try_from(n).ok());
            r.seconds = n.filter(|n| Self::SECONDS.contains(n)).ok_or_else(|| bad(format!("seconds must be from {} to {}", Self::SECONDS.start(), Self::SECONDS.end())))?;
        }
        r.seed = whole(&b, "seed", 0, i32::MAX as i64)?;
        r.source = b.get("input_reference").map(|i| openai::image(i.as_str().or_else(|| i["image_url"].as_str()))).transpose()?;
        Ok(r)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "lowercase")]
pub enum MediaKind {
    Image,
    Video,
}

/// モデルの部品 1 つ。版と中身（sha256）を固定する
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct MediaFile {
    /// 補助プログラムに渡す設定の名前
    pub key: &'static str,
    pub url: &'static str,
    pub bytes: u64,
    pub sha256: &'static str,
}

impl MediaFile {
    pub fn name(&self) -> &'static str {
        self.url.rsplit('/').next().unwrap_or(self.url)
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct MediaModel {
    pub id: &'static str,
    pub kind: MediaKind,
    pub license: &'static str,
    pub files: &'static [MediaFile],
    pub steps: u32,
    pub cfg: f64,
    pub method: &'static str,
    pub sigmas: &'static [f64],
    /// 作っている間に使う最大のメモリ（GB）。Mac で測った値。Windows の GPU ではまだ測っていない
    pub memory_gb: f64,
}

const FLUX: [MediaFile; 3] = [
    MediaFile {
        key: "diffusion_model_path",
        url: "https://huggingface.co/leejet/FLUX.2-klein-4B-GGUF/resolve/3b1f5a9dc3abb32238b053aeb3d823c30afdacbd/flux-2-klein-4b-Q8_0.gguf",
        bytes: 4_300_629_440,
        sha256: "0bba6951258ec8f92d51114a8fa13e66828297bfff58a738f52729b3ef66fa28",
    },
    MediaFile {
        key: "llm_path",
        url: "https://huggingface.co/unsloth/Qwen3-4B-GGUF/resolve/22c9fc8a8c7700b76a1789366280a6a5a1ad1120/Qwen3-4B-Q4_K_M.gguf",
        bytes: 2_497_281_312,
        sha256: "f6f851777709861056efcdad3af01da38b31223a3ba26e61a4f8bf3a2195813a",
    },
    MediaFile {
        key: "vae_path",
        url: "https://huggingface.co/black-forest-labs/FLUX.2-small-decoder/resolve/a3efc24f613ef42d9428af62fdbd6f5fd8856c4a/full_encoder_small_decoder.safetensors",
        bytes: 249_519_092,
        sha256: "ea4273f02d1fafbf8e1d1c2cf6018ed8748652eb0bf34f2dd91171f16f15ab62",
    },
];

const WAN: [MediaFile; 3] = [
    MediaFile {
        key: "diffusion_model_path",
        url: "https://huggingface.co/Green-Sky/FastWan2.2-TI2V-5B-FullAttn-GGUF/resolve/3e8fe5537b1200654868aa24ea8d0f4012fb3a1e/FastWan2.2-TI2V-5B-q6_k.gguf",
        bytes: 4_210_247_200,
        sha256: "416a87e30f2328dbefd7666ac90b395ead74f443748ff31c83483ac4ac6121cc",
    },
    MediaFile {
        key: "t5xxl_path",
        url: "https://huggingface.co/city96/umt5-xxl-encoder-gguf/resolve/b535255bee98c2b0a59ea7c0ae2dcd0c6657b3b7/umt5-xxl-encoder-Q4_K_M.gguf",
        bytes: 3_655_145_312,
        sha256: "17cf97a5bbbc60a646d6105b832b6f657ce904a8a1ad970e4b59df0c67584a40",
    },
    MediaFile {
        key: "taesd_path",
        url: "https://raw.githubusercontent.com/madebyollin/taehv/9055eee0391548d1787938d040a161cbe396bf98/safetensors/taew2_2.safetensors",
        bytes: 22_848_048,
        sha256: "b84609b2a133d48434bd9636bfcb44bf05168dc436e2d3cecf26256faa1f5325",
    },
];

pub const MODELS: [MediaModel; 2] = [
    MediaModel { id: "FLUX.2-klein-4B", kind: MediaKind::Image, license: "Apache-2.0", files: &FLUX, steps: 4, cfg: 1.0, method: "euler", sigmas: &[], memory_gb: 5.2 },
    MediaModel { id: "FastWan2.2-TI2V-5B", kind: MediaKind::Video, license: "Apache-2.0 / MIT", files: &WAN, steps: 3, cfg: 1.0, method: "lcm", sigmas: &[1.0, 0.757, 0.522, 0.0], memory_gb: 5.7 },
];

pub fn find(id: &str) -> Option<&'static MediaModel> {
    MODELS.iter().find(|m| m.id == id)
}

impl MediaModel {
    /// 見込みをこれだけ超えたら、作るのをやめる（GB）
    pub fn limit_gb(&self) -> f64 {
        self.memory_gb * 1.5
    }
    pub fn bytes(&self) -> u64 {
        self.files.iter().map(|f| f.bytes).sum()
    }
    pub fn directory(&self, models: &Path) -> PathBuf {
        models.join("media").join(self.id)
    }
    /// 全部の部品がそろっているか（中身は取ったときに照合してあるので、ここでは大きさだけ見る）
    pub fn is_installed(&self, models: &Path) -> bool {
        let d = self.directory(models);
        self.files.iter().all(|f| std::fs::metadata(d.join(f.name())).map(|m| m.len() == f.bytes).unwrap_or(false))
    }

    fn job(&self, models: &Path, prompt: &str, (w, h): (u32, u32), seed: i64, folder: &Path, name: &str, source: Option<&Path>) -> Value {
        let d = self.directory(models);
        let parts: serde_json::Map<String, Value> = self.files.iter().map(|f| (f.key.to_string(), json!(d.join(f.name()).to_string_lossy()))).collect();
        let mut o = json!({"model": parts, "prompt": prompt, "width": w, "height": h, "steps": self.steps, "cfg": self.cfg, "seed": seed,
                           "folder": folder.to_string_lossy(), "name": name});
        if let Some(s) = source {
            o["source"] = json!(s.to_string_lossy());
        }
        o
    }
    /// 補助プログラムに渡す仕事
    #[allow(clippy::too_many_arguments)]
    pub fn image_job(&self, models: &Path, r: &ImageRequest, seed: i64, folder: &Path, name: &str, source: Option<&Path>, style: Option<&Style>) -> Value {
        let prompt = style.map_or_else(|| r.prompt.clone(), |s| s.prompt(&r.prompt));
        let mut o = self.job(models, &prompt, (r.width, r.height), seed, folder, name, source);
        o["count"] = json!(r.count);
        if let Some(s) = style {
            o["styles"] = json!([{"path": s.file.to_string_lossy(), "scale": r.style_strength}]);
        }
        o
    }
    pub fn video_job(&self, models: &Path, r: &VideoRequest, seed: i64, folder: &Path, name: &str, source: Option<&Path>) -> Value {
        let mut o = self.job(models, &r.prompt, (r.width, r.height), seed, folder, name, source);
        o["frames"] = json!(r.frames());
        o["fps"] = json!(VideoRequest::FPS);
        o["method"] = json!(self.method);
        o["sigmas"] = json!(self.sigmas);
        o
    }
}

/// 補助プログラムが、標準出力に 1 行ずつ書く知らせ
#[derive(Clone, Debug, PartialEq)]
pub enum MediaEvent {
    Progress { stage: String, done: u32, total: u32 },
    /// 1 ステップ終わって待っている。「go」を送るまで進まない（この間に PC を休ませる）
    Wait,
    Saved { path: PathBuf, seed: i64 },
    /// 学習：この回での外れ具合（学んだ例・学習に使っていない例）
    Metric { step: u32, loss: f64, check: Option<f64> },
    /// 学習：同じ質問への、前と後の答え
    Sample { question: String, before: String, after: String },
    Done,
    Failed(String),
}

impl MediaEvent {
    pub fn parse(line: &str) -> Option<Self> {
        let j: Value = serde_json::from_str(line).ok()?;
        let n = |k: &str| j[k].as_u64().unwrap_or(0) as u32;
        Some(match j["event"].as_str()? {
            "progress" => MediaEvent::Progress { stage: j["stage"].as_str().unwrap_or("").into(), done: n("done"), total: n("total") },
            "wait" => MediaEvent::Wait,
            "saved" => MediaEvent::Saved { path: j["path"].as_str()?.into(), seed: j["seed"].as_i64().unwrap_or(0) },
            "metric" => MediaEvent::Metric { step: n("step"), loss: j["loss"].as_f64().unwrap_or(0.0), check: j["check"].as_f64() },
            "sample" => {
                let s = |k: &str| j[k].as_str().unwrap_or("").to_string();
                MediaEvent::Sample { question: s("question"), before: s("before"), after: s("after") }
            }
            "done" => MediaEvent::Done,
            "error" => MediaEvent::Failed(j["message"].as_str().unwrap_or("unknown error").into()),
            _ => return None,
        })
    }
}

// MARK: 動画の頼みの一覧

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum JobStatus {
    Queued,
    InProgress,
    Completed,
    Failed,
}

impl JobStatus {
    pub fn as_str(&self) -> &'static str {
        match self {
            JobStatus::Queued => "queued",
            JobStatus::InProgress => "in_progress",
            JobStatus::Completed => "completed",
            JobStatus::Failed => "failed",
        }
    }
}

struct Job {
    owner: String,
    model: String,
    size: String,
    seconds: u32,
    created: i64,
    status: JobStatus,
    progress: u32,
    finished: Option<(Instant, i64)>,
    error: Option<String>,
    file: Option<PathBuf>,
    folder: PathBuf,
    /// 捨てると、作っている途中のものが止まる
    task: Option<tokio::task::JoinHandle<()>>,
}

impl Drop for Job {
    fn drop(&mut self) {
        if let Some(t) = &self.task {
            t.abort();
        }
        let _ = std::fs::remove_dir_all(&self.folder);
    }
}

/// 動画の頼みの一覧。頼んだアプリ（owner）にだけ見せ、できた動画は 1 時間で消す
pub struct VideoJobs {
    jobs: Mutex<HashMap<String, Job>>,
    root: PathBuf,
    keep: Duration,
}

impl VideoJobs {
    pub const KEEP: Duration = Duration::from_secs(3600);
    /// 1 つのアプリが同時に待たせておける数
    pub const MAX_PER_OWNER: usize = 4;

    pub fn new(root: PathBuf, keep: Duration) -> Arc<Self> {
        Arc::new(VideoJobs { jobs: Mutex::default(), root, keep })
    }

    fn sweep(&self) {
        let keep = self.keep;
        self.jobs.lock().retain(|_, j| j.finished.map(|(at, _)| at.elapsed() < keep).unwrap_or(true));
    }

    /// 受け付けてすぐ返す。作るのは裏で進める。work は、置き場所と、進み具合（%）の知らせ先を受け取る
    pub fn start<F, Fut>(self: &Arc<Self>, r: &VideoRequest, model: &str, owner: &str, work: F) -> Result<Value, APIError>
    where
        F: FnOnce(PathBuf, Arc<dyn Fn(u32) + Send + Sync>) -> Fut + Send + 'static,
        Fut: std::future::Future<Output = Result<PathBuf, APIError>> + Send,
    {
        self.sweep();
        let id = format!("video_{}", uuid::Uuid::new_v4().simple());
        let folder = self.root.join(&id);
        let mut jobs = self.jobs.lock();
        if jobs.values().filter(|j| j.owner == owner && j.finished.is_none()).count() >= Self::MAX_PER_OWNER {
            return Err(APIError::new(429, format!("this app already has {} videos waiting; try again later", Self::MAX_PER_OWNER)).with_code(APIError::TOO_MANY_REQUESTS).retry(60));
        }
        std::fs::create_dir_all(&folder).map_err(|e| APIError::new(500, e.to_string()))?;
        jobs.insert(
            id.clone(),
            Job {
                owner: owner.into(),
                model: model.into(),
                size: r.size(),
                seconds: r.seconds,
                created: chrono::Utc::now().timestamp(),
                status: JobStatus::Queued,
                progress: 0,
                finished: None,
                error: None,
                file: None,
                folder: folder.clone(),
                task: None,
            },
        );
        let (me, key) = (Arc::downgrade(self), id.clone());
        let tell = {
            let (me, key) = (me.clone(), key.clone());
            Arc::new(move |p: u32| {
                if let Some(me) = me.upgrade() {
                    if let Some(j) = me.jobs.lock().get_mut(&key).filter(|j| j.finished.is_none()) {
                        j.status = JobStatus::InProgress;
                        j.progress = j.progress.max(p.min(99));
                    }
                }
            })
        };
        let task = tokio::spawn(async move {
            let made = work(folder, tell).await;
            let Some(me) = me.upgrade() else { return };
            let mut jobs = me.jobs.lock();
            let Some(j) = jobs.get_mut(&key) else { return };
            j.finished = Some((Instant::now(), chrono::Utc::now().timestamp()));
            match made {
                Ok(f) => {
                    j.file = Some(f);
                    j.progress = 100;
                    j.status = JobStatus::Completed;
                }
                Err(e) => {
                    j.error = Some(e.message);
                    j.status = JobStatus::Failed;
                }
            }
        });
        let job = jobs.get_mut(&id).unwrap();
        job.task = Some(task);
        Ok(self.json(&id, job))
    }

    fn json(&self, id: &str, j: &Job) -> Value {
        let mut o = json!({"id": id, "object": "video", "model": j.model, "status": j.status.as_str(), "progress": j.progress,
                           "created_at": j.created, "seconds": j.seconds.to_string(), "size": j.size});
        if let Some((_, at)) = j.finished {
            o["completed_at"] = json!(at);
            o["expires_at"] = json!(at + self.keep.as_secs() as i64);
        }
        if let Some(e) = &j.error {
            o["error"] = json!({"code": "video_generation_failed", "message": e});
        }
        o
    }

    fn missing(id: &str) -> APIError {
        APIError::new(404, format!("video '{id}' was not found"))
    }

    pub fn list(&self, owner: &str) -> Value {
        self.sweep();
        let jobs = self.jobs.lock();
        let mut l: Vec<(&String, &Job)> = jobs.iter().filter(|(_, j)| j.owner == owner).collect();
        l.sort_by_key(|(_, j)| -j.created);
        json!({"object": "list", "data": l.into_iter().map(|(id, j)| self.json(id, j)).collect::<Vec<_>>()})
    }
    pub fn get(&self, id: &str, owner: &str) -> Result<Value, APIError> {
        self.sweep();
        self.jobs.lock().get(id).filter(|j| j.owner == owner).map(|j| self.json(id, j)).ok_or_else(|| Self::missing(id))
    }
    /// できた動画のファイル
    pub fn file(&self, id: &str, owner: &str) -> Result<PathBuf, APIError> {
        self.sweep();
        let jobs = self.jobs.lock();
        let j = jobs.get(id).filter(|j| j.owner == owner).ok_or_else(|| Self::missing(id))?;
        j.file.clone().ok_or_else(|| APIError::new(409, format!("the video is not ready ({})", j.status.as_str())))
    }
    /// 止める・消す
    pub fn remove(&self, id: &str, owner: &str) -> Result<Value, APIError> {
        let mut jobs = self.jobs.lock();
        if !jobs.get(id).is_some_and(|j| j.owner == owner) {
            return Err(Self::missing(id));
        }
        jobs.remove(id);
        Ok(json!({"id": id, "object": "video.deleted", "deleted": true}))
    }
    pub fn clear(&self) {
        self.jobs.lock().clear();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const PNG: &str = "data:image/png;base64,iVBORw0KGgo=";

    #[test]
    fn image_requests() {
        let r = ImageRequest::from_json(br#"{"prompt":" cat ","size":"512x768","n":2,"seed":7,"model":null}"#).unwrap();
        assert_eq!((r.prompt.as_str(), r.width, r.height, r.count, r.seed, r.model), ("cat", 512, 768, 2, Some(7), None));
        assert!(ImageRequest::from_json(format!(r#"{{"prompt":"a","image":"{PNG}"}}"#).as_bytes()).unwrap().source.is_some());
        for b in ["[]", "{}", r#"{"prompt":" "}"#, r#"{"prompt":"a","size":"500x500"}"#, r#"{"prompt":"a","size":"1536x1536"}"#, r#"{"prompt":"a","n":0}"#, r#"{"prompt":"a","n":true}"#,
                  r#"{"prompt":"a","seed":-1}"#, r#"{"prompt":"a","stream":true}"#, r#"{"prompt":"a","response_format":"url"}"#, r#"{"prompt":"a","image":"C:\\x.png"}"#, r#"{"prompt":"a","model":""}"#] {
            assert_eq!(ImageRequest::from_json(b.as_bytes()).unwrap_err().status, 400, "{b}");
        }
    }

    #[test]
    fn video_requests() {
        let r = VideoRequest::from_json(br#"{"prompt":"a","size":"704x1280","seconds":"4"}"#).unwrap();
        assert_eq!((r.width, r.height, r.seconds, r.frames()), (704, 1280, 4, 97));
        assert!(VideoRequest::from_json(format!(r#"{{"prompt":"a","input_reference":{{"image_url":"{PNG}"}}}}"#).as_bytes()).unwrap().source.is_some());
        for b in [r#"{"prompt":"a","size":"640x368"}"#, r#"{"prompt":"a","seconds":0}"#, r#"{"prompt":"a","seconds":"60"}"#, r#"{"prompt":"a","seconds":1.5}"#, r#"{"prompt":"a","input_reference":{"file_id":"x"}}"#] {
            assert_eq!(VideoRequest::from_json(b.as_bytes()).unwrap_err().status, 400, "{b}");
        }
        assert!(VideoRequest::SIZES.iter().all(|(w, h)| w % 32 == 0 && h % 32 == 0));
    }

    #[test]
    fn models_are_pinned() {
        for m in &MODELS {
            for f in m.files {
                assert!(f.url.starts_with("https://") && f.url.split('/').any(|p| p.len() == 40 && p.chars().all(|c| c.is_ascii_hexdigit())), "{}", f.url);
                assert_eq!(f.sha256.len(), 64);
            }
        }
        let d = tempfile::tempdir().unwrap();
        assert!(!MODELS[0].is_installed(d.path()));
        let j = MODELS[1].video_job(d.path(), &VideoRequest::new("海"), 5, d.path(), "v", None);
        assert_eq!((j["frames"].as_u64(), j["method"].as_str(), j["sigmas"].as_array().unwrap().len()), (Some(49), Some("lcm"), 4));
        assert!(j["model"]["t5xxl_path"].as_str().unwrap().ends_with("umt5-xxl-encoder-Q4_K_M.gguf"));
    }

    #[test]
    fn events() {
        assert_eq!(MediaEvent::parse(r#"{"event":"wait"}"#), Some(MediaEvent::Wait));
        assert_eq!(MediaEvent::parse(r#"{"event":"progress","stage":"sampling","done":1,"total":4}"#), Some(MediaEvent::Progress { stage: "sampling".into(), done: 1, total: 4 }));
        assert_eq!(MediaEvent::parse("ggml: hello"), None);
    }

    async fn finished(jobs: &Arc<VideoJobs>, id: &str) -> Value {
        for _ in 0..500 {
            let j = jobs.get(id, "A").unwrap();
            if j.get("completed_at").is_some() {
                return j;
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        panic!("did not finish");
    }

    #[tokio::test]
    async fn jobs_belong_to_their_owner() {
        let d = tempfile::tempdir().unwrap();
        let jobs = VideoJobs::new(d.path().into(), VideoJobs::KEEP);
        let r = VideoRequest::new("a");
        let j = jobs.start(&r, "m", "A", |f, tell| async move {
            tell(40);
            std::fs::write(f.join("v.mp4"), b"x").unwrap();
            Ok(f.join("v.mp4"))
        }).unwrap();
        let id = j["id"].as_str().unwrap().to_string();
        assert_eq!(finished(&jobs, &id).await["status"], "completed");
        let file = jobs.file(&id, "A").unwrap();
        assert!(file.exists() && jobs.get(&id, "B").is_err() && jobs.remove(&id, "B").is_err() && jobs.file(&id, "B").is_err());
        assert_eq!(jobs.list("B")["data"].as_array().unwrap().len(), 0);
        jobs.remove(&id, "A").unwrap();
        assert!(!file.exists());

        let f = jobs.start(&r, "m", "A", |_, _| async { Err(APIError::new(503, "no memory")) }).unwrap();
        assert_eq!(finished(&jobs, f["id"].as_str().unwrap()).await["error"]["message"], "no memory");
        // 待たせておける数。ほかのアプリは待たされない
        let slow = |f: PathBuf, _: Arc<dyn Fn(u32) + Send + Sync>| async move {
            tokio::time::sleep(Duration::from_secs(60)).await;
            Ok(f)
        };
        for _ in 0..VideoJobs::MAX_PER_OWNER {
            jobs.start(&r, "m", "A", slow).unwrap();
        }
        assert_eq!(jobs.start(&r, "m", "A", slow).unwrap_err().status, 429);
        let b = jobs.start(&r, "m", "B", slow).unwrap();
        assert_eq!(jobs.file(b["id"].as_str().unwrap(), "B").unwrap_err().status, 409);
        jobs.clear();
        assert_eq!(jobs.list("A")["data"].as_array().unwrap().len(), 0);
    }

    #[tokio::test]
    async fn finished_videos_expire() {
        let d = tempfile::tempdir().unwrap();
        let jobs = VideoJobs::new(d.path().into(), Duration::from_millis(50));
        let j = jobs.start(&VideoRequest::new("a"), "m", "A", |f, _| async { Ok(f) }).unwrap();
        tokio::time::sleep(Duration::from_millis(300)).await;
        assert!(jobs.get(j["id"].as_str().unwrap(), "A").is_err());
    }

    #[test]
    fn styles_are_found_and_used() {
        let d = tempfile::tempdir().unwrap();
        let put = |n: &str, json: &str, weights: bool| {
            let p = d.path().join(n);
            std::fs::create_dir_all(&p).unwrap();
            std::fs::write(p.join(Style::INFO), json).unwrap();
            if weights {
                std::fs::write(p.join(Style::WEIGHTS), b"x").unwrap();
            }
        };
        // Mac 版が書く形（使わない項目もある）
        put("a", r#"{"name":"切り絵","trigger":"kirie01","model":"FLUX.2-klein-4B","images":10,"steps":200,"created":1.5}"#, true);
        put("b", r#"{"name":"途中","trigger":"abc","model":"m"}"#, false);
        put("c", r#"{"name":"悪い","trigger":"a b","model":"m"}"#, true);
        let all = Style::all(d.path());
        assert_eq!(all.iter().map(|s| s.name.as_str()).collect::<Vec<_>>(), ["切り絵"]);
        assert_eq!((all[0].prompt("a cat"), all[0].prompt("a cat, Kirie01")), ("kirie01 style, a cat".into(), "a cat, Kirie01".into()));

        let r = ImageRequest::from_json(r#"{"prompt":"a cat","style":"切り絵","style_strength":0.8}"#.as_bytes()).unwrap();
        assert_eq!((r.style.as_deref(), r.style_strength), (Some("切り絵"), 0.8));
        let m = MODELS.iter().find(|m| m.kind == MediaKind::Image).unwrap();
        let o = m.image_job(d.path(), &r, 1, d.path(), "n", None, Some(&all[0]));
        assert_eq!((o["prompt"].as_str(), o["styles"][0]["scale"].as_f64()), (Some("kirie01 style, a cat"), Some(0.8)));
        assert!(m.image_job(d.path(), &r, 1, d.path(), "n", None, None).get("styles").is_none());
        for b in [r#""style":3"#, r#""style":"""#, r#""style_strength":3"#, r#""style_strength":"x""#] {
            assert_eq!(ImageRequest::from_json(format!("{{\"prompt\":\"a\",{b}}}").as_bytes()).unwrap_err().status, 400, "{b}");
        }
    }
}
