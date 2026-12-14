//! 順番待ちとモデルの入れ替え

use crate::error::APIError;
use parking_lot::Mutex;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::sync::Arc;
use tokio::sync::oneshot;

/// 頼みの優先度。同じ優先度なら先に来た順。
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize, Default)]
#[serde(rename_all = "lowercase")]
pub enum Priority {
    Low,
    #[default]
    Normal,
    High,
}

impl Priority {
    pub fn rank(&self) -> i64 {
        match self {
            Priority::Low => 0,
            Priority::Normal => 1,
            Priority::High => 2,
        }
    }
}

struct Waiter {
    rank: i64,
    order: u64,
    owner: String,
    tx: oneshot::Sender<()>,
}

#[derive(Default)]
struct GateState {
    busy: bool,
    waiting: Vec<Waiter>,
    counter: u64,
    /// アプリごとに、最後に通した番号
    served: HashMap<String, u64>,
}

/// 生成の順番待ち。一度に 1 つだけ通す。優先度の高い頼みが先。
/// 同じ優先度では、アプリ（owner）ごとにかわりばんこにする。同じアプリの中では先に来た順。
/// 待っている途中で取り消された頼みは、列から外れる。
#[derive(Default)]
pub struct PriorityGate {
    state: Mutex<GateState>,
}

/// 通っている間持つ。手放すと次の頼みを通す
pub struct GatePermit {
    gate: Arc<PriorityGate>,
}

impl Drop for GatePermit {
    fn drop(&mut self) {
        self.gate.leave();
    }
}

/// 待っている間の受け口。途中で手放されたら、受け取っていた番を次に回す
struct Pending {
    gate: Arc<PriorityGate>,
    rx: Option<oneshot::Receiver<()>>,
}

impl Drop for Pending {
    fn drop(&mut self) {
        if let Some(mut rx) = self.rx.take() {
            rx.close();
            if rx.try_recv().is_ok() {
                self.gate.leave();
            }
        }
    }
}

impl PriorityGate {
    pub fn new() -> Arc<Self> {
        Arc::new(Self::default())
    }

    /// 待っている数（いま動いているものは数えない）
    pub fn waiting_count(&self) -> usize {
        self.state.lock().waiting.iter().filter(|w| !w.tx.is_closed()).count()
    }
    pub fn is_busy(&self) -> bool {
        self.state.lock().busy
    }

    pub async fn enter(self: &Arc<Self>, priority: Priority, owner: &str) -> GatePermit {
        let rx = {
            let mut s = self.state.lock();
            s.counter += 1;
            if !s.busy {
                s.busy = true;
                let c = s.counter;
                s.served.insert(owner.to_string(), c);
                return GatePermit { gate: self.clone() };
            }
            let (tx, rx) = oneshot::channel();
            let order = s.counter;
            s.waiting.push(Waiter { rank: priority.rank(), order, owner: owner.to_string(), tx });
            rx
        };
        let mut pending = Pending { gate: self.clone(), rx: Some(rx) };
        let rx = pending.rx.as_mut().unwrap();
        // 送り手は leave の中でしか消えないので、ここで失敗することはない
        let _ = rx.await;
        pending.rx = None;
        GatePermit { gate: self.clone() }
    }

    fn leave(&self) {
        let mut s = self.state.lock();
        loop {
            // 優先度が高い → 長く通していないアプリ → 先に来た、の順で選ぶ
            s.waiting.retain(|w| !w.tx.is_closed());
            let best = {
                let served = &s.served;
                s.waiting.iter().enumerate().max_by_key(|(_, w)| (w.rank, -(*served.get(&w.owner).unwrap_or(&0) as i64), -(w.order as i64))).map(|(i, _)| i)
            };
            let Some(i) = best else {
                s.busy = false;
                return;
            };
            let w = s.waiting.remove(i);
            s.counter += 1;
            let c = s.counter;
            s.served.insert(w.owner.clone(), c);
            if s.served.len() > 256 {
                let names: Vec<String> = s.waiting.iter().map(|w| w.owner.clone()).collect();
                s.served.retain(|k, _| names.contains(k));
            }
            if w.tx.send(()).is_ok() {
                return;
            }
        }
    }
}

/// 読み込んでいるモデル 1 つの様子（入れ替えの判断に使う）
#[derive(Clone, Debug, PartialEq)]
pub struct PoolEntry {
    pub name: String,
    pub gb: f64,
    /// 使っている頼みがあるか
    pub busy: bool,
    /// 最後に使った時刻（大きいほど新しい）
    pub last_used: f64,
    /// 最後に使ってからの秒数
    pub idle_seconds: f64,
}

#[derive(Clone, Debug, PartialEq)]
pub enum PoolPlan {
    /// もう読み込んである
    Ready,
    /// 読み込む（先にこれらを降ろす）
    Load(Vec<String>),
    /// 使い中のモデルが空くのを待つ
    Wait,
    /// 上限より大きく、読み込めない
    TooLarge,
    /// 使ったばかりのモデルを降ろすことになるので、この秒数あとまで入れ替えない
    TooSoon(f64),
}

/// メモリが足りなくて降ろした直後は、同じ大きさ以上のモデルを読み込むのに、いつもより広い空きを求める。
/// 空きぎりぎりで載せると、ほかのアプリが押されて警告が出て、また降ろす。これをくり返すと SSD と時間のむだになる（2026-12-14）
#[derive(Clone, Copy, Debug, PartialEq, Default)]
pub struct PressureMargin {
    /// 降ろした中でいちばん大きいモデル（GB）。これより小さいモデルには足さない
    from_gb: f64,
    until: f64,
}

impl PressureMargin {
    /// 足す空き（GB）
    pub const GB: f64 = 2.0;
    /// 足しておく時間（秒）
    pub const SECONDS: f64 = 1800.0;

    /// メモリのために降ろした（sizes：降ろしたモデルの大きさ GB）
    pub fn unloaded(&mut self, sizes: &[f64], now: f64) {
        let Some(largest) = sizes.iter().copied().max_by(f64::total_cmp) else { return };
        self.from_gb = if now < self.until { self.from_gb.min(largest) } else { largest };
        self.until = now + Self::SECONDS;
    }
    pub fn extra_gb(&self, gb: f64, now: f64) -> f64 {
        if now < self.until && gb >= self.from_gb { Self::GB } else { 0.0 }
    }
}

/// モデルの重みに加えて、計算の作業に要るメモリの見込み
pub const OVERHEAD: f64 = 1.15;
/// 読み込んだあとも、ほかのアプリのために空けておくメモリ（GB）
pub const RESERVE_GB: f64 = 2.0;

pub fn cost(gb: f64) -> f64 {
    gb * OVERHEAD
}

/// メモリの上限の中で、どのモデルを降ろして読み込むかを決める
/// - large_gb: これ以上を使う「大きいモデル」は、ほかのモデルと並べて読み込まない（PC のメモリの 40%）
/// - keep_recent_seconds: これより最近使ったモデルは降ろさない（アプリ同士が入れ替えを繰り返さないため）
pub fn plan(want: &str, want_gb: f64, loaded: &[PoolEntry], budget_gb: f64, large_gb: f64, keep_recent_seconds: f64) -> PoolPlan {
    if loaded.iter().any(|e| e.name == want) {
        return PoolPlan::Ready;
    }
    let need = cost(want_gb);
    if need > budget_gb {
        return PoolPlan::TooLarge;
    }
    // 大きいモデルを読むならほかをすべて、小さいモデルを読むなら大きいモデルを、先に降ろす
    let mut evict: Vec<&PoolEntry> = if need >= large_gb { loaded.iter().collect() } else { loaded.iter().filter(|e| cost(e.gb) >= large_gb).collect() };
    let mut free = budget_gb - loaded.iter().map(|e| cost(e.gb)).sum::<f64>() + evict.iter().map(|e| cost(e.gb)).sum::<f64>();
    // 足りなければ、長く使っていない順に降ろす
    let mut rest: Vec<&PoolEntry> = loaded.iter().filter(|e| !e.busy && !evict.iter().any(|x| x.name == e.name)).collect();
    rest.sort_by(|a, b| a.last_used.partial_cmp(&b.last_used).unwrap_or(std::cmp::Ordering::Equal));
    for e in rest {
        if free >= need {
            break;
        }
        free += cost(e.gb);
        evict.push(e);
    }
    if free < need || evict.iter().any(|e| e.busy) {
        return PoolPlan::Wait;
    }
    if let Some(recent) = evict.iter().map(|e| e.idle_seconds).reduce(f64::min) {
        if recent < keep_recent_seconds {
            return PoolPlan::TooSoon(keep_recent_seconds - recent);
        }
    }
    PoolPlan::Load(evict.iter().map(|e| e.name.clone()).collect())
}

/// 頼みの数の上限。アプリごとと全体で、同時に受けている頼み（待っているものを含む）を数える
pub struct Admission {
    pub per_caller: usize,
    pub total: usize,
    state: Mutex<(HashMap<String, usize>, usize)>,
}

/// 受けている間持つ。手放すと数を減らす
pub struct AdmissionTicket {
    admission: Arc<Admission>,
    who: String,
}

impl Drop for AdmissionTicket {
    fn drop(&mut self) {
        let mut s = self.admission.state.lock();
        if let Some(n) = s.0.get_mut(&self.who) {
            *n -= 1;
            if *n == 0 {
                s.0.remove(&self.who);
            }
            s.1 -= 1;
        }
    }
}

impl Admission {
    pub fn new(per_caller: usize, total: usize) -> Arc<Self> {
        Arc::new(Admission { per_caller, total, state: Mutex::new((HashMap::new(), 0)) })
    }

    /// 受けられなければ 429
    pub fn enter(self: &Arc<Self>, who: &str) -> Result<AdmissionTicket, APIError> {
        let mut s = self.state.lock();
        if s.1 >= self.total {
            return Err(APIError::new(429, "too many requests are waiting; try again later").with_code(APIError::TOO_MANY_REQUESTS).retry(5));
        }
        if *s.0.get(who).unwrap_or(&0) >= self.per_caller {
            return Err(APIError::new(429, format!("this app already has {} requests running or waiting; try again later", self.per_caller))
                .with_code(APIError::TOO_MANY_REQUESTS)
                .retry(5));
        }
        *s.0.entry(who.to_string()).or_insert(0) += 1;
        s.1 += 1;
        Ok(AdmissionTicket { admission: self.clone(), who: who.to_string() })
    }

    pub fn running(&self) -> usize {
        self.state.lock().1
    }
}

/// モデルを読み込む順番待ち（キュー）。ほかのアプリの頼みは、断らずに順番が来るまで待つ（必ず実行する）。
/// ほかのアプリが読み込んだモデルは、使われずに「使っていないモデルを降ろす」時間がたって自然に降りるまで待ち、無理に降ろさない
pub mod queue {
    use super::PoolPlan;
    use crate::error::APIError;

    /// 待っている理由
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum Reason {
        /// 前の頼みが読み込み中（列に並んでいる）
        Queued,
        /// 使い中のモデルが空くのを待つ
        ModelInUse,
        /// ほかのアプリが最近使ったモデルが、使われずに降りるのを待つ
        ModelRecentlyUsed,
        /// 空きメモリが足りない
        Memory,
        /// PC の保護（熱・メモリ）で止まっている・降ろした直後
        Protection,
    }

    impl Reason {
        pub fn as_str(&self) -> &'static str {
            match self {
                Reason::Queued => "queued",
                Reason::ModelInUse => "model_in_use",
                Reason::ModelRecentlyUsed => "model_recently_used",
                Reason::Memory => "memory",
                Reason::Protection => "protection",
            }
        }
    }

    #[derive(Clone, Debug, PartialEq)]
    pub enum Step {
        /// もう読み込んである
        Ready,
        /// 読み込んでよい（evict を降ろしてから）
        Load(Vec<String>),
        /// 待ってから見直す（秒）
        Wait(Reason, f64),
        /// 待っても読み込めない（大きすぎる・待ちすぎ・アプリの中の頼み）
        Fail(APIError),
    }

    /// ほかのアプリの頼みが待つ上限（秒）。モデルが降りるのを待っても、ふつうはこの中に収まる
    pub const MAX_WAIT: f64 = 1800.0;
    /// アプリの中の頼み（画面・CLI ではない）が待つ上限（秒。今までと同じ）
    pub const IN_APP_MAX_WAIT: f64 = 600.0;

    /// 入れ替えの計画を、キューで待つか進むかにする
    pub fn step(plan: PoolPlan, from_app: bool, waited: f64) -> Step {
        match plan {
            PoolPlan::Ready => Step::Ready,
            PoolPlan::Load(evict) => Step::Load(evict),
            PoolPlan::TooLarge => Step::Fail(APIError::new(400, "the model is too large for the memory limit")),
            PoolPlan::Wait => wait_or_fail(Reason::ModelInUse, 0.5, from_app, waited),
            PoolPlan::TooSoon(s) => wait_or_fail(Reason::ModelRecentlyUsed, s.clamp(0.5, 5.0), from_app, waited),
        }
    }

    /// 読み込もうとしたが、保護・空きメモリで止められたとき。ほかのアプリの頼みは待つ。アプリの中の頼みは今までどおり断る
    pub fn blocked(reason: Reason, error: APIError, from_app: bool, waited: f64) -> Step {
        if !from_app {
            return Step::Fail(error);
        }
        wait_or_fail(reason, 5.0, true, waited)
    }

    fn wait_or_fail(r: Reason, seconds: f64, from_app: bool, waited: f64) -> Step {
        if waited > if from_app { MAX_WAIT } else { IN_APP_MAX_WAIT } {
            return Step::Fail(APIError::new(503, format!("waited too long for the model ({}); try again later", r.as_str())).with_code(APIError::QUEUE_TIMEOUT).retry(60));
        }
        Step::Wait(r, seconds)
    }

    /// 待っている頼みの、ストリームに流す知らせ（SSE のコメント行。OpenAI の読み手は読み飛ばす）
    pub fn keep_alive(r: Reason, position: usize, waited: f64) -> String {
        format!(": lisorizon queue reason={} position={position} waited={}\n\n", r.as_str(), waited as u64)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    fn e(name: &str, gb: f64, busy: bool, last: f64, idle: f64) -> PoolEntry {
        PoolEntry { name: name.into(), gb, busy, last_used: last, idle_seconds: idle }
    }

    #[test]
    fn plans() {
        assert_eq!(plan("a", 1.0, &[e("a", 1.0, false, 0.0, 0.0)], 10.0, f64::INFINITY, 0.0), PoolPlan::Ready);
        assert_eq!(plan("a", 10.0, &[], 10.0, f64::INFINITY, 0.0), PoolPlan::TooLarge);
        assert_eq!(plan("c", 4.0, &[e("a", 4.0, false, 1.0, 50.0), e("b", 4.0, false, 2.0, 50.0)], 10.0, f64::INFINITY, 0.0), PoolPlan::Load(vec!["a".into()]));
        assert_eq!(plan("c", 4.0, &[e("a", 4.0, true, 1.0, 0.0), e("b", 4.0, true, 2.0, 0.0)], 10.0, f64::INFINITY, 0.0), PoolPlan::Wait);
        assert_eq!(plan("c", 4.0, &[e("a", 4.0, false, 1.0, 20.0), e("b", 4.0, false, 2.0, 50.0)], 10.0, f64::INFINITY, 120.0), PoolPlan::TooSoon(100.0));
        // 大きいモデルは並べない
        assert_eq!(plan("big", 5.0, &[e("a", 1.0, false, 1.0, 500.0)], 20.0, 5.0, 0.0), PoolPlan::Load(vec!["a".into()]));
        assert_eq!(plan("small", 1.0, &[e("big", 5.0, false, 1.0, 500.0)], 20.0, 5.0, 0.0), PoolPlan::Load(vec!["big".into()]));
    }

    // キュー：ほかのアプリの頼みは断らずに待つ。ほかのアプリのモデルは、使われずに降りる時間がたつまで降ろさない
    /// 載せてはすぐ降ろすのをくり返さない（Mac 版と同じ）
    #[test]
    fn needs_more_room_after_a_pressure_unload() {
        let mut m = PressureMargin::default();
        assert_eq!(m.extra_gb(11.2, 0.0), 0.0);
        m.unloaded(&[11.2, 0.4], 100.0);
        assert_eq!((m.extra_gb(11.2, 401.0), m.extra_gb(15.0, 401.0)), (2.0, 2.0));
        assert_eq!(m.extra_gb(4.8, 401.0), 0.0); // 小さいモデルは今までどおり
        assert_eq!(m.extra_gb(11.2, 100.0 + PressureMargin::SECONDS), 0.0); // 30 分たてば戻る
        m.unloaded(&[4.8], 1000.0);
        assert_eq!((m.extra_gb(4.8, 1001.0), m.extra_gb(0.4, 1001.0)), (2.0, 0.0));
        m.unloaded(&[], 2700.0);
        assert_eq!(m.extra_gb(11.2, 2801.0), 0.0); // 何も降ろしていなければ延びない
    }

    #[test]
    fn queue_waits_instead_of_refusing() {
        use super::queue::{self, Reason, Step};
        let five = 300.0;
        // 鈴の gpt-oss を 30 秒前に使った：E4B は断らずに待つ（今までは model_in_use で断っていた）
        let p = plan("e4b", 4.8, &[e("gpt-oss", 11.2, false, 1.0, 30.0)], 16.0, f64::INFINITY, five);
        assert_eq!(p, PoolPlan::TooSoon(270.0));
        assert_eq!(queue::step(p, true, 10.0), Step::Wait(Reason::ModelRecentlyUsed, 5.0));
        // 5 分使われなかったら、降ろして読み込む
        let later = plan("e4b", 4.8, &[e("gpt-oss", 11.2, false, 1.0, 301.0)], 16.0, f64::INFINITY, five);
        assert_eq!(queue::step(later, true, 300.0), Step::Load(vec!["gpt-oss".into()]));
        // 使い中なら空くのを待つ
        assert_eq!(queue::step(PoolPlan::Wait, true, 0.0), Step::Wait(Reason::ModelInUse, 0.5));
        // 30 分まで待ち、それより長ければ断る。アプリの中の頼みは 10 分
        assert_eq!(queue::step(PoolPlan::Wait, true, 1799.0), Step::Wait(Reason::ModelInUse, 0.5));
        match queue::step(PoolPlan::Wait, true, 1801.0) {
            Step::Fail(e) => assert_eq!((e.status, e.code.as_deref()), (503, Some(APIError::QUEUE_TIMEOUT))),
            s => panic!("待ちすぎで断らない: {s:?}"),
        }
        assert!(matches!(queue::step(PoolPlan::Wait, false, 601.0), Step::Fail(_)));
        // 大きすぎるものは待たない
        assert!(matches!(queue::step(PoolPlan::TooLarge, true, 0.0), Step::Fail(e) if e.status == 400));
        // 空きメモリ・保護：ほかのアプリの頼みだけ待つ
        let low = APIError::new(503, "low").with_code(APIError::MEMORY_LOW);
        assert_eq!(queue::blocked(Reason::Memory, low.clone(), true, 0.0), Step::Wait(Reason::Memory, 5.0));
        assert_eq!(queue::blocked(Reason::Memory, low.clone(), false, 0.0), Step::Fail(low));
        assert_eq!(queue::keep_alive(Reason::ModelRecentlyUsed, 2, 42.7), ": lisorizon queue reason=model_recently_used position=2 waited=42\n\n");
    }

    #[test]
    fn admission_counts() {
        let a = Admission::new(2, 3);
        let t1 = a.enter("x").unwrap();
        let _t2 = a.enter("x").unwrap();
        assert_eq!(a.enter("x").err().unwrap().status, 429);
        let _t3 = a.enter("y").unwrap();
        assert!(a.enter("z").is_err());
        drop(t1);
        assert!(a.enter("z").is_ok());
    }

    #[tokio::test]
    async fn gate_orders_by_priority_and_turns() {
        let g = PriorityGate::new();
        let first = g.enter(Priority::Normal, "a").await;
        let log = Arc::new(Mutex::new(Vec::<String>::new()));
        let mut handles = vec![];
        for (p, owner, tag) in [(Priority::Low, "a", "low"), (Priority::Normal, "a", "a2"), (Priority::Normal, "b", "b1"), (Priority::High, "c", "high")] {
            let g = g.clone();
            let log = log.clone();
            handles.push(tokio::spawn(async move {
                let _p = g.enter(p, owner).await;
                log.lock().push(tag.to_string());
                tokio::time::sleep(Duration::from_millis(5)).await;
            }));
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        assert_eq!(g.waiting_count(), 4);
        drop(first);
        for h in handles {
            h.await.unwrap();
        }
        assert_eq!(*log.lock(), vec!["high", "b1", "a2", "low"]);
        assert!(!g.is_busy());
    }

    #[tokio::test]
    async fn gate_skips_cancelled_waiters() {
        let g = PriorityGate::new();
        let first = g.enter(Priority::Normal, "a").await;
        let g2 = g.clone();
        let waiting = tokio::spawn(async move {
            let _p = g2.enter(Priority::Normal, "b").await;
        });
        tokio::time::sleep(Duration::from_millis(10)).await;
        waiting.abort();
        let _ = waiting.await;
        assert_eq!(g.waiting_count(), 0);
        drop(first);
        assert!(!g.is_busy());
        let _again = tokio::time::timeout(Duration::from_millis(100), g.enter(Priority::Normal, "c")).await.unwrap();
    }
}
