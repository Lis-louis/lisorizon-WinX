//! モデルを読み込む順番待ち（キュー）。ほかのアプリの頼みは、断らずに順番が来るまで待つ（必ず実行する）。
//! ほかのアプリが読み込んだモデルは、使われずに「使っていないモデルを降ろす」時間がたって自然に降りるまで待ち、無理に降ろさない
//! （lisorizon-MLX の LoadQueue と同じ決まり）

use crate::error::APIError;
use crate::scheduling::PoolPlan;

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
    pub fn code(&self) -> &'static str {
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
    /// 読み込んでよい（これらを降ろしてから）
    Load(Vec<String>),
    /// もう読み込んである
    Ready,
    /// この秒数待ってから見直す
    Wait(Reason, f64),
    /// 待っても読み込めない（大きすぎる・待ちすぎ・アプリの中の頼み）
    Fail(APIError),
}

/// ほかのアプリの頼みが待つ上限（秒）。モデルが降りるのを待っても、ふつうはこの中に収まる
pub const MAX_WAIT: f64 = 1800.0;
/// アプリの中の頼みが待つ上限（秒）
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

/// 読み込もうとしたが、保護・空きメモリで止められたとき。ほかのアプリの頼みは待つ。アプリの中の頼みはすぐ断る
pub fn blocked(reason: Reason, error: APIError, from_app: bool, waited: f64) -> Step {
    if !from_app {
        return Step::Fail(error);
    }
    wait_or_fail(reason, 5.0, true, waited)
}

fn wait_or_fail(r: Reason, seconds: f64, from_app: bool, waited: f64) -> Step {
    if waited > if from_app { MAX_WAIT } else { IN_APP_MAX_WAIT } {
        return Step::Fail(APIError::new(503, format!("waited too long for the model ({}); try again later", r.code())).with_code(APIError::QUEUE_TIMEOUT).retry(60));
    }
    Step::Wait(r, seconds)
}

/// 待っている頼みの、ストリームに流す知らせ（SSE のコメント行。OpenAI の読み手は読み飛ばす）
pub fn keep_alive(r: Reason, position: usize, waited: f64) -> String {
    format!(": lisorizon queue reason={} position={position} waited={}\n\n", r.code(), waited as i64)
}

/// メモリが足りなくて降ろした直後は、同じ大きさ以上のモデルを読み込むのに、いつもより広い空きを求める。
/// 空きぎりぎりで載せると、ほかのアプリが押されて、また降ろす。これをくり返すとストレージと時間のむだになる
#[derive(Clone, Debug, PartialEq)]
pub struct PressureMargin {
    /// 降ろした中でいちばん大きいモデル（GB）。これより小さいモデルには足さない
    from_gb: f64,
    until: f64,
}

impl Default for PressureMargin {
    fn default() -> Self {
        PressureMargin { from_gb: f64::INFINITY, until: 0.0 }
    }
}

impl PressureMargin {
    /// 足す空き（GB）
    pub const GB: f64 = 2.0;
    /// 足しておく時間（秒）
    pub const SECONDS: f64 = 1800.0;

    /// メモリのために降ろした（sizes：降ろしたモデルの大きさ GB）
    pub fn unloaded(&mut self, sizes: &[f64], now: f64) {
        let Some(largest) = sizes.iter().copied().reduce(f64::max) else { return };
        self.from_gb = if now < self.until { self.from_gb.min(largest) } else { largest };
        self.until = now + Self::SECONDS;
    }
    pub fn extra_gb(&self, gb: f64, now: f64) -> f64 {
        if now < self.until && gb >= self.from_gb {
            Self::GB
        } else {
            0.0
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::scheduling::{plan, PoolEntry};

    const KEEP: f64 = 300.0;
    fn gpt(idle: f64, busy: bool) -> PoolEntry {
        PoolEntry { name: "gpt-oss".into(), gb: 11.2, busy, last_used: 1.0, idle_seconds: idle }
    }
    fn want(loaded: PoolEntry) -> PoolPlan {
        plan("e4b", 4.8, &[loaded], 16.0, f64::INFINITY, KEEP)
    }

    #[test]
    fn another_apps_recent_model_makes_it_wait_not_fail() {
        assert_eq!(want(gpt(30.0, false)), PoolPlan::TooSoon(270.0));
        assert_eq!(step(want(gpt(30.0, false)), true, 10.0), Step::Wait(Reason::ModelRecentlyUsed, 5.0));
        assert_eq!(step(want(gpt(301.0, false)), true, 300.0), Step::Load(vec!["gpt-oss".into()]));
        assert_eq!(step(want(gpt(0.0, true)), true, 0.0), Step::Wait(Reason::ModelInUse, 0.5));
    }

    #[test]
    fn the_same_apps_model_is_replaced_without_waiting() {
        // 同じアプリのモデルは、使っていない秒数を無限大として渡す
        assert_eq!(step(want(gpt(f64::INFINITY, false)), true, 0.0), Step::Load(vec!["gpt-oss".into()]));
    }

    #[test]
    fn gives_up_after_the_limit() {
        assert_eq!(step(PoolPlan::Wait, true, 1799.0), Step::Wait(Reason::ModelInUse, 0.5));
        let Step::Fail(e) = step(PoolPlan::Wait, true, 1801.0) else { panic!("待ちすぎで断らない") };
        assert_eq!((e.status, e.code.as_deref()), (503, Some(APIError::QUEUE_TIMEOUT)));
        assert!(matches!(step(PoolPlan::Wait, false, 601.0), Step::Fail(_)), "アプリの中は 10 分で断る");
        assert!(matches!(step(PoolPlan::TooLarge, true, 0.0), Step::Fail(e) if e.status == 400), "大きすぎるものは待たない");
    }

    #[test]
    fn memory_and_protection_wait_only_for_other_apps() {
        let low = APIError::new(503, "low").with_code(APIError::MEMORY_LOW);
        assert_eq!(blocked(Reason::Memory, low.clone(), true, 0.0), Step::Wait(Reason::Memory, 5.0));
        assert_eq!(blocked(Reason::Protection, low.clone(), true, 0.0), Step::Wait(Reason::Protection, 5.0));
        assert_eq!(blocked(Reason::Memory, low.clone(), false, 0.0), Step::Fail(low));
    }

    #[test]
    fn needs_more_room_after_a_pressure_unload() {
        let mut m = PressureMargin::default();
        assert_eq!(m.extra_gb(11.2, 0.0), 0.0);
        m.unloaded(&[11.2, 0.4], 100.0);
        assert_eq!((m.extra_gb(11.2, 401.0), m.extra_gb(15.0, 401.0)), (2.0, 2.0));
        assert_eq!(m.extra_gb(4.8, 401.0), 0.0, "小さいモデルはいつもどおり");
        assert_eq!(m.extra_gb(11.2, 100.0 + PressureMargin::SECONDS), 0.0, "30 分たてば戻る");
        m.unloaded(&[4.8], 1000.0);
        assert_eq!((m.extra_gb(4.8, 1001.0), m.extra_gb(0.4, 1001.0)), (2.0, 0.0));
        m.unloaded(&[], 2700.0);
        assert_eq!(m.extra_gb(11.2, 2801.0), 0.0, "何も降ろしていなければ延びない");
    }

    #[test]
    fn keep_alive_is_an_sse_comment() {
        assert_eq!(keep_alive(Reason::ModelRecentlyUsed, 2, 42.7), ": lisorizon queue reason=model_recently_used position=2 waited=42\n\n");
    }
}
