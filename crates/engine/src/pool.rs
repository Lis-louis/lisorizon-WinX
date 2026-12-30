//! 複数のモデルを持ち、名前で選んで読み込む・入れ替える。生成はすべてのモデルで 1 つずつ（gate）

use crate::engine::{Engine, LoadOptions, MAX_OUTPUT, MAX_PROMPT};
use crate::models::ModelInfo;
use lisorizon_core::context::{self, ContextMode, ModelShape, TaskKind};
use lisorizon_core::error::APIError;
use lisorizon_core::governor::uptime;
use lisorizon_core::load_queue::{self as queue, PressureMargin, Reason, Step};
use lisorizon_core::model_log::{self, LastUnload, UnloadReason};
use lisorizon_core::scheduling::{self as sched, GatePermit, PoolEntry, Priority, PriorityGate};
use parking_lot::Mutex;
use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;

/// 読み込んでいるモデルの様子（画面と API に見せる）
#[derive(Clone, Debug, PartialEq, serde::Serialize)]
pub struct LoadedModel {
    pub name: String,
    pub gb: f64,
    pub vision: bool,
    pub busy: bool,
    pub loading: bool,
    /// 最後に使ってからの秒数
    pub idle_seconds: f64,
    pub gpu: bool,
}

#[derive(Clone)]
pub struct Policy {
    /// モデルに使ってよいメモリの合計（GB）
    pub budget_gb: f64,
    /// 画像を読める形で読み込むか（None ならモデルから決める）
    pub vision: Arc<dyn Fn(&str) -> Option<bool> + Send + Sync>,
    /// いま読み込んではいけない理由（PC の保護）
    pub blocker: Arc<dyn Fn() -> Option<String> + Send + Sync>,
    /// いま空いているメモリ（GB）
    pub available: Arc<dyn Fn() -> Option<f64> + Send + Sync>,
    /// 空きが足りないときの知らせ（要る GB・空いている GB）
    pub low_memory: Arc<dyn Fn(f64, f64) -> String + Send + Sync>,
    /// 空きが足りないとき、使っていないプログラムを閉じて空ける（足りない GB → 空いた GB。何もしなければ 0）
    pub reclaim: Arc<dyn Fn(f64) -> futures::future::BoxFuture<'static, f64> + Send + Sync>,
    /// これ以上（GB）を使う大きいモデルは、ほかのモデルと並べない
    pub large_gb: f64,
    pub context_mode: ContextMode,
    pub context_tokens: u32,
    pub grow_for_work: bool,
    pub gpu: bool,
    /// GPU が使えるメモリ（GB。内蔵の GPU なら分けて使える分）。分からなければ None
    pub gpu_gb: Option<f64>,
    /// ほかのアプリの頼みでは、これより最近使ったモデルを降ろさない（秒）。「使っていないモデルを降ろす」時間にそろえる
    pub app_keep_seconds: f64,
}

impl Default for Policy {
    fn default() -> Self {
        Policy {
            budget_gb: 8.0,
            vision: Arc::new(|_| None),
            blocker: Arc::new(|| None),
            available: Arc::new(|| None),
            low_memory: Arc::new(|need, free| format!("not enough free memory: the model needs about {need:.0} GB, but {free:.0} GB is free")),
            reclaim: Arc::new(|_| Box::pin(async { 0.0 })),
            large_gb: f64::INFINITY,
            context_mode: ContextMode::Auto,
            context_tokens: 16_384,
            grow_for_work: true,
            gpu: true,
            gpu_gb: None,
            app_keep_seconds: KEEP_RECENT_SECONDS,
        }
    }
}

struct Slot {
    info: ModelInfo,
    engine: Option<Arc<Engine>>,
    leases: std::collections::HashSet<u64>,
    last_used: f64,
    used_at: f64,
    /// 最後に使ったアプリ（API の頼みの owner。アプリの画面なら None）
    owner: Option<String>,
    /// 読み込みをやめさせる印
    cancel: Arc<AtomicBool>,
}

impl Slot {
    fn busy(&self) -> bool {
        !self.leases.is_empty() || self.engine.as_ref().map(|e| e.busy()).unwrap_or(true)
    }
}

#[derive(Default)]
struct State {
    slots: HashMap<String, Slot>,
    catalog: Vec<ModelInfo>,
    clock: f64,
    next_ticket: u64,
    cooldown_until: f64,
    /// メモリのために降ろした直後の、空きの上乗せ
    margin: PressureMargin,
    /// 読み込みの順番を待っている頼み（先に来た順）
    queue: Vec<QueuedLoad>,
    last_unload: Option<LastUnload>,
}

/// 読み込みの順番を待っている頼み（status で見せる）
#[derive(Clone, Debug)]
pub struct QueuedLoad {
    id: u64,
    pub model: String,
    pub reason: Reason,
    /// 待ち始めた時刻（起動してからの秒）
    pub since: f64,
    /// 空きメモリを待っているときの、要る量と空いている量（GB）
    pub need_gb: Option<f64>,
    pub free_gb: Option<f64>,
}

/// 列に並んでいる間持つ。落とすと列から外れる（相手が接続を切ったときも）
struct QueueTicket {
    pool: Arc<ModelPool>,
    id: u64,
    model: String,
    started: f64,
    noted: Option<Reason>,
    /// 結果が出た（出ないまま落とされたら、取り消されたと記録する）
    finished: bool,
}

impl QueueTicket {
    fn waited(&self) -> f64 {
        uptime() - self.started
    }
    /// 待つ理由を status に出し、変わったときだけ記録する
    fn note(&mut self, reason: Reason, need_gb: Option<f64>, free_gb: Option<f64>) {
        if let Some(q) = self.pool.state.lock().queue.iter_mut().find(|q| q.id == self.id) {
            q.reason = reason;
            q.need_gb = need_gb;
            q.free_gb = free_gb;
        }
        if reason != Reason::Queued && self.noted != Some(reason) {
            self.pool.log(&model_log::waiting(&self.model, reason, need_gb, free_gb));
        }
        self.noted = Some(reason);
    }
}

impl Drop for QueueTicket {
    fn drop(&mut self) {
        self.pool.state.lock().queue.retain(|q| q.id != self.id);
        if !self.finished {
            self.pool.log(&model_log::failed(&self.model, self.waited(), "cancelled"));
        }
    }
}

/// 使っている間は降ろされない、モデルの借り物。落とすと返す
pub struct Lease {
    pub engine: Arc<Engine>,
    ticket: u64,
    pool: Arc<ModelPool>,
}

impl Drop for Lease {
    fn drop(&mut self) {
        self.pool.release(self.ticket);
    }
}

/// 画像・動画を作っている間持つ。落とすと、待っていた読み込みと生成が進む
pub struct MediaLease {
    _turn: sched::GatePermit,
    _gate: sched::GatePermit,
}

pub struct ModelPool {
    pub gate: Arc<PriorityGate>,
    state: Mutex<State>,
    policy: Mutex<Policy>,
    loads: Arc<PriorityGate>,
    /// 読み込み・待ち・降ろしの記録（あとで理由をたどれるように）
    log: Box<dyn Fn(&str) + Send + Sync>,
}

/// 読み込んだモデルの会話の記憶の大きさ（GB）
fn kv_gb(sl: &Slot) -> f64 {
    sl.engine.as_ref().and_then(|e| e.shape.as_ref().map(|s| s.bytes_per_token() as f64 * e.n_ctx as f64 / 1_073_741_824.0)).unwrap_or(0.0)
}

/// ほかのアプリの頼みでは、これより最近使ったモデルを降ろして入れ替えない（秒。設定が渡されるまでの値）
pub const KEEP_RECENT_SECONDS: f64 = 120.0;
/// 保護のために降ろしたあと、ほかのアプリの頼みで読み込み直さない秒数
pub const COOLDOWN_SECONDS: f64 = 300.0;

impl ModelPool {
    pub fn new(policy: Policy, log: impl Fn(&str) + Send + Sync + 'static) -> Arc<Self> {
        Arc::new(ModelPool { gate: PriorityGate::new(), state: Mutex::new(State::default()), policy: Mutex::new(policy), loads: PriorityGate::new(), log: Box::new(log) })
    }

    pub fn log(&self, line: &str) {
        (self.log)(line);
    }
    /// 読み込みの順番を待っている頼み。先に来た順
    pub fn queued(&self) -> Vec<QueuedLoad> {
        self.state.lock().queue.clone()
    }
    /// このモデルを待っている頼みの、列の中の位置（1 から）と理由。並んでいなければ None
    pub fn queue_position(&self, model: Option<&str>) -> Option<(usize, Reason)> {
        let s = self.state.lock();
        let i = s.queue.iter().position(|q| model.is_none_or(|m| q.model == m))?;
        Some((i + 1, s.queue[i].reason))
    }
    /// 最後に降ろしたときのこと
    pub fn last_unload(&self) -> Option<LastUnload> {
        self.state.lock().last_unload.clone()
    }
    /// PC を守るために降ろしたあと、ほかのアプリの頼みで読み込めるようになるまでの秒数（過ぎていれば 0）
    pub fn cooldown_left(&self) -> f64 {
        (self.state.lock().cooldown_until - uptime()).max(0.0)
    }

    pub fn set_catalog(&self, models: Vec<ModelInfo>) {
        self.state.lock().catalog = models;
    }
    pub fn set_policy(&self, p: Policy) {
        *self.policy.lock() = p;
    }
    pub fn policy(&self) -> Policy {
        self.policy.lock().clone()
    }
    pub fn models(&self) -> Vec<ModelInfo> {
        self.state.lock().catalog.clone()
    }

    pub fn loaded(&self) -> Vec<LoadedModel> {
        let s = self.state.lock();
        let now = uptime();
        let mut v: Vec<LoadedModel> = s
            .slots
            .values()
            .map(|sl| LoadedModel {
                name: sl.info.name.clone(),
                gb: sl.info.gb,
                vision: sl.engine.as_ref().map(|e| e.vision).unwrap_or(false),
                busy: !sl.leases.is_empty() || sl.engine.as_ref().map(|e| e.busy()).unwrap_or(false),
                loading: sl.engine.is_none(),
                idle_seconds: now - sl.used_at,
                gpu: sl.engine.as_ref().map(|e| e.gpu).unwrap_or(false),
            })
            .collect();
        v.sort_by(|a, b| a.name.cmp(&b.name));
        v
    }

    pub fn fits(&self, m: &ModelInfo) -> bool {
        sched::cost(m.gb) <= self.policy.lock().budget_gb
    }

    /// このモデルの会話の長さの上限。読み込んでいるモデル（まだならこのモデルも足して）の残りのメモリから決める
    pub fn context_limit(&self, name: &str, task: TaskKind) -> u32 {
        let p = self.policy();
        let s = self.state.lock();
        let Some(info) = s.catalog.iter().find(|m| m.name == name).or_else(|| s.slots.get(name).map(|sl| &sl.info)).cloned() else { return MAX_PROMPT };
        // ほかのモデルは、会話の記憶の分も入れて数える
        let mut used: f64 = s.slots.iter().map(|(n, sl)| sched::cost(sl.info.gb) + if n == name { 0.0 } else { kv_gb(sl) }).sum();
        if !s.slots.contains_key(name) {
            used += sched::cost(info.gb);
        }
        let engine = s.slots.get(name).and_then(|sl| sl.engine.clone());
        drop(s);
        let shape: Option<ModelShape> = engine.as_ref().and_then(|e| e.shape.clone()).or_else(|| lisorizon_core::gguf::GgufInfo::read(&info.path).ok().and_then(|g| g.shape()));
        let mut budget = p.budget_gb;
        // GPU で動かすときは、GPU のメモリに収める（内蔵の GPU は、PC のメモリの半分ほどしか使えないことが多い）
        if let Some(g) = p.gpu_gb.filter(|_| p.gpu) {
            budget = budget.min(g);
        }
        if let Some(free) = (p.available)() {
            budget = budget.min(match &engine {
                // 読み込んだモデルの会話の記憶は、もう取ってある（空きから減っている）。自分の分は空きに戻して数える
                Some(e) => {
                    let own = shape.as_ref().map(|s| s.bytes_per_token() as f64 * e.n_ctx as f64 / 1_073_741_824.0).unwrap_or(0.0);
                    used + (free + own - sched::RESERVE_GB).max(0.0)
                }
                // これから読み込むモデルは、まだ空きから減っていない。モデルの分を引いた残りに会話の記憶を収める
                None => used + (free - sched::cost(info.gb) - sched::RESERVE_GB).max(0.0),
            });
        }
        let memory = context::memory_limit(shape.as_ref(), used, budget);
        let mut limit = context::limit(p.context_mode, p.context_tokens, p.grow_for_work, memory, task);
        // 読み込んだモデルは、記憶の大きさを超えられない
        if let Some(e) = engine {
            limit = limit.min(e.n_ctx.saturating_sub(1024).max(context::FLOOR));
        }
        limit
    }

    /// 最後に使った、読み込み済みのモデル
    pub fn recent(&self) -> Option<String> {
        let s = self.state.lock();
        s.slots.values().filter(|sl| sl.engine.is_some()).max_by(|a, b| a.last_used.total_cmp(&b.last_used)).map(|sl| sl.info.name.clone())
    }

    /// 生成に使うモデルを借りる。
    /// - name が None なら、最後に使った読み込み済みのモデル
    /// - auto_load なら、読み込まれていないモデルを読み込む（要れば使っていないモデルを降ろす）
    /// - from_app（ほかのアプリの頼み）なら、読み込みはキューに並んで順番を待つ（load）
    /// - owner：頼んだアプリ。同じアプリが最後に使ったモデルは、待たずに入れ替えてよい
    pub async fn lease(self: &Arc<Self>, name: Option<&str>, auto_load: bool, from_app: bool, owner: Option<&str>) -> Result<Lease, APIError> {
        let started = uptime();
        loop {
            let want = match name {
                Some(n) => n.to_string(),
                None => self.recent().ok_or_else(|| APIError::new(503, "no model is loaded"))?,
            };
            let state = {
                let mut s = self.state.lock();
                s.clock += 1.0;
                let clock = s.clock;
                s.next_ticket += 1;
                let ticket = s.next_ticket;
                match s.slots.get_mut(&want) {
                    Some(sl) => match &sl.engine {
                        Some(e) => {
                            let e = e.clone();
                            sl.leases.insert(ticket);
                            sl.last_used = clock;
                            sl.used_at = uptime();
                            sl.owner = owner.map(String::from);
                            Ok(Some((e, ticket)))
                        }
                        None => Ok(None), // ほかの頼みが読み込んでいる
                    },
                    None => Err(()),
                }
            };
            match state {
                Ok(Some((engine, ticket))) => return Ok(Lease { engine, ticket, pool: self.clone() }),
                Ok(None) => tokio::time::sleep(Duration::from_millis(200)).await,
                Err(()) => {
                    if !auto_load {
                        return Err(APIError::new(404, format!("model '{want}' is not loaded")));
                    }
                    self.load(&want, from_app, owner).await?;
                }
            }
            if uptime() - started > if from_app { queue::MAX_WAIT } else { queue::IN_APP_MAX_WAIT } {
                return Err(APIError::new(503, "timed out waiting for the model").with_code(APIError::QUEUE_TIMEOUT).retry(60));
            }
        }
    }

    fn release(&self, ticket: u64) {
        let mut s = self.state.lock();
        s.clock += 1.0;
        let clock = s.clock;
        for sl in s.slots.values_mut() {
            if sl.leases.remove(&ticket) {
                sl.last_used = clock;
                sl.used_at = uptime();
            }
        }
    }

    fn enqueue(self: &Arc<Self>, model: &str) -> QueueTicket {
        let started = uptime();
        let id = {
            let mut s = self.state.lock();
            s.next_ticket += 1;
            let id = s.next_ticket;
            s.queue.push(QueuedLoad { id, model: model.into(), reason: Reason::Queued, since: started, need_gb: None, free_gb: None });
            id
        };
        QueueTicket { pool: self.clone(), id, model: model.into(), started, noted: None, finished: false }
    }

    fn has(&self, name: &str) -> bool {
        self.state.lock().slots.contains_key(name)
    }

    /// 読み込む（もう読み込んであれば何もしない）。メモリが足りなければ、使っていないモデルを降ろし、使い中なら空くのを待つ。
    /// ほかのアプリの頼み（from_app）はキューに並び、断らずに順番が来るまで待つ：ほかのアプリが読み込んだモデルは、
    /// 使われずに「使っていないモデルを降ろす」時間（policy.app_keep_seconds）がたつまで降ろさない。保護・空きメモリで止まっているときも待つ
    pub async fn load(self: &Arc<Self>, name: &str, from_app: bool, owner: Option<&str>) -> Result<(), APIError> {
        let mut ticket = self.enqueue(name);
        let r = self.load_in_turn(name, from_app, owner, &mut ticket).await;
        ticket.finished = true;
        if let Err(e) = &r {
            self.log(&model_log::failed(name, ticket.waited(), &format!("{} {}", e.status, e.message)));
        }
        r
    }

    async fn load_in_turn(self: &Arc<Self>, name: &str, from_app: bool, owner: Option<&str>, ticket: &mut QueueTicket) -> Result<(), APIError> {
        let info = self.state.lock().catalog.iter().find(|m| m.name == name).cloned().ok_or_else(|| APIError::new(404, format!("model '{name}' was not found")))?;
        // 読み込みは 1 つずつ（同時に読むとメモリが一度に増える）。待つ間は順番を手放し、アプリの画面からの読み込みを止めない
        let mut turn: Option<GatePermit> = None;
        let mut reclaimed = false;
        'turns: loop {
            if self.has(name) {
                return Ok(());
            }
            let (step, need, free) = 'look: {
                // 保護のために降ろした直後は、ほかのアプリの頼みで読み込み直さない（待つ）
                if from_app && self.cooldown_left() > 0.0 {
                    let e = APIError::new(503, "models were just unloaded to protect this PC");
                    break 'look (queue::blocked(Reason::Protection, e, true, ticket.waited()), None, None);
                }
                if turn.is_none() {
                    turn = Some(self.loads.enter(if from_app { Priority::Normal } else { Priority::High }, owner.unwrap_or("")).await);
                    continue 'turns; // 並んでいる間に変わったことを見直す
                }
                let p = self.policy();
                let entries: Vec<PoolEntry> = {
                    let s = self.state.lock();
                    let now = uptime();
                    s.slots
                        .values()
                        .map(|sl| PoolEntry {
                            name: sl.info.name.clone(),
                            // 読み込んだモデルは、会話の記憶の分も入れて数える
                            gb: sl.info.gb + kv_gb(sl) / sched::OVERHEAD,
                            busy: sl.busy(),
                            last_used: sl.last_used,
                            // 同じアプリが最後に使ったモデルは、待たずに入れ替えてよい（自分のモデルを替えるだけなので）
                            idle_seconds: if owner.is_some() && sl.owner.as_deref() == owner { f64::INFINITY } else { now - sl.used_at },
                        })
                        .collect()
                };
                // GPU で動かすときは、GPU のメモリにも収める（おかしな小さい数が返ったときは使わない）
                let budget = match p.gpu_gb.filter(|g| p.gpu && *g >= 3.0) {
                    Some(g) => p.budget_gb.min(g),
                    None => p.budget_gb,
                };
                let plan = sched::plan(name, info.gb, &entries, budget, p.large_gb, if from_app { p.app_keep_seconds } else { 0.0 });
                let evict = match queue::step(plan, from_app, ticket.waited()) {
                    Step::Load(evict) => evict,
                    other => break 'look (other, None, None),
                };
                // 降ろした分は、すぐには空きの数に出ないことがあるので足しておく
                let freed: f64 = {
                    let s = self.state.lock();
                    evict.iter().filter_map(|e| s.slots.get(e)).map(|sl| sched::cost(sl.info.gb)).sum()
                };
                for e in &evict {
                    self.unload(e, UnloadReason::Replaced, &format!("for={name}")).await;
                }
                if let Some(why) = (p.blocker)() {
                    let e = APIError::new(503, why).with_code(APIError::MEMORY_LOW).retry(60);
                    break 'look (queue::blocked(Reason::Protection, e, from_app, ticket.waited()), None, None);
                }
                // ほかのアプリの頼みでは、メモリのために降ろした直後は、いつもより広い空きを待つ（載せてはすぐ降ろすのをくり返さない）
                let extra = if from_app { self.state.lock().margin.extra_gb(info.gb, uptime()) } else { 0.0 };
                let need = sched::cost(info.gb) + sched::RESERVE_GB + extra;
                if let Some(mut free) = (p.available)() {
                    if need > free + freed && !reclaimed {
                        // 使っていないプログラムを閉じて空けられれば、空いた分で読み込む（1 つの頼みにつき 1 回だけ）
                        reclaimed = true;
                        if (p.reclaim)(need - free - freed).await > 0.0 {
                            free = (p.available)().unwrap_or(free);
                        }
                    }
                    let free = free + freed;
                    if need > free {
                        let e = APIError::new(503, (p.low_memory)(need, free)).with_code(APIError::MEMORY_LOW).retry(60);
                        break 'look (queue::blocked(Reason::Memory, e, from_app, ticket.waited()), Some(need), Some(free));
                    }
                }
                ticket.note(Reason::Queued, None, None);
                let cancel = Arc::new(AtomicBool::new(false));
                {
                    let mut s = self.state.lock();
                    s.clock += 1.0;
                    let clock = s.clock;
                    s.slots.insert(
                        name.to_string(),
                        Slot { info: info.clone(), engine: None, leases: Default::default(), last_used: clock, used_at: uptime(), owner: owner.map(String::from), cancel: cancel.clone() },
                    );
                }
                // 頼んだ相手が途中で切っても、読み込みは最後までする（「読み込み中」のまま残さない）
                let job = tokio::spawn(self.clone().load_now(info.clone(), p, cancel, ticket.waited(), turn.take()));
                match job.await.unwrap_or_else(|_| {
                    self.state.lock().slots.remove(name);
                    Err(APIError::new(500, "the model could not be loaded"))
                }) {
                    // 読み込んでいる間にメモリが危なくなった：降ろした直後と同じに扱い、落ち着くまで待つ
                    Err(e) if from_app && e.code.as_deref() == Some(APIError::MEMORY_LOW) => {
                        let now = uptime();
                        let mut s = self.state.lock();
                        s.cooldown_until = now + COOLDOWN_SECONDS;
                        s.margin.unloaded(&[info.gb], now);
                        continue 'turns;
                    }
                    r => return r,
                }
            };
            match step {
                Step::Wait(reason, seconds) => {
                    ticket.note(reason, need, free);
                    turn = None;
                    tokio::time::sleep(Duration::from_secs_f64(seconds)).await;
                }
                Step::Fail(e) if e.status == 400 => return Err(APIError::new(400, format!("the model '{name}' is too large for the memory limit"))),
                Step::Fail(e) => return Err(e),
                Step::Ready | Step::Load(_) => return Ok(()),
            }
        }
    }

    /// 場所を取ったモデルを読み込む。失敗したら場所を空ける。`_turn` は終わるまで持つ（読み込みは 1 つずつ）
    async fn load_now(self: Arc<Self>, info: ModelInfo, p: Policy, cancel: Arc<AtomicBool>, waited: f64, _turn: Option<GatePermit>) -> Result<(), APIError> {
        let name = info.name.as_str();
        let began = uptime();
        // 記憶の大きさ：作業のときの上限と、出力の分
        let n_ctx = self.context_limit(name, TaskKind::Work) + MAX_OUTPUT / 2;
        let want_vision = (p.vision)(name).unwrap_or(true);
        let opts = LoadOptions { name: name.to_string(), path: info.path.clone(), mmproj: if want_vision { info.mmproj.clone() } else { None }, adapter: info.adapter.clone(), gpu: p.gpu, n_ctx };
        let mut result = Engine::load(opts.clone(), self.gate.clone(), cancel.clone()).await;
        let alive = || !cancel.load(Ordering::SeqCst) && self.has(name);
        // 読み込めなかったら（メモリの少ない PC・GPU のメモリが足りないとき）：
        // 1. 使っていないほかのモデルを降ろして、もう一度
        if result.is_err() && alive() {
            let idle: Vec<String> = self.state.lock().slots.iter().filter(|(n, sl)| n.as_str() != name && sl.engine.is_some() && !sl.busy()).map(|(n, _)| n.clone()).collect();
            if !idle.is_empty() {
                for o in &idle {
                    self.unload(o, UnloadReason::Replaced, &format!("for={name}")).await;
                }
                tokio::time::sleep(Duration::from_millis(500)).await;
                let n_ctx = self.context_limit(name, TaskKind::Work) + MAX_OUTPUT / 2;
                self.log(&format!("retry model={name} n_ctx={n_ctx}"));
                result = Engine::load(LoadOptions { n_ctx, ..opts.clone() }, self.gate.clone(), cancel.clone()).await;
            }
        }
        // （短い会話の長さ・小さい作業用のメモリでのやり直しは、Engine::load の中でする）
        // 2. GPU のメモリが足りないときは、CPU で動かす（遅いが、PC のメモリで動く）
        if result.is_err() && opts.gpu && alive() {
            self.log(&format!("retry model={name} on=cpu"));
            result = Engine::load(LoadOptions { gpu: false, ..opts }, self.gate.clone(), cancel.clone()).await;
        }
        let engine = match result {
            Ok(e) => Arc::new(e),
            Err(e) => {
                self.state.lock().slots.remove(name);
                return Err(APIError::new(500, e.to_string()));
            }
        };
        // 読み込んでいる間に危なくなった・降ろされたら使わない
        if !alive() {
            engine.close().await;
            return Err(APIError::new(503, "the model was unloaded while loading"));
        }
        if let Some(why) = (p.blocker)() {
            engine.close().await;
            self.state.lock().slots.remove(name);
            return Err(APIError::new(503, why).with_code(APIError::MEMORY_LOW).retry(60));
        }
        if let Some(sl) = self.state.lock().slots.get_mut(name) {
            sl.engine = Some(engine);
        }
        self.log(&model_log::loaded(name, waited, uptime() - began, (p.available)()));
        Ok(())
    }

    /// 画像・動画を作る場所を取る。need_gb は、作っている間に使う最大のメモリの見込み。
    /// 要るだけ会話のモデルを降ろし、作り終わる（返す）まで、ほかの読み込みと生成は待たせる
    pub async fn lease_media(self: &Arc<Self>, need_gb: f64, from_app: bool, priority: Priority, owner: &str) -> Result<MediaLease, APIError> {
        let started = uptime();
        let gb = need_gb / sched::OVERHEAD; // 見込みには計算の作業の分も入っている
        let mut reclaimed = false;
        loop {
            let turn = self.loads.enter(if from_app { Priority::Normal } else { Priority::High }, "").await;
            let p = self.policy();
            let entries: Vec<PoolEntry> = {
                let s = self.state.lock();
                let now = uptime();
                s.slots
                    .values()
                    .map(|sl| PoolEntry { name: sl.info.name.clone(), gb: sl.info.gb + kv_gb(sl) / sched::OVERHEAD, busy: sl.busy(), last_used: sl.last_used, idle_seconds: now - sl.used_at })
                    .collect()
            };
            let budget = match p.gpu_gb.filter(|g| p.gpu && *g >= 3.0) {
                Some(g) => p.budget_gb.min(g),
                None => p.budget_gb,
            };
            // 名前は、会話のモデルと重ならないものにする
            let plan = sched::plan("\u{0}media", gb, &entries, budget, p.large_gb, if from_app { p.app_keep_seconds } else { 0.0 });
            let wait = match queue::step(plan, from_app, uptime() - started) {
                Step::Fail(e) if e.status == 400 => return Err(APIError::new(400, "this PC does not have enough memory for this model")),
                Step::Fail(e) => return Err(e),
                Step::Wait(_, secs) => secs,
                Step::Ready | Step::Load(_) if (p.blocker)().is_some() => {
                    let why = (p.blocker)().unwrap_or_default();
                    match queue::blocked(Reason::Protection, APIError::new(503, why).with_code(APIError::MEMORY_LOW).retry(60), from_app, uptime() - started) {
                        Step::Wait(_, secs) => secs,
                        Step::Fail(e) => return Err(e),
                        _ => 2.0,
                    }
                }
                Step::Ready => return Ok(MediaLease { _turn: turn, _gate: self.gate.enter(priority, owner).await }),
                Step::Load(evict) => {
                    for e in &evict {
                        self.unload(e, UnloadReason::Replaced, "for=media").await;
                    }
                    if !evict.is_empty() {
                        // 降ろした分が、空きの数に出るのを待つ
                        tokio::time::sleep(Duration::from_millis(500)).await;
                    }
                    let need = need_gb + sched::RESERVE_GB;
                    let mut free = (p.available)().unwrap_or(f64::INFINITY);
                    if free < need && !reclaimed {
                        reclaimed = true;
                        if (p.reclaim)(need - free).await > 0.0 {
                            free = (p.available)().unwrap_or(f64::INFINITY);
                        }
                    }
                    if free >= need {
                        self.log(&format!("media start need={need_gb:.1} free={free:.1}"));
                        return Ok(MediaLease { _turn: turn, _gate: self.gate.enter(priority, owner).await });
                    }
                    let low = APIError::new(503, (p.low_memory)(need, free)).with_code(APIError::MEMORY_LOW).retry(60);
                    match queue::blocked(Reason::Memory, low, from_app, uptime() - started) {
                        Step::Wait(_, secs) => secs,
                        Step::Fail(e) => return Err(e),
                        _ => 2.0,
                    }
                }
            };
            drop(turn);
            tokio::time::sleep(Duration::from_secs_f64(wait)).await;
        }
    }

    /// 降ろす。生成中なら取り消して、終わるのを待つ。読み込み中ならやめさせる
    pub async fn unload(&self, name: &str, reason: UnloadReason, detail: &str) {
        self.unload_list(vec![name.to_string()], reason, detail).await;
    }

    pub async fn unload_all(&self) {
        self.unload_list(self.names(), UnloadReason::Requested, "").await;
    }

    /// PC を守るために降ろす（None ならすべて）。しばらくは、ほかのアプリの頼みで読み込み直さない
    pub async fn unload_for_protection(&self, names: Option<Vec<String>>, reason: UnloadReason, detail: &str) {
        let names = names.unwrap_or_else(|| self.names());
        {
            let mut s = self.state.lock();
            let now = uptime();
            let sizes: Vec<f64> = names.iter().filter_map(|n| s.slots.get(n)).map(|sl| sl.info.gb).collect();
            s.cooldown_until = now + COOLDOWN_SECONDS;
            s.margin.unloaded(&sizes, now);
        }
        self.unload_list(names, reason, detail).await;
    }

    fn names(&self) -> Vec<String> {
        let mut v: Vec<String> = self.state.lock().slots.keys().cloned().collect();
        v.sort();
        v
    }

    async fn unload_list(&self, names: Vec<String>, reason: UnloadReason, detail: &str) {
        let mut done = vec![];
        for name in names {
            let Some(sl) = self.state.lock().slots.remove(&name) else { continue };
            sl.cancel.store(true, Ordering::SeqCst);
            if let Some(e) = sl.engine {
                e.close().await;
            }
            done.push(name);
        }
        if !done.is_empty() {
            let u = LastUnload { models: done, reason, detail: detail.into(), at: uptime() };
            self.log(&model_log::unloaded(&u));
            self.state.lock().last_unload = Some(u);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 読めないファイルのモデル。読み込みまで進めば 500 で失敗するので、「待つのをやめて読み込みに進んだ」ことが分かる
    fn pool(free: Arc<Mutex<f64>>) -> (Arc<ModelPool>, Arc<Mutex<Vec<String>>>) {
        crate::engine::backend(); // 初回の準備の長さで、待つ順番の試験が揺れないように先に済ませる
        let lines = Arc::new(Mutex::new(vec![]));
        let l = lines.clone();
        let policy = Policy { budget_gb: 16.0, gpu: false, available: Arc::new(move || Some(*free.lock())), ..Default::default() };
        let pool = ModelPool::new(policy, move |s| l.lock().push(s.to_string()));
        pool.set_catalog(vec![ModelInfo { name: "m".into(), gb: 4.0, path: "C:\\no\\such.gguf".into(), mmproj: None, adapter: None }]);
        (pool, lines)
    }
    async fn pause() {
        tokio::time::sleep(Duration::from_millis(200)).await;
    }

    #[tokio::test]
    async fn other_apps_wait_for_protection_then_load() {
        let (pool, _) = pool(Arc::new(Mutex::new(100.0)));
        pool.unload_for_protection(None, UnloadReason::Protection, "").await;
        let p = pool.clone();
        let waiting = tokio::spawn(async move { p.load("m", true, None).await });
        pause().await;
        assert_eq!(pool.queue_position(Some("m")), Some((1, Reason::Protection)));
        assert!(pool.cooldown_left() > 290.0);
        // アプリの画面からの読み込みは、待たせない
        assert_eq!(pool.load("m", false, None).await.unwrap_err().status, 500);
        pool.state.lock().cooldown_until = 0.0;
        assert_eq!(waiting.await.unwrap().unwrap_err().status, 500, "明けたら読み込みに進む");
        assert!(pool.queued().is_empty() && pool.loaded().is_empty());
    }

    #[tokio::test]
    async fn other_apps_wait_for_memory_then_load() {
        let free = Arc::new(Mutex::new(1.0));
        let (pool, lines) = pool(free.clone());
        let e = pool.load("m", false, None).await.unwrap_err();
        assert_eq!(e.code.as_deref(), Some(APIError::MEMORY_LOW), "アプリの画面にはすぐ知らせる");
        let p = pool.clone();
        let waiting = tokio::spawn(async move { p.load("m", true, None).await });
        pause().await;
        let q = pool.queued();
        assert_eq!((q[0].reason, q[0].free_gb), (Reason::Memory, Some(1.0)));
        *free.lock() = 100.0;
        assert_eq!(waiting.await.unwrap().unwrap_err().status, 500);
        assert!(lines.lock().iter().any(|l| l == "wait model=m reason=memory need_gb=6.6 free_gb=1.0"));
    }

    #[tokio::test]
    async fn leaves_the_queue_when_the_caller_goes_away() {
        let (pool, lines) = pool(Arc::new(Mutex::new(1.0)));
        let p = pool.clone();
        let waiting = tokio::spawn(async move { p.load("m", true, None).await });
        pause().await;
        waiting.abort();
        let _ = waiting.await;
        assert!(pool.queued().is_empty());
        assert!(lines.lock().last().unwrap().ends_with("why=cancelled"));
    }
}
