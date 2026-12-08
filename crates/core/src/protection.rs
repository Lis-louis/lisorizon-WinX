//! 保護の決まり。測定から、AI をどの速さで動かすかを決める。
//! 時計も測定も外から渡すので、そのままテストできる。

use serde::{Deserialize, Serialize};

/// Windows が知らせる熱の段階（CPU が熱で速さを落としている度合いから決める）
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize, Default)]
#[serde(rename_all = "lowercase")]
pub enum ThermalLevel {
    #[default]
    Nominal,
    Fair,
    Serious,
    Critical,
}

/// メモリの足りなさ
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize, Default)]
#[serde(rename_all = "lowercase")]
pub enum MemoryLevel {
    #[default]
    Normal,
    Warning,
    Critical,
}

/// 1 回の測定。読めなかった値は None（前の値で代用しない）。
#[derive(Clone, Debug, PartialEq, Default)]
pub struct Reading {
    /// いちばん熱いところの温度（℃）
    pub chip_c: Option<f64>,
    pub thermal: ThermalLevel,
    pub memory: MemoryLevel,
    /// スワップ（ページファイル）の量（GB）。Windows ではアプリを始めてから増えた分
    pub swap_gb: Option<f64>,
    pub on_battery: bool,
    pub battery_percent: Option<i32>,
    /// いま空いているメモリ（GB）
    pub available_gb: Option<f64>,
    /// 起動してからスワップへ書き出した合計（GB）。増え方で「いまスワップしている」を見る
    pub swapped_out_gb: Option<f64>,
}

/// 止めている理由（言葉は画面側で日本語・英語にする）
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum HaltReason {
    ChipHot,
    SystemHot,
    Swap,
    Memory,
    Battery,
    CoolingDown,
    SensorLost,
}

impl HaltReason {
    pub fn code(&self) -> &'static str {
        match self {
            HaltReason::ChipHot => "chip_hot",
            HaltReason::SystemHot => "system_hot",
            HaltReason::Swap => "swap",
            HaltReason::Memory => "memory",
            HaltReason::Battery => "battery",
            HaltReason::CoolingDown => "cooling_down",
            HaltReason::SensorLost => "sensor_lost",
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct Decision {
    /// 動いてよい割合（停止中は 0）
    pub duty: f64,
    pub reasons: Vec<HaltReason>,
}

impl Decision {
    pub fn new(duty: f64) -> Self {
        Decision { duty, reasons: vec![] }
    }
    pub fn halted(reasons: Vec<HaltReason>) -> Self {
        Decision { duty: 0.0, reasons }
    }
    pub fn is_halted(&self) -> bool {
        !self.reasons.is_empty()
    }
}

/// 保護の設定。どんな値を入れても `clamped` が最低限の保護を残す。
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct ProtectionSettings {
    /// この温度から遅くし始める（℃）
    pub start_c: f64,
    /// この温度で一番遅くする（℃）
    pub slowest_c: f64,
    /// この温度で一時停止する（℃）
    pub halt_c: f64,
    /// 停止後、この温度を下回るまで再開しない（℃）
    pub resume_c: f64,
    /// 一番遅いときの速さ（0〜1）
    pub min_duty: f64,
    /// 1 回の測定で上げてよい速さ（下げるのはすぐ）
    pub max_rise: f64,
    /// スワップがこの量に達したら一時停止する（GB）
    pub swap_halt_gb: f64,
    /// 停止の原因が消えてから再開するまで待つ秒数
    pub cooldown_seconds: f64,
    /// 電池で動くとき、残りがこれ未満なら一時停止する（%）
    pub battery_floor_percent: i32,
}

// Windows の PC はファンで冷やしながら高い温度で動くことが多い（CPU は 100℃ 前後まで自分で速さを保つ）ので、
// 止める温度は高めにしてある。それでも CPU が自分で決めた上限を超えないよう、CPU は自分で遅くする。
// 止まったあとは、止める温度より 7℃ 下がって、少し待てば再開する（長く止まりっぱなしにしない）
impl ProtectionSettings {
    pub const GENTLE: ProtectionSettings = ProtectionSettings {
        start_c: 88.0, slowest_c: 100.0, halt_c: 103.0, resume_c: 96.0, min_duty: 0.2, max_rise: 0.03,
        swap_halt_gb: 2.0, cooldown_seconds: 60.0, battery_floor_percent: 30,
    };
    pub const BALANCED: ProtectionSettings = ProtectionSettings {
        start_c: 95.0, slowest_c: 105.0, halt_c: 110.0, resume_c: 103.0, min_duty: 0.2, max_rise: 0.03,
        swap_halt_gb: 4.0, cooldown_seconds: 60.0, battery_floor_percent: 20,
    };
    /// 利用者が変えられる一番ゆるい値
    pub const LOOSEST: ProtectionSettings = ProtectionSettings {
        start_c: 106.0, slowest_c: 114.0, halt_c: 116.0, resume_c: 109.0, min_duty: 0.5, max_rise: 0.1,
        swap_halt_gb: 4.0, cooldown_seconds: 30.0, battery_floor_percent: 10,
    };

    /// 安全な範囲に直した値。数でない値（NaN など）は標準に戻す。
    pub fn clamped(&self) -> ProtectionSettings {
        let base = Self::BALANCED;
        let max = Self::LOOSEST;
        fn fit(v: f64, lo: f64, hi: f64, fallback: f64) -> f64 {
            if v.is_finite() { v.max(lo).min(hi) } else { fallback }
        }
        let mut s = *self;
        s.halt_c = fit(self.halt_c, 60.0, max.halt_c, base.halt_c);
        s.slowest_c = fit(self.slowest_c, 50.0, max.slowest_c, base.slowest_c).min(s.halt_c - 1.0);
        s.start_c = fit(self.start_c, 40.0, max.start_c, base.start_c).min(s.slowest_c - 1.0);
        s.resume_c = fit(self.resume_c, 40.0, max.resume_c, base.resume_c).min(s.halt_c - 5.0);
        s.min_duty = fit(self.min_duty, 0.05, max.min_duty, base.min_duty);
        s.max_rise = fit(self.max_rise, 0.005, max.max_rise, base.max_rise);
        s.swap_halt_gb = fit(self.swap_halt_gb, 0.5, max.swap_halt_gb, base.swap_halt_gb);
        s.cooldown_seconds = fit(self.cooldown_seconds, max.cooldown_seconds, 3600.0, base.cooldown_seconds);
        s.battery_floor_percent = self.battery_floor_percent.max(max.battery_floor_percent).min(90);
        s
    }
}

/// 測定から、AI をどの速さで動かすかを決める。
#[derive(Clone, Debug)]
pub struct ProtectionEngine {
    settings: ProtectionSettings,
    duty: f64,
    heat_latched: bool,
    was_halted: bool,
    cleared_at: Option<f64>,
}

impl ProtectionEngine {
    pub fn new(settings: ProtectionSettings) -> Self {
        ProtectionEngine { settings: settings.clamped(), duty: 1.0, heat_latched: false, was_halted: false, cleared_at: None }
    }

    pub fn settings(&self) -> ProtectionSettings {
        self.settings
    }
    pub fn set_settings(&mut self, s: ProtectionSettings) {
        self.settings = s.clamped();
    }

    /// 温度から目標の速さを出す。温度が読めなければ熱の段階で決める。
    pub fn target(r: &Reading, s: &ProtectionSettings) -> f64 {
        let mut result = 1.0;
        match r.chip_c {
            Some(chip) if chip.is_finite() => {
                if chip > s.start_c {
                    let ratio = ((chip - s.start_c) / (s.slowest_c - s.start_c)).min(1.0);
                    result = 1.0 - ratio * (1.0 - s.min_duty);
                }
            }
            // 温度が読めないときは、全速にしない
            _ => result = if r.thermal == ThermalLevel::Nominal { 0.5 } else { 0.3 },
        }
        // メモリが少し足りないときは、温度にかかわらず半分まで
        if r.memory == MemoryLevel::Warning {
            result = result.min(0.5);
        }
        s.min_duty.max(result)
    }

    /// `now` は増え続ける秒（時計合わせの影響を受けないもの）
    pub fn update(&mut self, r: &Reading, now: f64) -> Decision {
        let s = self.settings;
        let mut reasons = vec![];
        if let Some(chip) = r.chip_c {
            if chip >= s.halt_c {
                reasons.push(HaltReason::ChipHot);
            }
        }
        if r.thermal >= ThermalLevel::Serious {
            reasons.push(HaltReason::SystemHot);
        }
        if let Some(swap) = r.swap_gb {
            if swap >= s.swap_halt_gb {
                reasons.push(HaltReason::Swap);
            }
        }
        if r.memory == MemoryLevel::Critical {
            reasons.push(HaltReason::Memory);
        }
        if r.on_battery {
            if let Some(p) = r.battery_percent {
                if p < s.battery_floor_percent {
                    reasons.push(HaltReason::Battery);
                }
            }
        }

        if reasons.contains(&HaltReason::ChipHot) || reasons.contains(&HaltReason::SystemHot) {
            self.heat_latched = true;
        }
        if self.heat_latched {
            // 温度が読めなくなったら、古い熱い値で止め続けず熱の段階で見る
            let cool = match r.chip_c {
                Some(c) => c < s.resume_c,
                None => r.thermal == ThermalLevel::Nominal,
            };
            if cool && r.thermal < ThermalLevel::Serious {
                self.heat_latched = false;
            } else if reasons.is_empty() {
                reasons.push(HaltReason::CoolingDown);
            }
        }

        if reasons.is_empty() && self.was_halted {
            let cleared = *self.cleared_at.get_or_insert(now);
            if now - cleared < s.cooldown_seconds {
                reasons = vec![HaltReason::CoolingDown];
            }
        } else if !reasons.is_empty() {
            self.cleared_at = None;
        }

        if !reasons.is_empty() {
            self.was_halted = true;
            self.duty = s.min_duty; // 再開は一番遅い速さから
            return Decision::halted(reasons);
        }
        self.was_halted = false;
        self.cleared_at = None;
        let target = Self::target(r, &s);
        self.duty = if target <= self.duty { target } else { target.min(self.duty + s.max_rise) };
        Decision::new(self.duty)
    }
}

/// 計算にかかった時間から、次の計算までに休む時間を出す。
pub fn rest_seconds(work: f64, duty: f64) -> f64 {
    if work <= 0.0 || duty >= 1.0 {
        return 0.0;
    }
    work * (1.0 / duty.max(0.01) - 1.0)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cool() -> Reading {
        Reading { chip_c: Some(50.0), ..Default::default() }
    }

    #[test]
    fn full_speed_when_cool() {
        let mut e = ProtectionEngine::new(ProtectionSettings::BALANCED);
        let d = e.update(&cool(), 0.0);
        assert!(!d.is_halted());
        assert_eq!(d.duty, 1.0);
    }

    #[test]
    fn slows_between_start_and_slowest() {
        let s = ProtectionSettings::BALANCED;
        // 95℃ と 105℃ のまん中
        let r = Reading { chip_c: Some(100.0), ..Default::default() };
        let t = ProtectionEngine::target(&r, &s);
        assert!((t - 0.6).abs() < 1e-9, "{t}");
    }

    #[test]
    fn halts_when_hot_and_waits_to_resume() {
        let mut e = ProtectionEngine::new(ProtectionSettings::BALANCED);
        let hot = Reading { chip_c: Some(112.0), ..Default::default() };
        assert_eq!(e.update(&hot, 0.0).reasons, vec![HaltReason::ChipHot]);
        // 冷めきっていない
        // 再開する温度（103℃）より高い
        let warm = Reading { chip_c: Some(106.0), ..Default::default() };
        assert_eq!(e.update(&warm, 1.0).reasons, vec![HaltReason::CoolingDown]);
        // 冷めても少し待つ
        assert_eq!(e.update(&cool(), 2.0).reasons, vec![HaltReason::CoolingDown]);
        assert_eq!(e.update(&cool(), 40.0).reasons, vec![HaltReason::CoolingDown]);
        let d = e.update(&cool(), 200.0);
        assert!(!d.is_halted());
        // 一番遅い速さから少しずつ上げる
        assert!((d.duty - 0.23).abs() < 1e-9, "{}", d.duty);
    }

    #[test]
    fn unknown_temperature_never_full_speed() {
        let mut e = ProtectionEngine::new(ProtectionSettings::BALANCED);
        let d = e.update(&Reading::default(), 0.0);
        assert_eq!(d.duty, 0.5);
    }

    #[test]
    fn swap_memory_battery_halt() {
        let mut e = ProtectionEngine::new(ProtectionSettings::BALANCED);
        let r = Reading { chip_c: Some(40.0), swap_gb: Some(5.0), memory: MemoryLevel::Critical, on_battery: true, battery_percent: Some(10), ..Default::default() };
        let d = e.update(&r, 0.0);
        assert_eq!(d.reasons, vec![HaltReason::Swap, HaltReason::Memory, HaltReason::Battery]);
    }

    #[test]
    fn clamped_keeps_minimum_protection() {
        let s = ProtectionSettings { halt_c: 150.0, slowest_c: f64::NAN, start_c: 200.0, resume_c: 120.0, min_duty: 1.0, max_rise: 5.0,
            swap_halt_gb: 100.0, cooldown_seconds: 0.0, battery_floor_percent: 0 }.clamped();
        assert_eq!(s.halt_c, 116.0);
        assert_eq!(s.slowest_c, 105.0);
        assert_eq!(s.start_c, 104.0);
        assert_eq!(s.resume_c, 109.0);
        assert_eq!(s.min_duty, 0.5);
        assert_eq!(s.max_rise, 0.1);
        assert_eq!(s.swap_halt_gb, 4.0);
        assert_eq!(s.cooldown_seconds, 30.0);
        assert_eq!(s.battery_floor_percent, 10);
    }

    #[test]
    fn rest_follows_duty() {
        assert_eq!(rest_seconds(0.1, 1.0), 0.0);
        assert!((rest_seconds(0.1, 0.5) - 0.1).abs() < 1e-9);
        assert!((rest_seconds(0.1, 0.2) - 0.4).abs() < 1e-9);
    }
}
