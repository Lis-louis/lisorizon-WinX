//! 測定を続け、AI に「いまの速さ」を渡す。測定が止まったら一番遅くする。

use crate::protection::{rest_seconds, Decision, HaltReason, ProtectionEngine, ProtectionSettings, Reading};
use parking_lot::Mutex;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, OnceLock};
use std::time::{Duration, Instant};

/// 起動してから増え続ける秒
pub fn uptime() -> f64 {
    static START: OnceLock<Instant> = OnceLock::new();
    START.get_or_init(Instant::now).elapsed().as_secs_f64()
}

type ReadFn = dyn Fn() -> Reading + Send + Sync;
type ClockFn = dyn Fn() -> f64 + Send + Sync;

struct State {
    engine: ProtectionEngine,
    latest: Decision,
    latest_reading: Reading,
    latest_at: Option<f64>,
}

pub struct Governor {
    state: Mutex<State>,
    read: Box<ReadFn>,
    clock: Box<ClockFn>,
    running: Arc<AtomicBool>,
}

impl Governor {
    /// この秒数、測定が更新されなければ「測れていない」とみなす
    pub const STALE_SECONDS: f64 = 5.0;
    /// この秒数を超えたら停止する
    pub const LOST_SECONDS: f64 = 15.0;

    pub fn new(settings: ProtectionSettings, read: impl Fn() -> Reading + Send + Sync + 'static) -> Arc<Self> {
        Self::with_clock(settings, read, uptime)
    }

    pub fn with_clock(settings: ProtectionSettings, read: impl Fn() -> Reading + Send + Sync + 'static,
                      clock: impl Fn() -> f64 + Send + Sync + 'static) -> Arc<Self> {
        Arc::new(Governor {
            state: Mutex::new(State {
                engine: ProtectionEngine::new(settings),
                latest: Decision::halted(vec![HaltReason::CoolingDown]),
                latest_reading: Reading::default(),
                latest_at: None,
            }),
            read: Box::new(read),
            clock: Box::new(clock),
            running: Arc::new(AtomicBool::new(false)),
        })
    }

    pub fn settings(&self) -> ProtectionSettings {
        self.state.lock().engine.settings()
    }
    pub fn set_settings(&self, s: ProtectionSettings) {
        self.state.lock().engine.set_settings(s);
    }

    /// 約 1 秒ごとに測る（別の糸で）
    pub fn start(self: &Arc<Self>) {
        self.sample();
        if self.running.swap(true, Ordering::SeqCst) {
            return;
        }
        let me = Arc::downgrade(self);
        let running = self.running.clone();
        std::thread::Builder::new()
            .name("lisorizon-governor".into())
            .spawn(move || {
                while running.load(Ordering::SeqCst) {
                    std::thread::sleep(Duration::from_secs(1));
                    match me.upgrade() {
                        Some(g) => g.sample(),
                        None => break,
                    }
                }
            })
            .ok();
    }

    pub fn stop(&self) {
        self.running.store(false, Ordering::SeqCst);
    }

    pub fn sample(&self) {
        let reading = (self.read)();
        let now = (self.clock)();
        let mut s = self.state.lock();
        s.latest = s.engine.update(&reading, now);
        s.latest_reading = reading;
        s.latest_at = Some(now);
    }

    pub fn status(&self) -> (Decision, Reading) {
        let d = self.decision();
        (d, self.state.lock().latest_reading.clone())
    }

    pub fn decision(&self) -> Decision {
        let now = (self.clock)();
        let s = self.state.lock();
        let Some(at) = s.latest_at else { return s.latest.clone() };
        if now - at > Self::LOST_SECONDS {
            let mut reasons = s.latest.reasons.clone();
            reasons.push(HaltReason::SensorLost);
            return Decision::halted(reasons);
        }
        if now - at > Self::STALE_SECONDS || s.latest.is_halted() {
            return if s.latest.is_halted() { s.latest.clone() } else { Decision::new(s.engine.settings().min_duty) };
        }
        s.latest.clone()
    }
}

/// 計算の合間に休む。プロセスは止めないので、画面と API は固まらない。
pub trait Pacer: Send + Sync {
    /// いま休みが要るか
    fn slowing(&self) -> bool;
    /// `work` 秒働いたあとに呼ぶ。休み終えたら戻る。`cancelled` が true になったらすぐ戻る。
    fn rest(&self, work: f64, cancelled: &dyn Fn() -> bool);
}

pub struct GovernorPacer(pub Arc<Governor>);

impl Pacer for GovernorPacer {
    fn slowing(&self) -> bool {
        let d = self.0.decision();
        d.is_halted() || d.duty < 0.999
    }
    fn rest(&self, work: f64, cancelled: &dyn Fn() -> bool) {
        let began = Instant::now();
        while !cancelled() {
            let d = self.0.decision();
            let rested = began.elapsed().as_secs_f64();
            let left = if d.is_halted() { 0.1 } else { rest_seconds(work, d.duty) - rested };
            if left <= 0.0 {
                return;
            }
            std::thread::sleep(Duration::from_secs_f64(left.min(0.1)));
        }
    }
}

/// 休まない。効果を比べる測定だけに使う。
pub struct NoPacer;
impl Pacer for NoPacer {
    fn slowing(&self) -> bool {
        false
    }
    fn rest(&self, _work: f64, _cancelled: &dyn Fn() -> bool) {}
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::AtomicU64;

    #[test]
    fn stale_and_lost_readings() {
        let t = Arc::new(AtomicU64::new(0));
        let tc = t.clone();
        let g = Governor::with_clock(
            ProtectionSettings::BALANCED,
            || Reading { chip_c: Some(50.0), ..Default::default() },
            move || tc.load(Ordering::SeqCst) as f64,
        );
        g.sample();
        assert_eq!(g.decision().duty, 1.0);
        t.store(6, Ordering::SeqCst);
        assert_eq!(g.decision().duty, 0.2);
        t.store(20, Ordering::SeqCst);
        assert!(g.decision().reasons.contains(&HaltReason::SensorLost));
    }
}
