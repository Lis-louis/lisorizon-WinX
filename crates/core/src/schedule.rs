//! 決まった時刻に AI に頼む（定期実行）。アプリが動いているあいだだけ動く

use crate::conversation::ConversationMode;
use chrono::{DateTime, Datelike, Local, NaiveDate, NaiveTime, TimeZone};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

/// 時刻を過ぎてから、この分までなら動かす（PC が眠っていた・アプリを開いたのが少し遅れたとき）
pub const GRACE_MINUTES: i64 = 60;

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Schedule {
    pub id: Uuid,
    pub name: String,
    /// AI への頼み
    pub prompt: String,
    /// 時刻（"07:30"）
    pub time: String,
    /// 曜日（0 が月曜、6 が日曜）。空なら毎日
    #[serde(default)]
    pub days: Vec<u8>,
    #[serde(default)]
    pub mode: ConversationMode,
    /// 作業モードの作業フォルダ
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub workspace: Option<String>,
    /// 入れるプロジェクト
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub project: Option<Uuid>,
    #[serde(default = "yes")]
    pub enabled: bool,
}
fn yes() -> bool {
    true
}

impl Schedule {
    pub fn at(&self) -> Option<NaiveTime> {
        NaiveTime::parse_from_str(self.time.trim(), "%H:%M").ok()
    }

    /// いま動かすときか。last は前に動かした日
    pub fn due(&self, now: DateTime<Local>, last: Option<NaiveDate>) -> bool {
        if !self.enabled || self.prompt.trim().is_empty() {
            return false;
        }
        let Some(t) = self.at() else { return false };
        let today = now.date_naive();
        if last == Some(today) {
            return false;
        }
        let wd = now.weekday().num_days_from_monday() as u8;
        if !self.days.is_empty() && !self.days.contains(&wd) {
            return false;
        }
        let Some(start) = Local.from_local_datetime(&today.and_time(t)).earliest() else { return false };
        now >= start && now < start + chrono::Duration::minutes(GRACE_MINUTES)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn s(time: &str, days: Vec<u8>) -> Schedule {
        Schedule { id: Uuid::new_v4(), name: "n".into(), prompt: "p".into(), time: time.into(), days, mode: ConversationMode::Chat, workspace: None, project: None, enabled: true }
    }

    #[test]
    fn due_once_a_day_in_the_window() {
        // 2026-12-10 は木曜（3）
        let at = |h, m| Local.with_ymd_and_hms(2026, 12, 10, h, m, 0).unwrap();
        let x = s("07:30", vec![]);
        assert!(!x.due(at(7, 29), None));
        assert!(x.due(at(7, 30), None));
        assert!(x.due(at(8, 29), None));
        assert!(!x.due(at(8, 31), None));
        assert!(!x.due(at(7, 45), Some(at(7, 30).date_naive())));
        assert!(s("07:30", vec![3]).due(at(7, 40), None));
        assert!(!s("07:30", vec![0, 1]).due(at(7, 40), None));
        assert!(!s("7時", vec![]).due(at(7, 40), None));
    }
}
