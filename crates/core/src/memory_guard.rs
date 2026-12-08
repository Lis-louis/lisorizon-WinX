//! 読み込んだモデルが PC のメモリを圧迫しないように、いつ降ろすかを決める。
//! 時計も測定も外から渡すので、そのままテストできる。
//!
//! 降ろすとき：
//! - しばらく使っていない（設定の分数）
//! - Windows が「メモリが足りなくなりそう」と知らせた
//! - いま実際にスワップへ書き出している（直近の書き出しの量）
//! - モデルを読み込んでから、スワップが増えた

use crate::protection::{MemoryLevel, Reading};

#[derive(Clone, Debug, PartialEq)]
pub struct GuardModel {
    pub name: String,
    /// 返事を作っている、または読み込み中
    pub busy: bool,
    /// 最後に使ってからの秒数
    pub idle_seconds: f64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum GuardReason {
    /// しばらく使っていない
    Idle,
    /// Windows がメモリの圧迫を知らせた
    Pressure,
    /// いまスワップへ書き出している
    Swapping,
    /// 読み込んでからスワップが増えた
    SwapGrew,
}

#[derive(Clone, Debug, PartialEq)]
pub enum GuardAction {
    /// 使っていないモデルを降ろす（返事を作っている途中のものは残す）
    Unload(Vec<String>, GuardReason),
    /// 返事を止めてでも、すべて降ろす
    UnloadAll(GuardReason),
}

#[derive(Clone, Debug)]
pub struct MemoryGuard {
    /// 使わないまま、この秒数がたったら降ろす
    pub idle_seconds: f64,
    /// 直近 `window` 秒にスワップへ書き出した量がこれを超えたら「スワップしている」とみなす（GB）
    pub swap_out_gb: f64,
    pub window: f64,
    /// 読み込んでからスワップがこれだけ増えたら降ろす（GB）
    pub swap_grow_gb: f64,
    /// 返事の途中のモデルしかなく、圧迫やスワップがこの秒数続いたら、返事を止めて降ろす
    pub grace_seconds: f64,
    base_swap: Option<f64>,
    samples: Vec<(f64, f64)>,
    trouble_since: Option<f64>,
}

impl MemoryGuard {
    pub fn new(idle_seconds: f64) -> Self {
        MemoryGuard { idle_seconds, swap_out_gb: 0.05, window: 5.0, swap_grow_gb: 1.0, grace_seconds: 15.0, base_swap: None, samples: vec![], trouble_since: None }
    }

    /// 測定のたびに呼ぶ。`now` は増え続ける秒
    pub fn check(&mut self, r: &Reading, models: &[GuardModel], now: f64) -> Option<GuardAction> {
        if models.is_empty() {
            self.base_swap = None;
            self.samples.clear();
            self.trouble_since = None;
            return None;
        }
        // 読み込み始めたときのスワップを基準にする
        if self.base_swap.is_none() {
            self.base_swap = r.swap_gb;
        }
        if let Some(out) = r.swapped_out_gb {
            self.samples.push((now, out));
        }
        let window = self.window;
        self.samples.retain(|(at, _)| now - at <= window);

        if r.memory == MemoryLevel::Critical {
            self.trouble_since = None;
            return Some(GuardAction::UnloadAll(GuardReason::Pressure));
        }
        if let (Some(base), Some(swap)) = (self.base_swap, r.swap_gb) {
            if swap - base >= self.swap_grow_gb {
                self.trouble_since = None;
                self.base_swap = Some(swap);
                return Some(GuardAction::UnloadAll(GuardReason::SwapGrew));
            }
        }

        let swapping = self.samples.len() >= 2 && (self.samples.last().unwrap().1 - self.samples[0].1) >= self.swap_out_gb;
        if swapping || r.memory == MemoryLevel::Warning {
            let reason = if swapping { GuardReason::Swapping } else { GuardReason::Pressure };
            let free: Vec<String> = models.iter().filter(|m| !m.busy).map(|m| m.name.clone()).collect();
            if !free.is_empty() {
                return Some(GuardAction::Unload(free, reason));
            }
            // 返事の途中のモデルだけ。少し待っても続くなら止めて降ろす
            let since = *self.trouble_since.get_or_insert(now);
            if now - since >= self.grace_seconds {
                self.trouble_since = None;
                return Some(GuardAction::UnloadAll(reason));
            }
            return None;
        }
        self.trouble_since = None;

        let idle: Vec<String> = models.iter().filter(|m| !m.busy && m.idle_seconds >= self.idle_seconds).map(|m| m.name.clone()).collect();
        if idle.is_empty() { None } else { Some(GuardAction::Unload(idle, GuardReason::Idle)) }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn m(name: &str, busy: bool, idle: f64) -> GuardModel {
        GuardModel { name: name.into(), busy, idle_seconds: idle }
    }

    #[test]
    fn unloads_idle_models() {
        let mut g = MemoryGuard::new(600.0);
        let r = Reading::default();
        assert_eq!(g.check(&r, &[m("a", false, 10.0)], 0.0), None);
        assert_eq!(g.check(&r, &[m("a", false, 700.0), m("b", true, 900.0)], 1.0), Some(GuardAction::Unload(vec!["a".into()], GuardReason::Idle)));
    }

    #[test]
    fn critical_memory_unloads_all() {
        let mut g = MemoryGuard::new(600.0);
        let r = Reading { memory: MemoryLevel::Critical, ..Default::default() };
        assert_eq!(g.check(&r, &[m("a", true, 0.0)], 0.0), Some(GuardAction::UnloadAll(GuardReason::Pressure)));
    }

    #[test]
    fn swapping_waits_for_busy_models() {
        let mut g = MemoryGuard::new(600.0);
        let mk = |out: f64| Reading { swapped_out_gb: Some(out), swap_gb: Some(0.0), ..Default::default() };
        assert_eq!(g.check(&mk(0.0), &[m("a", true, 0.0)], 0.0), None);
        assert_eq!(g.check(&mk(0.1), &[m("a", true, 0.0)], 1.0), None);
        assert_eq!(g.check(&mk(0.2), &[m("a", true, 0.0)], 2.0), None);
        // 窓の中で書き出し続け、書き出しが始まってから 15 秒たったら止めて降ろす（t=1 から数えて t=16）
        let mut out = 0.2;
        let mut last = None;
        for t in 3..=16 {
            out += 0.1;
            last = g.check(&mk(out), &[m("a", true, 0.0)], t as f64);
        }
        assert_eq!(last, Some(GuardAction::UnloadAll(GuardReason::Swapping)));
    }

    #[test]
    fn swap_growth_since_load() {
        let mut g = MemoryGuard::new(600.0);
        let r0 = Reading { swap_gb: Some(1.0), ..Default::default() };
        assert_eq!(g.check(&r0, &[m("a", false, 0.0)], 0.0), None);
        let r1 = Reading { swap_gb: Some(2.1), ..Default::default() };
        assert_eq!(g.check(&r1, &[m("a", false, 0.0)], 1.0), Some(GuardAction::UnloadAll(GuardReason::SwapGrew)));
    }
}
