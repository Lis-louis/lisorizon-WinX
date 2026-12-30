//! モデルを 1 つ持つ。llama.cpp は 1 本の専用のスレッドで動かし、生成はすべてのモデルで 1 つずつ（gate）行う

use crate::output::{Format, OutputRouter, Piece};
use crate::template::ChatTemplate;
use llama_cpp_2::context::params::LlamaContextParams;
use llama_cpp_2::context::LlamaContext;
use llama_cpp_2::llama_backend::LlamaBackend;
use llama_cpp_2::llama_batch::LlamaBatch;
use llama_cpp_2::model::params::LlamaModelParams;
use llama_cpp_2::model::LlamaModel;
use llama_cpp_2::mtmd::{MtmdBitmap, MtmdContext, MtmdContextParams, MtmdInputText};
use llama_cpp_2::sampling::LlamaSampler;
use llama_cpp_2::token::LlamaToken;
use lisorizon_core::context::ModelShape;
use lisorizon_core::error::APIError;
use lisorizon_core::governor::Pacer;
use lisorizon_core::openai::{ChatRequest, FunctionCall, Usage};
use lisorizon_core::scheduling::{Priority, PriorityGate};
use parking_lot::Mutex;
use std::collections::HashMap;
use std::num::NonZeroU32;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{mpsc as std_mpsc, Arc, OnceLock};
use std::time::{Duration, Instant};
use tokio::sync::{mpsc, oneshot};

/// 上限を決めていない頼みの、入力の長さの上限（字句数）
pub const MAX_PROMPT: u32 = 16_384;
pub const MAX_OUTPUT: u32 = 8_192;
/// 長い入力を区切る大きさ（区切りごとに休む）
const PREFILL_STEP: usize = 256;

#[derive(Clone, Debug, PartialEq)]
pub enum GenerationEvent {
    Reasoning(String),
    Text(String),
    ToolCalls(Vec<FunctionCall>),
    Finished { reason: String, usage: Usage, tokens_per_second: f64 },
}

pub type GenerationStream = mpsc::Receiver<Result<GenerationEvent, APIError>>;

/// llama.cpp の始まり（1 回だけ）
pub(crate) fn backend() -> &'static LlamaBackend {
    static B: OnceLock<LlamaBackend> = OnceLock::new();
    B.get_or_init(|| {
        llama_cpp_2::send_logs_to_tracing(llama_cpp_2::LogOptions::default().with_logs_enabled(true));
        LlamaBackend::init().expect("llama.cpp backend")
    })
}

/// llama.cpp が使える GPU（名前・内蔵か・使えるメモリ）。メモリの多い順
pub fn gpus() -> Vec<lisorizon_core::recommend::Gpu> {
    use lisorizon_core::recommend::{Gpu, GpuKind};
    use llama_cpp_2::LlamaBackendDeviceType as T;
    let _ = backend();
    let mut v: Vec<Gpu> = llama_cpp_2::list_llama_ggml_backend_devices()
        .into_iter()
        .filter_map(|d| {
            let kind = match d.device_type {
                T::Gpu => GpuKind::Discrete,
                T::IntegratedGpu => GpuKind::Integrated,
                _ => return None,
            };
            let name = if d.description.is_empty() { d.name } else { d.description };
            Some(Gpu { name, kind, memory_gb: d.memory_total as f64 / 1_073_741_824.0 })
        })
        .collect();
    // 専用の GPU を先に
    v.sort_by(|a, b| (a.kind != GpuKind::Discrete).cmp(&(b.kind != GpuKind::Discrete)).then(b.memory_gb.total_cmp(&a.memory_gb)));
    v
}

/// GPU で動かせるか（Vulkan の装置があるか）
pub fn gpu_available() -> bool {
    backend().supports_gpu_offload()
}

/// GPU に、あと `bytes` だけ置けるか。試しに取って、すぐ返す。
/// 画像を読む部品を GPU に置くとき、llama.cpp は足りるかを確かめず、足りないとアプリごと落ちる（clip.cpp）ので、先に調べる
fn gpu_has_room(bytes: u64) -> bool {
    use llama_cpp_sys_2 as sys;
    /// 1 度に取れる大きさには上限があるので、分けて取る
    const PIECE: u64 = 256 * 1024 * 1024;
    unsafe {
        // clip.cpp と同じ選び方：専用の GPU、無ければ内蔵の GPU
        let mut dev = sys::ggml_backend_dev_by_type(sys::GGML_BACKEND_DEVICE_TYPE_GPU);
        if dev.is_null() {
            dev = sys::ggml_backend_dev_by_type(sys::GGML_BACKEND_DEVICE_TYPE_IGPU);
        }
        if dev.is_null() {
            return false;
        }
        let kind = sys::ggml_backend_dev_buffer_type(dev);
        let (mut taken, mut left) = (vec![], bytes);
        while left > 0 {
            let size = left.min(PIECE);
            let b = sys::ggml_backend_buft_alloc_buffer(kind, size as usize);
            if b.is_null() {
                break;
            }
            taken.push(b);
            left -= size;
        }
        for b in taken {
            sys::ggml_backend_buffer_free(b);
        }
        left == 0
    }
}

#[derive(Clone, Debug)]
pub struct LoadOptions {
    pub name: String,
    pub path: PathBuf,
    /// 画像を読む部品（mmproj）。None なら文だけ
    pub mmproj: Option<PathBuf>,
    /// 学習した追加分（LoRA）
    pub adapter: Option<PathBuf>,
    pub gpu: bool,
    /// 会話の記憶の大きさ（字句数）
    pub n_ctx: u32,
}

struct Job {
    request: ChatRequest,
    pacer: Arc<dyn Pacer>,
    cancel: Arc<AtomicBool>,
    events: mpsc::Sender<Result<GenerationEvent, APIError>>,
    done: oneshot::Sender<()>,
}

enum Cmd {
    Run(Box<Job>),
    Stop,
}

#[derive(Default)]
struct Jobs {
    next: AtomicU64,
    running: Mutex<HashMap<u64, Arc<AtomicBool>>>,
    closed: AtomicBool,
}

impl Jobs {
    fn reserve(&self) -> Option<(u64, Arc<AtomicBool>)> {
        if self.closed.load(Ordering::SeqCst) {
            return None;
        }
        let id = self.next.fetch_add(1, Ordering::SeqCst);
        let flag = Arc::new(AtomicBool::new(false));
        self.running.lock().insert(id, flag.clone());
        Some((id, flag))
    }
    fn remove(&self, id: u64) {
        self.running.lock().remove(&id);
    }
    fn count(&self) -> usize {
        self.running.lock().len()
    }
    fn close(&self) {
        self.closed.store(true, Ordering::SeqCst);
        for f in self.running.lock().values() {
            f.store(true, Ordering::SeqCst);
        }
    }
}

pub struct Engine {
    pub name: String,
    /// 画像を読める形で読み込んだか
    pub vision: bool,
    /// 会話の記憶の大きさを決めるモデルの形
    pub shape: Option<ModelShape>,
    /// 会話の記憶の大きさ（字句数）
    pub n_ctx: u32,
    /// GPU に載せたか
    pub gpu: bool,
    tx: Mutex<std_mpsc::Sender<Cmd>>,
    gate: Arc<PriorityGate>,
    jobs: Arc<Jobs>,
    thread: Mutex<Option<std::thread::JoinHandle<()>>>,
}

struct Ready {
    vision: bool,
    n_ctx: u32,
}

impl Engine {
    /// 読み込む。`cancel` が true になったら読み込みをやめる
    pub async fn load(opts: LoadOptions, gate: Arc<PriorityGate>, cancel: Arc<AtomicBool>) -> anyhow::Result<Engine> {
        let shape = lisorizon_core::gguf::GgufInfo::read(&opts.path).ok().and_then(|g| g.shape());
        let (tx, rx) = std_mpsc::channel::<Cmd>();
        let (ready_tx, ready_rx) = oneshot::channel::<anyhow::Result<Ready>>();
        let o = opts.clone();
        let thread = std::thread::Builder::new()
            .name(format!("llama-{}", opts.name))
            .stack_size(8 * 1024 * 1024)
            .spawn(move || worker(o, cancel, rx, ready_tx))?;
        let ready = match ready_rx.await {
            Ok(r) => r,
            Err(_) => Err(anyhow::anyhow!("the model thread stopped")),
        };
        match ready {
            Ok(r) => Ok(Engine {
                name: opts.name,
                vision: r.vision,
                shape,
                n_ctx: r.n_ctx,
                // GPU を使う設定でも、Vulkan が使えなければ CPU で動いている
                gpu: opts.gpu && gpu_available(),
                tx: Mutex::new(tx),
                gate,
                jobs: Arc::new(Jobs::default()),
                thread: Mutex::new(Some(thread)),
            }),
            Err(e) => {
                let _ = tokio::task::spawn_blocking(move || thread.join()).await;
                Err(e)
            }
        }
    }

    /// 使っている頼みがあるか
    pub fn busy(&self) -> bool {
        self.jobs.count() > 0
    }

    /// 実行中と順番待ちの生成をすべて取り消し、モデルを降ろし終えるまで待つ
    pub async fn close(&self) {
        self.jobs.close();
        while self.jobs.count() > 0 {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        let _ = self.tx.lock().send(Cmd::Stop);
        let thread = self.thread.lock().take();
        if let Some(t) = thread {
            let _ = tokio::task::spawn_blocking(move || t.join()).await;
        }
    }

    /// 動いている生成が終わるまで待つ（取り消さない）
    pub async fn drain(&self) {
        while self.jobs.count() > 0 {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    }

    /// - owner：頼んだアプリ。同じ優先度ではアプリごとにかわりばんこにする
    /// 取り消されたときは Finished を送らずに閉じる
    pub fn generate(&self, request: ChatRequest, pacer: Arc<dyn Pacer>, priority: Priority, owner: &str) -> GenerationStream {
        let (tx, rx) = mpsc::channel(256);
        let Some((id, cancel)) = self.jobs.reserve() else { return rx };
        let gate = self.gate.clone();
        let jobs = self.jobs.clone();
        let cmd = self.tx.lock().clone();
        let owner = owner.to_string();
        tokio::spawn(async move {
            let permit = tokio::select! {
                p = gate.enter(priority, &owner) => p,
                _ = tx.closed() => { jobs.remove(id); return; }
            };
            if cancel.load(Ordering::SeqCst) {
                jobs.remove(id);
                return;
            }
            let (done_tx, done_rx) = oneshot::channel();
            let job = Job { request, pacer, cancel: cancel.clone(), events: tx.clone(), done: done_tx };
            if cmd.send(Cmd::Run(Box::new(job))).is_ok() {
                tokio::pin!(done_rx);
                tokio::select! {
                    _ = &mut done_rx => {}
                    _ = tx.closed() => {
                        cancel.store(true, Ordering::SeqCst);
                        let _ = done_rx.await;
                    }
                }
            }
            drop(permit);
            jobs.remove(id);
        });
        rx
    }
}

impl Drop for Engine {
    fn drop(&mut self) {
        self.jobs.close();
        let _ = self.tx.lock().send(Cmd::Stop);
    }
}

pub(crate) fn threads() -> i32 {
    let n = std::thread::available_parallelism().map(|n| n.get()).unwrap_or(4);
    // 半分を使う（画面やほかのアプリのために残す）
    ((n / 2).clamp(1, 8)) as i32
}

/// モデルのスレッド。モデルと記憶はこのスレッドの中だけで持つ
fn worker(opts: LoadOptions, cancel: Arc<AtomicBool>, rx: std_mpsc::Receiver<Cmd>, ready: oneshot::Sender<anyhow::Result<Ready>>) {
    let b = backend();
    let c = cancel.clone();
    let mut mp = LlamaModelParams::default().with_n_gpu_layers(if opts.gpu { 999 } else { 0 });
    if !opts.gpu {
        // GPU を一切使わない（装置の一覧を空にする。GPU の作業用のメモリも取らない）
        mp = mp.with_devices(&[]).unwrap_or_else(|_| LlamaModelParams::default().with_n_gpu_layers(0));
    }
    mp = mp.with_progress_callback(move |_| !c.load(Ordering::SeqCst));
    let mut model = match LlamaModel::load_from_file(b, &opts.path, &mp) {
        Ok(m) => m,
        Err(e) => {
            let msg = if cancel.load(Ordering::SeqCst) { "cancelled".to_string() } else { format!("could not load the model: {e}") };
            let _ = ready.send(Err(anyhow::anyhow!(msg)));
            return;
        }
    };
    // 学習した追加分。中身はモデルが持ち、モデルと一緒に片付く
    let mut adapter = match opts.adapter.as_ref().map(|p| model.lora_adapter_init(p)).transpose() {
        Ok(a) => a,
        Err(e) => {
            let _ = ready.send(Err(anyhow::anyhow!("could not load what this model learned: {e}")));
            return;
        }
    };
    let model = model;
    let wanted = opts.n_ctx.clamp(512, model.n_ctx_train().max(512));
    let vision_wanted = opts.mmproj.is_some();
    let batch = if vision_wanted { 2048 } else { 512 };
    // 記憶と作業用のメモリが取れなければ、小さくしてやり直す（モデルは読み直さない）。
    // 作業用のメモリは、一度に計算する字句の数（batch）×語彙の大きさで決まり、Gemma 4 では 1〜2 GB にもなる
    let mut tries = vec![(wanted, batch), (wanted, 512), (wanted.min(8_192), 512), (wanted.min(4_096), 256)];
    tries.dedup();
    let mut made = None;
    let mut last = String::new();
    for (n_ctx, batch) in tries {
        if cancel.load(Ordering::SeqCst) {
            break;
        }
        let cp = LlamaContextParams::default()
            .with_n_ctx(NonZeroU32::new(n_ctx))
            .with_n_batch(batch)
            .with_n_ubatch(batch)
            .with_n_threads(threads())
            .with_n_threads_batch(threads());
        match model.new_context(b, cp) {
            Ok(c) => {
                made = Some((c, n_ctx));
                break;
            }
            Err(e) => {
                tracing::warn!("could not prepare {n_ctx} tokens with batch {batch}: {e}");
                last = format!("could not prepare the model's memory ({n_ctx} tokens): {e}");
            }
        }
    }
    let Some((mut ctx, n_ctx)) = made else {
        let _ = ready.send(Err(anyhow::anyhow!(if cancel.load(Ordering::SeqCst) { "cancelled".to_string() } else { last })));
        return;
    };
    if let Some(a) = adapter.as_mut() {
        if let Err(e) = ctx.lora_adapter_set(a, 1.0) {
            let _ = ready.send(Err(anyhow::anyhow!("could not use what this model learned: {e}")));
            return;
        }
    }
    let mut mtmd = None;
    if let Some(p) = &opts.mmproj {
        // 部品の大きさと、画像を計算する作業用の分が GPU に入らなければ、この部品だけ CPU で動かす（画像を読むのが遅くなるだけ）
        let need = std::fs::metadata(p).map(|m| m.len()).unwrap_or(0) + 512 * 1024 * 1024;
        let use_gpu = opts.gpu && gpu_available() && gpu_has_room(need);
        if opts.gpu && !use_gpu {
            tracing::warn!("not enough GPU memory for the image part; using the CPU for it");
        }
        let params = MtmdContextParams { use_gpu, print_timings: false, n_threads: threads(), ..Default::default() };
        match MtmdContext::init_from_file(&p.to_string_lossy(), &model, &params) {
            Ok(m) if m.support_vision() => mtmd = Some(m),
            Ok(_) => {}
            Err(e) => tracing::warn!("could not load the image part {}: {e}", p.display()),
        }
    }
    if cancel.load(Ordering::SeqCst) {
        let _ = ready.send(Err(anyhow::anyhow!("cancelled")));
        return;
    }
    let vocab = model.vocab();
    let piece = |t: LlamaToken| String::from_utf8_lossy(&vocab.token_to_piece(t, true, None)).into_owned();
    let bos = piece(vocab.bos());
    let eos = piece(vocab.eos());
    let source = model.meta_val_str("tokenizer.chat_template").ok();
    let template = match ChatTemplate::new(source.as_deref(), &bos, &eos) {
        Ok(t) => t,
        Err(e) => {
            let _ = ready.send(Err(anyhow::anyhow!("the model's chat template could not be read: {e}")));
            return;
        }
    };
    let format = Format::detect(&template.source);
    let _ = ready.send(Ok(Ready { vision: mtmd.is_some(), n_ctx }));

    let mut state = Worker { model: &model, ctx: &mut ctx, mtmd: mtmd.as_mut(), template: &template, format: &format, cached: vec![], n_ctx };
    while let Ok(cmd) = rx.recv() {
        match cmd {
            Cmd::Stop => break,
            Cmd::Run(job) => {
                let Job { request, pacer, cancel, events, done } = *job;
                let r = state.run(&request, pacer.as_ref(), &cancel, &events);
                match r {
                    Ok(()) => {}
                    Err(Stop::Cancelled) => {}
                    Err(Stop::Failed(e)) => {
                        let _ = events.blocking_send(Err(e));
                    }
                }
                let _ = done.send(());
            }
        }
    }
    // 作った順の逆に片付ける（モデルは、関数の終わりで最後に片付く）
    drop(state);
    drop(mtmd);
    drop(ctx);
}

enum Stop {
    Cancelled,
    Failed(APIError),
}

impl From<APIError> for Stop {
    fn from(e: APIError) -> Self {
        Stop::Failed(e)
    }
}

struct Worker<'m, 'c> {
    model: &'m LlamaModel,
    ctx: &'c mut LlamaContext<'m>,
    mtmd: Option<&'c mut MtmdContext>,
    template: &'c ChatTemplate,
    format: &'c Format,
    /// いま記憶にある字句（seq 0）。前の会話と同じ頭は計算し直さない
    cached: Vec<LlamaToken>,
    n_ctx: u32,
}

fn fail(m: impl std::fmt::Display) -> Stop {
    Stop::Failed(APIError::new(500, format!("generation failed: {m}")))
}

/// 少しずつ届く UTF-8 のかけらを、文字の切れ目でつなぐ
#[derive(Default)]
struct Utf8Stream {
    pending: Vec<u8>,
}

impl Utf8Stream {
    fn push(&mut self, bytes: &[u8]) -> String {
        self.pending.extend_from_slice(bytes);
        match std::str::from_utf8(&self.pending) {
            Ok(s) => {
                let s = s.to_string();
                self.pending.clear();
                s
            }
            Err(e) => {
                let valid = e.valid_up_to();
                if e.error_len().is_some() {
                    // 壊れた並び：読める形にして先へ進む
                    let s = String::from_utf8_lossy(&self.pending).into_owned();
                    self.pending.clear();
                    return s;
                }
                let s = String::from_utf8_lossy(&self.pending[..valid]).into_owned();
                self.pending.drain(..valid);
                s
            }
        }
    }
    fn finish(&mut self) -> String {
        let s = String::from_utf8_lossy(&self.pending).into_owned();
        self.pending.clear();
        s
    }
}

impl Worker<'_, '_> {
    fn run(&mut self, request: &ChatRequest, pacer: &dyn Pacer, cancel: &AtomicBool, events: &mpsc::Sender<Result<GenerationEvent, APIError>>) -> Result<(), Stop> {
        let cancelled = || cancel.load(Ordering::SeqCst) || events.is_closed();
        // 止まっている間は始めない
        pacer.rest(0.0, &cancelled);
        if cancelled() {
            return Err(Stop::Cancelled);
        }
        let (prompt, images) = self.template.render(request)?;
        if images > 0 && self.mtmd.is_none() {
            return Err(APIError::new(400, "this model cannot read images").into());
        }
        let limit = request.context_limit.unwrap_or(MAX_PROMPT).min(self.n_ctx.saturating_sub(16));
        let tail: String = {
            let n = prompt.chars().count();
            prompt.chars().skip(n.saturating_sub(64)).collect()
        };

        // 入力を読む
        let prompt_count: usize;
        let mut pos: i32;
        if images > 0 {
            let mtmd = self.mtmd.as_deref_mut().unwrap();
            let mut bitmaps = vec![];
            for t in &request.messages {
                for img in &t.images {
                    bitmaps.push(MtmdBitmap::from_buffer(mtmd, img, false).map_err(|_| APIError::new(400, "an image could not be read"))?);
                }
            }
            let refs: Vec<&MtmdBitmap> = bitmaps.iter().collect();
            let chunks = mtmd
                .tokenize(MtmdInputText { text: prompt.clone(), add_special: false, parse_special: true }, &refs)
                .map_err(|e| APIError::new(400, format!("the images could not be prepared: {e}")))?;
            prompt_count = chunks.total_tokens();
            if prompt_count as u32 > limit {
                return Err(too_long(prompt_count, limit));
            }
            // 画像のある会話は頭から計算し直す
            self.ctx.clear_kv_cache();
            self.cached.clear();
            let n_batch = self.ctx.n_batch() as i32;
            pos = chunks.eval_chunks(mtmd, self.ctx, 0, 0, n_batch, true).map_err(fail)?;
            if cancelled() {
                return Err(Stop::Cancelled);
            }
        } else {
            let tokens = self.model.vocab().tokenize(prompt.as_bytes(), false, true);
            prompt_count = tokens.len();
            if tokens.is_empty() {
                return Err(APIError::new(400, "the conversation is empty").into());
            }
            if prompt_count as u32 > limit {
                return Err(too_long(prompt_count, limit));
            }
            // 前の会話と同じ頭は、計算し直さない
            let mut common = self.cached.iter().zip(&tokens).take_while(|(a, b)| a == b).count();
            if common >= tokens.len() {
                common = tokens.len() - 1;
            }
            if common < self.cached.len() {
                let ok = self.ctx.clear_kv_cache_seq(Some(0), Some(common as u32), None).unwrap_or(false);
                if !ok {
                    self.ctx.clear_kv_cache();
                    common = 0;
                }
            }
            self.cached.truncate(common);
            pos = common as i32;
            let mut batch = LlamaBatch::new(PREFILL_STEP, 1);
            let rest = &tokens[common..];
            let steps = rest.len().div_ceil(PREFILL_STEP);
            for (si, chunk) in rest.chunks(PREFILL_STEP).enumerate() {
                let began = Instant::now();
                batch.clear();
                for (i, t) in chunk.iter().enumerate() {
                    let last = si + 1 == steps && i + 1 == chunk.len();
                    batch.add(*t, pos, &[0], last).map_err(fail)?;
                    pos += 1;
                }
                if let Err(e) = self.ctx.decode(&mut batch) {
                    self.ctx.clear_kv_cache();
                    self.cached.clear();
                    return Err(fail(e));
                }
                self.cached.extend_from_slice(chunk);
                // 区切りごとに GPU を待って休む
                self.ctx.synchronize();
                pacer.rest(began.elapsed().as_secs_f64(), &cancelled);
                if cancelled() {
                    return Err(Stop::Cancelled);
                }
            }
        }

        // 答えを作る
        let room = (self.n_ctx as i64 - pos as i64 - 1).max(0) as u32;
        let max_out = request.max_tokens.unwrap_or(4096).min(MAX_OUTPUT).min(room);
        let mut sampler = sampler(request);
        let mut router = OutputRouter::new(self.format.clone(), &tail, request.stop.clone(), !request.tools.is_empty());
        let mut utf8 = Utf8Stream::default();
        let mut batch = LlamaBatch::new(1, 1);
        let vocab = self.model.vocab();
        let mut generated = 0u32;
        let mut reason = "stop";
        let began = Instant::now();
        let send = |pieces: Vec<Piece>| -> bool {
            for p in pieces {
                let e = match p {
                    Piece::Reasoning(t) => GenerationEvent::Reasoning(t),
                    Piece::Text(t) => GenerationEvent::Text(t),
                };
                if events.blocking_send(Ok(e)).is_err() {
                    return false;
                }
            }
            true
        };
        loop {
            if generated >= max_out {
                reason = "length";
                break;
            }
            let step = Instant::now();
            let token = sampler.sample(self.ctx, -1);
            if vocab.is_eog(token) {
                break;
            }
            generated += 1;
            let text = utf8.push(&vocab.token_to_piece(token, true, None));
            if !send(router.push(&text)) {
                return Err(Stop::Cancelled);
            }
            if router.stopped() {
                break;
            }
            batch.clear();
            batch.add(token, pos, &[0], true).map_err(fail)?;
            if let Err(e) = self.ctx.decode(&mut batch) {
                self.ctx.clear_kv_cache();
                self.cached.clear();
                return Err(fail(e));
            }
            pos += 1;
            if images == 0 {
                self.cached.push(token);
            }
            // 次の字句の計算を GPU が終えるまで待ってから休む（休んでいる間に GPU が働かないように）
            if pacer.slowing() {
                self.ctx.synchronize();
            }
            pacer.rest(step.elapsed().as_secs_f64(), &cancelled);
            if cancelled() {
                return Err(Stop::Cancelled);
            }
        }
        let rest = utf8.finish();
        let mut out = router.push(&rest);
        out.extend(router.finish());
        if !send(out) {
            return Err(Stop::Cancelled);
        }
        let calls = router.calls().to_vec();
        if !calls.is_empty() {
            reason = "tool_calls";
            if events.blocking_send(Ok(GenerationEvent::ToolCalls(calls))).is_err() {
                return Err(Stop::Cancelled);
            }
        }
        let seconds = began.elapsed().as_secs_f64();
        let speed = if seconds > 0.0 { generated as f64 / seconds } else { 0.0 };
        let usage = Usage { prompt: prompt_count as u32, completion: generated };
        let _ = events.blocking_send(Ok(GenerationEvent::Finished { reason: reason.into(), usage, tokens_per_second: speed }));
        Ok(())
    }
}

fn too_long(count: usize, limit: u32) -> Stop {
    Stop::Failed(APIError::new(400, format!("the conversation is too long ({count} tokens; limit {limit})")).with_code(APIError::CONTEXT_LENGTH_EXCEEDED))
}

fn sampler(r: &ChatRequest) -> LlamaSampler {
    if r.temperature <= 0.0 {
        return LlamaSampler::greedy();
    }
    let seed = rand_seed();
    let top_p = if r.top_p > 0.0 && r.top_p < 1.0 { r.top_p } else { 0.95 };
    LlamaSampler::chain_simple([
        LlamaSampler::top_k(64),
        LlamaSampler::top_p(top_p, 1),
        LlamaSampler::min_p(0.05, 1),
        LlamaSampler::temp(r.temperature),
        LlamaSampler::dist(seed),
    ])
}

fn rand_seed() -> u32 {
    let n = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.subsec_nanos()).unwrap_or(1);
    n ^ (std::process::id() << 16)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn utf8_pieces_join() {
        let mut u = Utf8Stream::default();
        let bytes = "こんにちは".as_bytes();
        let mut out = String::new();
        for b in bytes.chunks(2) {
            out += &u.push(b);
        }
        out += &u.finish();
        assert_eq!(out, "こんにちは");
    }
}
