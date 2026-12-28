//! 会話の話し方・答え方の学習（LoRA）。材料・進み具合・できたもの。計算は補助プログラム lisorizon-train がする

use super::create::recycle;
use super::App;
use lisorizon_core::config::paths;
use lisorizon_core::conversation::Conversation;
use lisorizon_core::error::APIError;
use lisorizon_core::governor::GovernorPacer;
use lisorizon_core::lang::say;
use lisorizon_core::media::MediaEvent;
use lisorizon_core::scheduling::Priority;
use lisorizon_core::training::{memory_gb, AdapterInfo, Example, Strength, TrainingJob, TrainingSet, Turn, RANK, TOKEN_CHOICES};
use lisorizon_engine::media::{train, Order};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use tokio::sync::Notify;

const JOB: &str = "job.json";
const SAMPLES: &str = "samples.json";
/// 材料のファイルの大きさの上限
const MAX_FILE: u64 = 50 * 1024 * 1024;

#[derive(Clone, Debug, Serialize)]
pub struct Point {
    step: u32,
    loss: f64,
    check: Option<f64>,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Compared {
    question: String,
    before: String,
    after: String,
}

/// 途中で止まった学習を、続きから始めるための控え
#[derive(Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Unfinished {
    job: TrainingJob,
    info: AdapterInfo,
    need_gb: f64,
}

/// 画面に出す様子
#[derive(Default)]
pub struct Desk {
    set: TrainingSet,
    personal: usize,
    /// 材料の出どころ
    sources: Vec<String>,
    /// waiting・loading・training・finishing。学習していなければ None
    stage: Option<&'static str>,
    done: u32,
    total: u32,
    points: Vec<Point>,
    compared: Vec<Compared>,
    finished: Option<String>,
    problem: Option<String>,
    made: Vec<(AdapterInfo, PathBuf)>,
    unfinished: Option<String>,
}

/// 画面からの頼み
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TrainForm {
    base: String,
    name: String,
    strength: Strength,
    max_tokens: u32,
    #[serde(default)]
    questions: String,
}

pub(super) fn folder() -> PathBuf {
    paths::home().join("adapters")
}

fn pending() -> Option<(PathBuf, Unfinished)> {
    std::fs::read_dir(folder()).ok()?.flatten().map(|e| e.path()).find_map(|d| Some((d.clone(), serde_json::from_slice(&std::fs::read(d.join(JOB)).ok()?).ok()?)))
}

impl App {
    /// 補助プログラム（アプリの隣）
    fn train_helper() -> Option<PathBuf> {
        let p = std::env::current_exe().ok()?.parent()?.join("lisorizon-train.exe");
        p.is_file().then_some(p)
    }

    pub(super) fn training_json(&self) -> Value {
        // この PC で、長さごとに要るメモリ（GB）。初めはファイルを読むので、画面の鍵を持たずに
        let models = self.ui.lock().models.clone();
        let bases: Vec<Value> = models.iter().filter(|m| m.adapter.is_none()).filter_map(|m| {
            let f = self.train_shapes.lock().entry(m.path.clone()).or_insert_with(|| shape(&m.path)).as_ref().copied()?;
            Some(json!({"name": m.name, "need": TOKEN_CHOICES.map(|t| memory_gb(m.gb * 1.0737, f.0, f.1, f.2, t))}))
        }).collect();
        let budget = self.train_budget();
        let ui = self.ui.lock();
        let d = &ui.training;
        json!({
            "helper": Self::train_helper().is_some(),
            "bases": bases,
            "tokenChoices": TOKEN_CHOICES,
            "budgetGB": budget,
            "count": d.set.examples.len(), "duplicates": d.set.duplicates, "personal": d.personal, "sources": d.sources,
            "min": TrainingSet::MIN, "max": TrainingSet::MAX,
            "stage": d.stage, "done": d.done, "total": d.total, "points": d.points, "compared": d.compared,
            "finished": d.finished, "problem": d.problem, "unfinished": d.unfinished,
            "made": d.made.iter().map(|(i, _)| json!({"model": i.model(), "name": i.name, "base": i.base, "examples": i.examples, "created": i.created, "ready": ui.models.iter().any(|m| m.name == i.model())})).collect::<Vec<_>>(),
        })
    }

    fn train_budget(&self) -> f64 {
        let p = self.pool.policy();
        match p.gpu_gb.filter(|g| p.gpu && *g >= 3.0) {
            Some(g) => p.budget_gb.min(g),
            None => p.budget_gb,
        }
    }

    /// できたもの・途中のものを数え直す
    pub(super) fn refresh_training(&self) {
        let (made, un) = (AdapterInfo::all(&folder()), pending().map(|(_, u)| u.info.name));
        let mut ui = self.ui.lock();
        ui.training.made = made;
        ui.training.unfinished = un;
    }

    // MARK: 材料

    pub fn train_add_files(&self, files: Vec<String>) {
        for f in files {
            let p = Path::new(&f);
            let name = p.file_name().unwrap_or_default().to_string_lossy().into_owned();
            let ok = std::fs::metadata(p).map(|m| m.is_file() && m.len() <= MAX_FILE).unwrap_or(false);
            let text = if ok { std::fs::read(p).ok().and_then(|b| String::from_utf8(b).ok()) } else { None };
            let mut ui = self.ui.lock();
            let d = &mut ui.training;
            d.problem = None;
            let Some(text) = text else {
                d.problem = Some(say(&format!("{name} を読めません（UTF-8 の文のファイル、50 MB まで）。"), &format!("{name} could not be read (UTF-8 text, 50 MB or less).")));
                continue;
            };
            let (e, bad) = TrainingSet::read(&text);
            if e.is_empty() {
                d.problem = Some(say(&format!("{name} に、読める例がありません。1 行に 1 つ、{{\"prompt\":\"…\",\"completion\":\"…\"}} の形で書いてください。"), &format!("No examples were found in {name}. Put one {{\"prompt\":\"…\",\"completion\":\"…\"}} on each line.")));
                continue;
            }
            if !bad.is_empty() {
                let n: Vec<String> = bad.iter().take(10).map(|n| n.to_string()).collect();
                d.problem = Some(say("読めなかった行：", "Lines that could not be read: ") + &n.join(", ") + if bad.len() > 10 { " …" } else { "" });
            }
            d.sources.push(say(&format!("{name}（{} 例）", e.len()), &format!("{name} ({} examples)", e.len())));
            d.set.add(e);
            d.personal = d.set.personal();
        }
        self.emit_state();
    }

    pub fn train_add_chats(&self, chats: Vec<Conversation>) {
        let mut all: Vec<Example> = vec![];
        for c in &chats {
            let turns: Vec<Turn> = c.messages.iter().filter(|m| !m.compacted && ["user", "assistant"].contains(&m.role.as_str()) && !m.text.is_empty()).map(|m| Turn::new(&m.role, &m.text)).collect();
            all.extend(Example::from_turns(&turns));
        }
        {
            let mut ui = self.ui.lock();
            let d = &mut ui.training;
            d.problem = None;
            if all.is_empty() {
                d.problem = Some(say("選んだ会話に、使える答えがありません。", "The selected chats have no usable answers."));
            } else {
                d.sources.push(say(&format!("会話 {} 件（{} 例）", chats.len(), all.len()), &format!("{} chats ({} examples)", chats.len(), all.len())));
                d.set.add(all);
                d.personal = d.set.personal();
            }
        }
        self.emit_state();
    }

    pub fn train_clear(&self) {
        {
            let mut ui = self.ui.lock();
            let d = &mut ui.training;
            (d.set, d.personal, d.sources, d.problem) = (TrainingSet::default(), 0, vec![], None);
        }
        self.emit_state();
    }

    // MARK: 学習

    pub fn train_start(self: &Arc<Self>, f: TrainForm) -> Result<(), String> {
        let name = f.name.trim().to_string();
        let (m, set, taken) = {
            let ui = self.ui.lock();
            if ui.training.stage.is_some() {
                return Err(say("もう学習しています。", "Training is already running."));
            }
            let m = ui.models.iter().find(|m| m.name == f.base && m.adapter.is_none()).cloned();
            (m.ok_or_else(|| say("元にするモデルを選んでください。", "Choose a base model."))?, ui.training.set.clone(), ui.training.made.iter().any(|(i, _)| i.base == f.base && i.name == name))
        };
        if !(TrainingSet::MIN..=TrainingSet::MAX).contains(&set.examples.len()) {
            return Err(say(&format!("例は {} 個から {} 個までです。", TrainingSet::MIN, TrainingSet::MAX), &format!("Use {} to {} examples.", TrainingSet::MIN, TrainingSet::MAX)));
        }
        if !AdapterInfo::valid_name(&name) || taken || !TOKEN_CHOICES.contains(&f.max_tokens) {
            return Err(say("名前は、まだ使っていない 40 字までの文字・数字・空白・-・_ にしてください。", "Use a new name of up to 40 letters, numbers, spaces, - and _."));
        }
        let (hidden, vocabulary, layers) = shape(&m.path).ok_or_else(|| say("このモデルは学習に使えません。", "This model cannot be trained."))?;
        let need_gb = memory_gb(m.gb * 1.0737, hidden, vocabulary, layers, f.max_tokens);
        if need_gb > self.train_budget() {
            return Err(say("この PC のメモリでは足りません。小さいモデルか、短い長さを選んでください。", "This PC does not have enough memory. Choose a smaller model or a shorter length."));
        }
        let (learn, check) = set.split();
        let dir = folder().join(uuid::Uuid::new_v4().to_string());
        let mut questions: Vec<String> = f.questions.lines().map(str::trim).filter(|q| !q.is_empty()).take(3).map(|q| q.chars().take(500).collect()).collect();
        if questions.is_empty() {
            questions = check.iter().take(2).filter_map(|e| e.context.iter().rev().find(|t| t.role == "user")).map(|t| t.content.chars().take(500).collect()).collect();
        }
        let u = Unfinished {
            info: AdapterInfo { name, base: m.name.clone(), fingerprint: AdapterInfo::fingerprint(&m.path).unwrap_or_default(), examples: set.examples.len(), steps: 0, created: 0, before: None, after: None },
            job: TrainingJob {
                train: dir.join("train.jsonl"),
                check: dir.join("check.jsonl"),
                output: dir.clone(),
                steps: f.strength.steps(learn.len()),
                rank: RANK,
                max_tokens: f.max_tokens,
                rate: f.strength.rate(),
                seed: 7,
                questions,
                model: m.path,
            },
            need_gb,
        };
        let write = || -> std::io::Result<()> {
            std::fs::create_dir_all(&dir)?;
            paths::write_private(&TrainingSet::jsonl(&learn), &u.job.train)?;
            paths::write_private(&TrainingSet::jsonl(&check), &u.job.check)?;
            paths::write_private(&serde_json::to_vec(&u)?, &dir.join(JOB))
        };
        if let Err(e) = write() {
            let _ = std::fs::remove_dir_all(&dir);
            return Err(e.to_string());
        }
        self.train_run(dir, u);
        Ok(())
    }

    /// 途中のものを、続きから
    pub fn train_resume(self: &Arc<Self>) {
        if let Some((d, u)) = pending().filter(|_| self.ui.lock().training.stage.is_none()) {
            self.train_run(d, u);
        }
    }
    pub fn train_discard(&self) {
        if self.ui.lock().training.stage.is_none() {
            if let Some((d, _)) = pending() {
                let _ = std::fs::remove_dir_all(d);
            }
        }
        self.refresh_training();
        self.emit_state();
    }
    /// 止める。途中の控えは残る
    pub fn train_stop(&self) {
        if let Some(s) = self.train_stop.lock().as_ref() {
            s.notify_one();
        }
    }
    pub(super) fn training_busy(&self) -> bool {
        self.train_stop.lock().is_some()
    }

    fn train_run(self: &Arc<Self>, dir: PathBuf, u: Unfinished) {
        let stop = Arc::new(Notify::new());
        {
            let mut slot = self.train_stop.lock();
            if slot.is_some() || self.ui.lock().closing {
                return;
            }
            *slot = Some(stop.clone());
        }
        {
            let mut ui = self.ui.lock();
            let d = &mut ui.training;
            (d.stage, d.done, d.total, d.problem, d.finished) = (Some("waiting"), 0, 0, None, None);
            d.points.clear();
            d.compared.clear();
        }
        self.emit_state();
        let app = self.clone();
        tauri::async_runtime::spawn(async move {
            let r = tokio::select! {
                r = app.train_job(&dir, u) => r,
                _ = stop.notified() => Ok(()),
            };
            {
                let mut ui = app.ui.lock();
                ui.training.stage = None;
                if let Err(e) = r {
                    ui.training.problem = Some(e.message);
                }
            }
            *app.train_stop.lock() = None;
            app.refresh_training();
            app.refresh();
            app.emit_state();
        });
    }

    async fn train_job(self: &Arc<Self>, dir: &Path, u: Unfinished) -> Result<(), APIError> {
        let helper = Self::train_helper().ok_or_else(|| APIError::new(500, say("学習のための部品が、このアプリに入っていません。", "The training part is missing from this app.")))?;
        if AdapterInfo::fingerprint(&u.job.model).as_ref() != Some(&u.info.fingerprint) {
            return Err(APIError::new(409, say("元のモデルが変わったので、続きから始められません。", "The base model changed, so training cannot continue.")));
        }
        let weak = Arc::downgrade(self);
        let order = Order {
            priority: Priority::Low,
            owner: "training".into(),
            from_app: false,
            pacer: Arc::new(GovernorPacer(self.governor.clone())),
            tell: Arc::new(move |e| {
                let Some(app) = weak.upgrade() else { return };
                {
                    let mut ui = app.ui.lock();
                    let d = &mut ui.training;
                    match e {
                        MediaEvent::Progress { stage, .. } if stage == "loading" => d.stage = Some("loading"),
                        MediaEvent::Progress { done, total, .. } => (d.stage, d.done, d.total) = (Some(if done < total { "training" } else { "finishing" }), done, total),
                        MediaEvent::Metric { step, loss, check } => d.points.push(Point { step, loss, check }),
                        MediaEvent::Sample { question, before, after } => {
                            d.stage = Some("finishing");
                            d.compared.push(Compared { question, before, after });
                        }
                        _ => return,
                    }
                }
                app.emit_state();
            }),
        };
        train(&self.pool, &helper, &serde_json::to_value(&u.job).unwrap_or_default(), u.need_gb, &order).await?;
        let mut info = u.info;
        let compared = {
            let mut ui = self.ui.lock();
            // 最後の知らせは、残した回とその外れ具合
            if let Some(p) = ui.training.points.pop() {
                (info.steps, info.before, info.after) = (p.step as usize, Some(p.loss), p.check);
            }
            ui.training.finished = Some(info.model());
            ui.training.compared.clone()
        };
        info.created = chrono::Utc::now().timestamp_millis();
        let write = |name: &str, d: Vec<u8>| paths::write_private(&d, &dir.join(name)).map_err(|e| APIError::new(500, e.to_string()));
        write(SAMPLES, serde_json::to_vec(&compared).unwrap_or_default())?;
        write(AdapterInfo::FILE, serde_json::to_vec(&info).unwrap_or_default())?;
        for f in [JOB, "train.jsonl", "check.jsonl"] {
            let _ = std::fs::remove_file(dir.join(f));
        }
        Ok(())
    }

    /// 前と後の答え
    pub fn train_samples(&self, model: &str) -> Vec<Compared> {
        let dir = self.ui.lock().training.made.iter().find(|(i, _)| i.model() == model).map(|(_, d)| d.clone());
        dir.and_then(|d| serde_json::from_slice(&std::fs::read(d.join(SAMPLES)).ok()?).ok()).unwrap_or_default()
    }

    pub async fn train_delete(self: &Arc<Self>, model: &str) {
        let dir = self.ui.lock().training.made.iter().find(|(i, _)| i.model() == model).map(|(_, d)| d.clone());
        let Some(dir) = dir else { return };
        self.unload(model).await;
        if !recycle(&dir) {
            self.ui.lock().training.problem = Some(say("ごみ箱に入れられませんでした。", "Could not move it to the Recycle Bin."));
        }
        self.refresh_training();
        self.refresh();
        self.emit_state();
    }
}

/// 見込みに使うモデルの形：幅・語彙の数・層の数。学習できない種類なら None
fn shape(p: &Path) -> Option<(u64, u64, u64)> {
    let g = lisorizon_core::gguf::GgufInfo::read(p).ok()?;
    let a = g.architecture()?.to_string();
    // 学習の部品（qvac-fabric）が確かめている種類だけ
    if !["llama", "qwen3", "qwen35", "gemma3", "gemma4"].contains(&a.as_str()) {
        return None;
    }
    let n = |k: &str| g.get(&format!("{a}.{k}")).and_then(|m| m.as_u64());
    Some((n("embedding_length")?, n("vocab_size").unwrap_or(262_144), n("block_count")?))
}
