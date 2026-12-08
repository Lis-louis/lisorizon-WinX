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
