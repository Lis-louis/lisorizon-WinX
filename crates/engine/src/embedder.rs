//! 埋め込み：文を、意味の数の並びにする小さなモデル（POST /v1/embeddings と、資料の検索で使う）。
//! 会話のモデルとは別に 1 つだけ持ち、計算の順番待ち（gate）は会話と同じ列に並ぶ

use crate::engine::{backend, threads};
use crate::models::ModelInfo;
use crate::pool::ModelPool;
use lisorizon_core::error::APIError;
use lisorizon_core::governor::Pacer;
use lisorizon_core::scheduling::{self as sched, Priority};
use llama_cpp_2::context::params::LlamaContextParams;
use llama_cpp_2::context::LlamaContext;
use llama_cpp_2::llama_batch::LlamaBatch;
use llama_cpp_2::model::params::LlamaModelParams;
use llama_cpp_2::model::LlamaModel;
use parking_lot::Mutex;
use std::num::NonZeroU32;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{mpsc, Arc};
use std::time::Instant;
use tokio::sync::oneshot;

/// 1 つの文の長さの上限（字句数）。これより長い文は、後ろを切る
const MAX_TOKENS: u32 = 4_096;

type Vectors = Result<(Vec<Vec<f32>>, usize), String>;
struct Job {
    texts: Vec<String>,
    cancel: Arc<AtomicBool>,
    done: oneshot::Sender<Vectors>,
}

/// 読み込んだモデル。tx を捨てると、スレッドが終わってメモリが戻る
struct Loaded {
    name: String,
    tx: mpsc::Sender<Job>,
    thread: std::thread::JoinHandle<()>,
    used: Instant,
}

pub struct Embedders {
    pool: Arc<ModelPool>,
    catalog: Mutex<Vec<ModelInfo>>,
    slot: tokio::sync::Mutex<Option<Loaded>>,
}

/// 頼んだ側が離れたら、計算もやめる
struct Stop(Arc<AtomicBool>);
impl Drop for Stop {
    fn drop(&mut self) {
        self.0.store(true, Ordering::SeqCst);
    }
}

impl Embedders {
    pub fn new(pool: Arc<ModelPool>) -> Arc<Self> {
        Arc::new(Embedders { pool, catalog: Mutex::default(), slot: Default::default() })
    }
    pub fn set_catalog(&self, m: Vec<ModelInfo>) {
        *self.catalog.lock() = m;
    }
    pub fn models(&self) -> Vec<ModelInfo> {
        self.catalog.lock().clone()
    }

    /// 名前が無ければ、1 つだけ入っているものを使う
    pub fn pick(&self, name: Option<&str>) -> Result<ModelInfo, APIError> {
        let all = self.models();
        match name {
            Some(n) => all.into_iter().find(|m| m.name == n).ok_or_else(|| {
                if self.pool.models().iter().any(|m| m.name == n) {
                    APIError::new(400, format!("the model '{n}' is not an embedding model"))
                } else {
                    APIError::new(404, format!("model '{n}' was not found"))
                }
            }),
            None if all.len() == 1 => Ok(all[0].clone()),
            None => Err(APIError::new(400, if all.is_empty() { "no embedding model is on this PC" } else { "model is required (more than one embedding model is on this PC)" })),
        }
    }

    /// 文ごとに、長さ 1 にそろえた数の並びと、使った字句の数を返す。計算のあとは、保護の決まりで休む
    pub async fn embed(&self, m: &ModelInfo, texts: Vec<String>, priority: Priority, owner: &str, pacer: Arc<dyn Pacer>) -> Result<(Vec<Vec<f32>>, usize), APIError> {
        let mut slot = self.slot.lock().await;
        let p = self.pool.policy();
        if let Some(why) = (p.blocker)() {
            Self::unload(&mut slot).await;
            return Err(APIError::new(503, why).with_code(APIError::MEMORY_LOW).retry(60));
        }
        if slot.as_ref().is_none_or(|l| l.name != m.name) {
            Self::unload(&mut slot).await;
            let need = sched::cost(m.gb) + sched::RESERVE_GB;
            let mut free = (p.available)().unwrap_or(f64::INFINITY);
            if free < need && (p.reclaim)(need - free).await > 0.0 {
                free = (p.available)().unwrap_or(f64::INFINITY);
            }
            if free < need {
                return Err(APIError::new(503, (p.low_memory)(need, free)).with_code(APIError::MEMORY_LOW).retry(60));
            }
            *slot = Some(load(m, p.gpu).await.map_err(|e| APIError::new(500, e))?);
        }
        let _turn = self.pool.gate.enter(priority, owner).await;
        let (began, cancel) = (Instant::now(), Arc::new(AtomicBool::new(false)));
        let _stop = Stop(cancel.clone());
        let (done, got) = oneshot::channel();
        let l = slot.as_mut().unwrap();
        l.used = began;
        let sent = l.tx.send(Job { texts, cancel: cancel.clone(), done });
        let result = if sent.is_ok() { got.await.unwrap_or_else(|_| Err("the embedding model stopped".into())) } else { Err("the embedding model stopped".into()) };
        match result {
            Ok(v) => {
                l.used = Instant::now();
                let work = began.elapsed().as_secs_f64();
                let _ = tokio::task::spawn_blocking(move || pacer.rest(work, &|| cancel.load(Ordering::SeqCst))).await;
                Ok(v)
            }
            Err(e) => {
                Self::unload(&mut slot).await;
                Err(APIError::new(500, e))
            }
        }
    }

    async fn unload(slot: &mut Option<Loaded>) {
        if let Some(Loaded { tx, thread, .. }) = slot.take() {
            drop(tx);
            let _ = tokio::task::spawn_blocking(move || thread.join()).await;
        }
    }

    /// しばらく使っていない・メモリが足りないときに降ろす（1 秒ごとに呼ぶ）。使っている間は何もしない
    pub async fn tidy(&self, idle_seconds: f64) {
        let Ok(mut slot) = self.slot.try_lock() else { return };
        let blocked = (self.pool.policy().blocker)().is_some();
        if slot.as_ref().is_some_and(|l| blocked || l.used.elapsed().as_secs_f64() > idle_seconds) {
            Self::unload(&mut slot).await;
        }
    }

    pub async fn close(&self) {
        Self::unload(&mut *self.slot.lock().await).await;
    }
}

async fn load(m: &ModelInfo, gpu: bool) -> Result<Loaded, String> {
    let (tx, rx) = mpsc::channel::<Job>();
    let (ready, wait) = oneshot::channel();
    let path = m.path.clone();
    let thread = std::thread::Builder::new().name("llama-embed".into()).stack_size(8 * 1024 * 1024).spawn(move || worker(path, gpu, rx, ready)).map_err(|e| e.to_string())?;
    match wait.await.unwrap_or_else(|_| Err("the model thread stopped".into())) {
        Ok(()) => Ok(Loaded { name: m.name.clone(), tx, thread, used: Instant::now() }),
        Err(e) => Err(format!("could not load the model: {e}")),
    }
}

fn worker(path: PathBuf, gpu: bool, rx: mpsc::Receiver<Job>, ready: oneshot::Sender<Result<(), String>>) {
    let b = backend();
    let mut mp = LlamaModelParams::default().with_n_gpu_layers(if gpu { 999 } else { 0 });
    if !gpu {
        mp = mp.with_devices(&[]).unwrap_or_else(|_| LlamaModelParams::default().with_n_gpu_layers(0));
    }
    let model = match LlamaModel::load_from_file(b, &path, &mp) {
        Ok(m) => m,
        Err(e) => return drop(ready.send(Err(e.to_string()))),
    };
    // 前後の両方を見るモデルは、1 つの文を一度に計算する必要があるので、区切りの大きさを文の上限にそろえる
    let n = model.n_ctx_train().clamp(128, MAX_TOKENS);
    let cp = LlamaContextParams::default().with_n_ctx(NonZeroU32::new(n)).with_n_batch(n).with_n_ubatch(n).with_n_threads(threads()).with_n_threads_batch(threads()).with_embeddings(true);
    let mut ctx = match model.new_context(b, cp) {
        Ok(c) => c,
        Err(e) => return drop(ready.send(Err(e.to_string()))),
    };
    if ready.send(Ok(())).is_err() {
        return;
    }
    for job in rx {
        let r = compute(&model, &mut ctx, n as usize, &job);
        let _ = job.done.send(r);
    }
}

fn compute(model: &LlamaModel, ctx: &mut LlamaContext, most: usize, job: &Job) -> Vectors {
    let (mut out, mut used) = (vec![], 0);
    for t in &job.texts {
        if job.cancel.load(Ordering::SeqCst) {
            return Err("cancelled".into());
        }
        let mut ids = model.vocab().tokenize(t.as_bytes(), true, false);
        if ids.is_empty() {
            ids = model.vocab().tokenize(b".", true, false);
        }
        if ids.is_empty() {
            return Err("the text could not be read by the model".into());
        }
        if ids.len() > most {
            // 終わりの印は残す（最後の字句で数を決めるモデルのため）
            let last = ids[ids.len() - 1];
            ids.truncate(most);
            ids[most - 1] = last;
        }
        used += ids.len();
        ctx.clear_kv_cache();
        let mut batch = LlamaBatch::new(ids.len(), 1);
        batch.add_sequence(&ids, 0, true).map_err(|e| e.to_string())?;
        ctx.decode(&mut batch).map_err(|e| e.to_string())?;
        // まとめ方はモデルに書いてあるとおり。書いていなければ、最後の字句の数を使う
        let v = match ctx.embeddings_seq_ith(0) {
            Ok(v) => v.to_vec(),
            Err(_) => ctx.embeddings_ith(ids.len() as i32 - 1).map_err(|e| e.to_string())?.to_vec(),
        };
        out.push(lisorizon_core::openai::unit(v));
    }
    Ok((out, used))
}
