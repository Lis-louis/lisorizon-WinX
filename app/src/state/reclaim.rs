//! メモリを空ける：使っていないプログラムを閉じる（何を閉じてよいかの決まりは lisorizon-core の memory_reclaim、
//! Windows から読むことと閉じることは lisorizon-procs）

use super::App;
use lisorizon_core::lang::say;
use lisorizon_core::memory_reclaim::{self, Candidate, Kind, Process, Rule};
use lisorizon_engine::sensors::SensorReader;
use serde_json::{json, Value};
use std::collections::{HashMap, HashSet};
use std::path::Path;
use std::sync::Arc;
use std::time::{Duration, Instant};

/// 画面と API に渡す形
pub(super) fn candidate_json(c: &Candidate) -> Value {
    let kind = match c.kind {
        Kind::Registered(_) => "registered",
        Kind::IdleApp => "idleApp",
        Kind::App => "app",
    };
    json!({"pid": c.pid, "name": c.name, "gb": (c.gb * 10.0).round() / 10.0, "kind": kind, "idleMinutes": c.idle_seconds.map(|s| (s / 60.0) as i64)})
}

fn available_gb() -> f64 {
    SensorReader::new().read().available_gb.unwrap_or(0.0)
}

fn round1(x: f64) -> f64 {
    (x * 10.0).round() / 10.0
}

/// 裏で働いているもの：音を出しているもの ＋ 1 秒のあいだに CPU を 1 つの 20% 以上使ったもの
async fn working_pids() -> HashSet<u32> {
    let times = || -> HashMap<u32, f64> {
        lisorizon_procs::list().into_iter().filter(|p| p.owned_by_user).filter_map(|p| lisorizon_procs::cpu_seconds(p.pid).map(|t| (p.pid, t))).collect()
    };
    let (before, start) = (times(), Instant::now());
    tokio::time::sleep(Duration::from_secs(1)).await;
    let (after, took) = (times(), start.elapsed().as_secs_f64().max(0.5));
    let busy = after.into_iter().filter(|(pid, t)| before.get(pid).is_some_and(|b| (t - b) / took >= 0.2)).map(|(pid, _)| pid);
    busy.chain(lisorizon_procs::playing_pids()).collect()
}

impl App {
    /// いま動いているものの様子（前に出ているか・使っていない時間を足す）
    fn reclaim_snapshot(&self, working: &HashSet<u32>) -> (Vec<Process>, HashMap<String, u32>) {
        let (settings, active) = {
            let ui = self.ui.lock();
            (ui.config.memory.normalized(), ui.app_active_at.clone())
        };
        let front = lisorizon_procs::foreground_pid();
        let now = Instant::now();
        let list = lisorizon_procs::list()
            .into_iter()
            .map(|p| {
                let frontmost = Some(p.pid) == front;
                // 前に出たのを見ていなければ、lisorizon を始めたときから使っていないとみなす
                let idle = p.has_window.then(|| if frontmost { 0.0 } else { now.duration_since(*active.get(&p.pid).unwrap_or(&self.launched)).as_secs_f64() });
                let display = p.has_window.then(|| Path::new(&p.name).file_stem().and_then(|s| s.to_str()).unwrap_or(&p.name).to_string());
                Process {
                    pid: p.pid,
                    parent: p.parent,
                    name: p.name,
                    path: p.path,
                    arguments: None,
                    app_id: None,
                    display_name: display,
                    owned_by_user: p.owned_by_user,
                    footprint_gb: p.footprint_gb,
                    is_app: p.has_window,
                    is_frontmost: frontmost,
                    idle_seconds: idle,
                    is_working: working.contains(&p.pid),
                }
            })
            .collect();
        let files = settings
            .registered
            .iter()
            .filter_map(|r| r.pid_file.as_deref().filter(|f| !f.is_empty()))
            .filter_map(|f| lisorizon_procs::pid_from_file(f).map(|pid| (f.to_string(), pid)))
            .collect();
        (list, files)
    }

    /// working：裏で働いているもの（調べるのに 1 秒かかるので、自動で閉じるときだけ渡す）
    fn reclaim_list(&self, working: &HashSet<u32>) -> (Vec<Process>, Vec<Candidate>) {
        let (list, files) = self.reclaim_snapshot(working);
        let settings = self.ui.lock().config.memory.clone();
        let candidates = memory_reclaim::candidates(&list, &settings, std::process::id(), &files);
        (list, candidates)
    }

    pub fn refresh_reclaim(&self) {
        let (_, candidates) = self.reclaim_list(&lisorizon_procs::playing_pids().into_iter().collect());
        self.ui.lock().reclaim_candidates = candidates;
    }

    /// need_gb だけ空くまで閉じる（None なら登録したものを全部）。閉じたものと、実際に空いた GB を返す
    pub async fn reclaim_memory(self: &Arc<Self>, need_gb: Option<f64>, only_registered: bool, why: &str) -> (Vec<Candidate>, f64) {
        let skip: HashSet<u32> = {
            let mut ui = self.ui.lock();
            ui.reclaim_asked.retain(|_, at| at.elapsed() < Duration::from_secs(600));
            ui.reclaim_asked.keys().copied().collect()
        };
        let working = if only_registered { HashSet::new() } else { working_pids().await };
        let (list, candidates) = self.reclaim_list(&working);
        let settings = {
            let mut ui = self.ui.lock();
            ui.reclaim_candidates = candidates.clone();
            ui.config.memory.clone()
        };
        let plan = memory_reclaim::plan(&candidates, need_gb, &settings, only_registered, &skip);
        if plan.is_empty() {
            return (vec![], 0.0);
        }
        let before = available_gb();
        let path_of = |pid: u32| list.iter().find(|p| p.pid == pid).map(|p| p.path.clone()).unwrap_or_default();
        let closed: Vec<Candidate> = plan.into_iter().filter(|c| self.close(c, &path_of(c.pid))).collect();
        if closed.is_empty() {
            return (vec![], 0.0);
        }
        // 閉じたプログラムのメモリが戻るのを待つ（最大 10 秒）
        let expect: f64 = closed.iter().map(|c| c.gb).sum();
        let target = before + expect.min(need_gb.unwrap_or(expect)) * 0.8;
        for _ in 0..20 {
            tokio::time::sleep(Duration::from_millis(500)).await;
            if available_gb() >= target {
                break;
            }
        }
        let freed = (available_gb() - before).max(0.0);
        let names: Vec<String> = closed.iter().map(|c| format!("{}（{:.1} GB）", c.name, c.gb)).collect();
        self.record(&say(&format!("{} を閉じた（{why}）", names.join("、")), &format!("Closed {} ({why})", names.join(", "))));
        self.notify_reclaim(&closed.iter().map(|c| c.name.clone()).collect::<Vec<_>>(), why);
        self.refresh_reclaim();
        (closed, freed)
    }

    /// 閉じるよう頼む。閉じてよいかを、閉じる直前にもう一度確かめる（番号が別のプログラムに使い回されていないか）
    fn close(self: &Arc<Self>, c: &Candidate, path: &str) -> bool {
        if path.is_empty() || c.pid == std::process::id() || !lisorizon_procs::path(c.pid).is_some_and(|p| p.eq_ignore_ascii_case(path)) {
            return false;
        }
        self.ui.lock().reclaim_asked.insert(c.pid, Instant::now());
        match c.kind {
            Kind::Registered(_) => {
                // 窓があれば閉じるよう頼み、8 秒たっても動いていれば強制終了する（閉じてよい一覧に登録したものだけ）
                let asked = lisorizon_procs::ask_to_close(c.pid);
                let (pid, path) = (c.pid, path.to_string());
                tauri::async_runtime::spawn(async move {
                    if asked {
                        tokio::time::sleep(Duration::from_secs(8)).await;
                    }
                    if lisorizon_procs::is_running(pid, &path) {
                        lisorizon_procs::terminate(pid);
                    }
                });
                true
            }
            // アプリにはふつうの終了を頼む（保存していない書類があれば、アプリがたずねる）
            Kind::IdleApp | Kind::App => lisorizon_procs::ask_to_close(c.pid),
        }
    }

    /// 画面の「閉じる」
    pub fn close_by_hand(self: &Arc<Self>, pid: u32) {
        // 画面に出したあとで、守るものに変わっていないか確かめる
        let (list, candidates) = self.reclaim_list(&lisorizon_procs::playing_pids().into_iter().collect());
        let Some(c) = candidates.into_iter().find(|c| c.pid == pid) else { return };
        let path = list.iter().find(|p| p.pid == pid).map(|p| p.path.clone()).unwrap_or_default();
        if !self.close(&c, &path) {
            return;
        }
        self.record(&say(&format!("{} を閉じた（{:.1} GB・画面から）", c.name, c.gb), &format!("Closed {} ({:.1} GB, by hand)", c.name, c.gb)));
        let app = self.clone();
        tauri::async_runtime::spawn(async move {
            tokio::time::sleep(Duration::from_secs(2)).await;
            app.refresh_reclaim();
        });
    }

    /// 閉じてよい一覧に入れる（実行ファイルの場所で見分ける）
    pub fn allow_closing(self: &Arc<Self>, pid: u32) {
        let (list, candidates) = self.reclaim_list(&lisorizon_procs::playing_pids().into_iter().collect());
        let (Some(p), Some(c)) = (list.iter().find(|p| p.pid == pid), candidates.iter().find(|c| c.pid == pid)) else { return };
        let rule = Rule { name: c.name.clone(), process: Some(p.path.clone()), ..Default::default() };
        let mut config = self.ui.lock().config.clone();
        if !config.memory.registered.contains(&rule) {
            config.memory.registered.push(rule);
            self.set_config(config);
        }
        self.refresh_reclaim();
    }

    /// 閉じない一覧に入れる（実行ファイルの名前）
    pub fn never_close(self: &Arc<Self>, pid: u32) {
        let (list, _) = self.reclaim_list(&lisorizon_procs::playing_pids().into_iter().collect());
        let Some(p) = list.iter().find(|p| p.pid == pid) else { return };
        let mut config = self.ui.lock().config.clone();
        if !config.memory.protected.contains(&p.name) {
            config.memory.protected.push(p.name.clone());
            self.set_config(config);
        }
        self.refresh_reclaim();
    }

    /// モデルの読み込みで足りないとき（足りない GB → 空いた GB。閉じなければ 0）
    pub async fn auto_reclaim(self: &Arc<Self>, short_gb: f64) -> f64 {
        if !self.ui.lock().config.memory.auto_reclaim {
            return 0.0;
        }
        let (closed, freed) = self.reclaim_memory(Some(short_gb), false, &say("モデルを読み込むため", "to load a model")).await;
        if closed.is_empty() {
            0.0
        } else {
            freed.max(0.01)
        }
    }

    pub fn memory_json(&self) -> Value {
        let (_, candidates) = self.reclaim_list(&lisorizon_procs::playing_pids().into_iter().collect());
        let (auto, log) = {
            let mut ui = self.ui.lock();
            ui.reclaim_candidates = candidates.clone();
            (ui.config.memory.auto_reclaim, ui.reclaim_log.iter().take(20).cloned().collect::<Vec<_>>())
        };
        let registered: Vec<Value> = candidates.iter().filter(|c| c.is_registered()).map(|c| json!({"name": c.name, "pid": c.pid, "gb": round1(c.gb)})).collect();
        json!({"available_gb": round1(available_gb()), "auto_reclaim": auto, "registered": registered, "recent": log})
    }

    /// API の頼み：登録したものだけ閉じる
    pub async fn api_reclaim(self: &Arc<Self>, need_gb: Option<f64>) -> Value {
        let (closed, freed) = self.reclaim_memory(need_gb, true, &say("API で頼まれた", "requested through the API")).await;
        let closed: Vec<Value> = closed.iter().map(|c| json!({"name": c.name, "pid": c.pid, "gb": round1(c.gb)})).collect();
        json!({"closed": closed, "freed_gb": round1(freed), "available_gb": round1(available_gb())})
    }

    fn record(&self, line: &str) {
        let stamp = chrono::Local::now().format("%-m/%-d %H:%M");
        let mut ui = self.ui.lock();
        ui.reclaim_log.insert(0, format!("{stamp} {line}"));
        ui.reclaim_log.truncate(50);
    }

    fn notify_reclaim(&self, names: &[String], why: &str) {
        use tauri_plugin_notification::NotificationExt;
        let _ = self
            .handle
            .notification()
            .builder()
            .title(say("メモリを空けました", "Freed memory"))
            .body(say(&format!("{} を閉じました（{why}）。", names.join("、")), &format!("Closed {} ({why}).", names.join(", "))))
            .show();
    }
}
