//! アプリの様子（Mac 版の AppState と同じ働き）。画面には snapshot と会話の知らせを送る

use crate::login;
use async_trait::async_trait;
use lisorizon_core::access::APIKey;
use lisorizon_core::agent::{AgentEvent, AgentHost, AgentRunner, AgentStatus, ApprovalDecision, ApprovalRequest, ToolContext};
use lisorizon_core::checkpoint;
use lisorizon_core::config::{self, paths, AppConfig};
use lisorizon_core::context::TaskKind;
use lisorizon_core::conversation::{attachments, Attachment, Conversation, ConversationHeader, ConversationMode, ConversationStore, MemoryItem, MemoryStore, StoredMessage};
use lisorizon_core::error::APIError;
use lisorizon_core::governor::{uptime, Governor, GovernorPacer, Pacer};
use lisorizon_core::lang::say;
use lisorizon_core::memory_guard::{GuardAction, GuardModel, GuardReason, MemoryGuard};
use lisorizon_core::memory_reclaim;
use lisorizon_core::model_log::{ModelLog, UnloadReason};
use lisorizon_core::protection::{Decision, HaltReason, Reading};
use lisorizon_core::scheduling::{self as sched, Priority};
use lisorizon_core::tools::{self, mcp::MCPHub};
use lisorizon_core::updates::{self, Release};
use lisorizon_engine::embedder::Embedders;
use lisorizon_engine::local::LocalModelClient;
use lisorizon_engine::media::{bundled_helper, MediaMaker};
use lisorizon_engine::models::{self, Downloader, ModelInfo};
use lisorizon_engine::sensors::SensorReader;
use lisorizon_engine::server::{APIServer, ServerContext};
use lisorizon_engine::{LoadedModel, ModelPool, Policy};
use parking_lot::Mutex;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};
use tauri::{AppHandle, Emitter, Manager};
use tokio::sync::{oneshot, Notify};
use uuid::Uuid;

pub const VERSION: &str = env!("CARGO_PKG_VERSION");

/// 終わったあとに入れるインストーラー（インストーラー、アプリ、開き直すならその引数）
pub static UPDATE_ON_EXIT: Mutex<Option<(PathBuf, PathBuf, Option<&'static [&'static str]>)>> = Mutex::new(None);
/// PC のメモリのこの割合以上を使うモデルは、1 つだけ動かす（最低限の保護。設定では変えない）
pub const LARGE_SHARE: f64 = 0.4;

/// API が画面の処理を待たずに読むための写し
#[derive(Default)]
struct Shared {
    keys: Vec<APIKey>,
    required: bool,
    auto_load: bool,
    vision: HashMap<String, bool>,
    download: Value,
    /// モデルのフォルダ
    folder: PathBuf,
}

/// 小さな覚え書き（前に確かめた時刻・知らせた版）
#[derive(Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
struct Memo {
    last_update_check: i64,
    notified_version: String,
    /// 取ってきた新しい版。終了せずに PC を切っても、次の起動で忘れずに入れる
    pending_update: Option<Release>,
    /// サインイン時の起動で入れてみた版（失敗しても、起動のたびにくり返さない）
    tried_version: String,
    /// 終了するときに入れ始めた版と時刻。次の起動でまだ古い版なら、失敗を知らせる
    attempted_version: String,
    attempted_at: i64,
    /// CLI を入れられなかったと画面で知らせた版（同じ版では一度だけ）
    cli_error_version: String,
    /// 定期実行を前に動かした日（id → "YYYY-MM-DD"）
    schedule_runs: HashMap<String, String>,
}

impl Memo {
    fn file() -> PathBuf {
        paths::home().join("app-state.json")
    }
    fn load() -> Memo {
        std::fs::read(Self::file()).ok().and_then(|d| serde_json::from_slice(&d).ok()).unwrap_or_default()
    }
    fn save(&self) {
        if let Ok(d) = serde_json::to_vec(self) {
            let _ = paths::write_private(&d, &Self::file());
        }
    }
}

/// 画面に見せる様子
pub struct Ui {
    pub config: AppConfig,
    pub keys: Vec<APIKey>,
    pub models: Vec<ModelInfo>,
    pub loaded: Vec<LoadedModel>,
    pub chat_model: Option<String>,
    pub loading_name: Option<String>,
    pub speed: Option<f64>,
    pub error: Option<String>,
    pub decision: Decision,
    pub reading: Reading,
    pub server_on: bool,
    pub new_key: Option<(String, String)>,
    pub waiting: usize,
    pub limits: Option<(u32, u32)>,
    pub conversations: Vec<ConversationHeader>,
    pub current: Conversation,
    pub query: String,
    pub generating: bool,
    pub status: AgentStatus,
    pub usage: Option<(u32, u32)>,
    pub attachments: Vec<Attachment>,
    pub memory_items: Vec<MemoryItem>,
    pub mcp_problems: HashMap<String, String>,
    /// 見つかったスキル（利用者のものと、いまの作業フォルダのもの）
    pub skills: Vec<lisorizon_core::skills::Skill>,
    /// いまの会話で、ファイルの変更の控えがある頼み（発言の id）
    pub checkpoints: Vec<Uuid>,
    /// 左の欄で選んでいるプロジェクト（None はすべての会話）
    pub project: Option<Uuid>,
    pub update: Option<Release>,
    pub checking_update: bool,
    /// 取ってきて確かめた、新しい版のインストーラー
    pub update_ready: Option<PathBuf>,
    pub update_downloading: bool,
    pub settings_tab: String,
    // 画像・動画をつくる（state/create.rs）
    pub making: Option<create::Making>,
    pub items: Vec<create::Item>,
    pub create_error: Option<String>,
    // 資料（state/library.rs）
    pub library: lisorizon_core::library::Summary,
    pub library_progress: Option<(usize, usize)>,
    pub library_problem: Option<String>,
    pub training: training::Desk,
    allowed: HashMap<Uuid, HashSet<String>>,
    swap_halt_since: Option<Instant>,
    /// 保護で止まり始めた時刻と理由（記録に残すため）
    halted: Option<(Instant, Vec<HaltReason>)>,
    guard: MemoryGuard,
    closing: bool,
    switching: bool,
    // メモリを空ける（state/reclaim.rs）
    /// 画面に出す、いま閉じられるもの
    reclaim_candidates: Vec<memory_reclaim::Candidate>,
    /// 閉じたものの記録（新しい順）
    reclaim_log: Vec<String>,
    /// アプリが最後に前に出た時刻
    app_active_at: HashMap<u32, Instant>,
    /// 閉じるよう頼んだ時刻（閉じなかったものに、すぐ頼み直さない）
    reclaim_asked: HashMap<u32, Instant>,
}

/// 会話の変わり目を画面に送る
#[derive(Clone, Serialize)]
#[serde(tag = "type", rename_all = "camelCase")]
enum ConvEvent {
    Replace { conversation: Conversation },
    Append { id: Uuid, message: StoredMessage },
    Delta { id: Uuid, text: String, thinking: String },
    ToolCalls { id: Uuid, calls: Vec<lisorizon_core::openai::FunctionCall> },
}

pub struct App {
    pub handle: AppHandle,
    pub pool: Arc<ModelPool>,
    pub media: Arc<MediaMaker>,
    make_stop: Mutex<Option<Arc<Notify>>>,
    pub embedders: Arc<Embedders>,
    index: tokio::sync::Mutex<lisorizon_core::library::Library>,
    library_stop: std::sync::atomic::AtomicBool,
    train_stop: Mutex<Option<Arc<Notify>>>,
    /// 学習のメモリの見込みに使うモデルの形（毎回ファイルを読まないように）
    train_shapes: Mutex<HashMap<PathBuf, Option<(u64, u64, u64)>>>,
    pub governor: Arc<Governor>,
    pub store: ConversationStore,
    pub memory: Arc<MemoryStore>,
    pub mcp: Arc<MCPHub>,
    pub downloader: Arc<Downloader>,
    pub hidden: bool,
    pub ui: Mutex<Ui>,
    port_override: Option<u16>,
    shared: Arc<Mutex<Shared>>,
    cli_key: APIKey,
    server: Mutex<Option<APIServer>>,
    cancel: Mutex<Option<Arc<Notify>>>,
    approval: Mutex<Option<(ApprovalRequest, oneshot::Sender<ApprovalDecision>)>>,
    memo: Mutex<Memo>,
    launched: Instant,
    total_gb: f64,
    /// llama.cpp が使える GPU（おすすめのモデルを選ぶため）。起動のあと、別のスレッドで調べる（None はまだ）
    gpus: Mutex<Option<Vec<lisorizon_core::recommend::Gpu>>>,
    config_stamp: Mutex<Option<std::time::SystemTime>>,
    /// 自分を指す弱い参照（モデルの読み込みの決まりから、メモリを空けるときに使う）
    me: Mutex<std::sync::Weak<App>>,
}

pub mod create;
pub mod library;
pub mod training;
mod reclaim;
mod schedule;

fn total_gb() -> f64 {
    SensorReader::new().total_gb()
}

impl App {
    pub fn new(handle: AppHandle, hidden: bool, port_override: Option<u16>) -> Arc<App> {
        let cfg = config::file::load().unwrap_or_default().normalized();
        let _ = config::file::save(&cfg);
        let sensors = SensorReader::new();
        let governor = Governor::new(cfg.protection.level.settings(), move || sensors.read());
        let log = ModelLog::new(paths::model_log());
        log.write(&format!("start version={VERSION} hidden={hidden}"));
        let pool = ModelPool::new(Policy::default(), move |line| log.write(line));
        let memory = Arc::new(MemoryStore::new(paths::memory()));
        let store = ConversationStore::new(paths::conversations());
        let keys = load_keys();
        let index = lisorizon_core::library::Library::open(paths::library());
        let ui = Ui {
            guard: MemoryGuard::new((cfg.models.unload_after_minutes * 60) as f64),
            config: cfg,
            keys,
            models: vec![],
            loaded: vec![],
            chat_model: None,
            loading_name: None,
            speed: None,
            error: None,
            decision: Decision::new(0.0),
            reading: Reading::default(),
            server_on: false,
            new_key: None,
            waiting: 0,
            limits: None,
            conversations: vec![],
            current: Conversation::default(),
            query: String::new(),
            generating: false,
            status: AgentStatus::Idle,
            usage: None,
            attachments: vec![],
            memory_items: memory.items(),
            mcp_problems: HashMap::new(),
            skills: lisorizon_core::skills::scan(None),
            checkpoints: vec![],
            project: None,
            update: None,
            checking_update: false,
            update_ready: None,
            update_downloading: false,
            settings_tab: "general".into(),
            making: None,
            items: create::list_items(&paths::media()),
            create_error: None,
            library: index.summary(),
            library_progress: None,
            library_problem: None,
            training: Default::default(),
            allowed: HashMap::new(),
            swap_halt_since: None,
            halted: None,
            closing: false,
            switching: false,
            reclaim_candidates: vec![],
            reclaim_log: vec![],
            app_active_at: HashMap::new(),
            reclaim_asked: HashMap::new(),
        };
        let shared = Arc::new(Mutex::new(Shared::default()));
        let media = {
            let shared = shared.clone();
            Arc::new(MediaMaker { pool: pool.clone(), helper: bundled_helper(), models: Arc::new(move || shared.lock().folder.clone()) })
        };
        let embedders = Embedders::new(pool.clone());
        let app = Arc::new(App {
            handle,
            pool,
            media,
            make_stop: Mutex::new(None),
            embedders,
            index: tokio::sync::Mutex::new(index),
            library_stop: Default::default(),
            train_stop: Mutex::new(None),
            train_shapes: Default::default(),
            governor,
            store,
            memory,
            mcp: Arc::new(MCPHub::new()),
            downloader: Arc::new(Downloader::default()),
            hidden,
            ui: Mutex::new(ui),
            port_override,
            shared,
            cli_key: cli_key(),
            server: Mutex::new(None),
            cancel: Mutex::new(None),
            approval: Mutex::new(None),
            memo: Mutex::new(Memo::load()),
            launched: Instant::now(),
            total_gb: total_gb(),
            gpus: Mutex::new(None),
            config_stamp: Mutex::new(None),
            me: Mutex::new(std::sync::Weak::new()),
        });
        *app.me.lock() = Arc::downgrade(&app);
        app.share();
        app.apply_policy();
        // GPU を調べるには llama.cpp と Vulkan を始める必要があり、時間がかかったり、ドライバーによっては失敗したりする。
        // 窓が開くのを待たせないよう、別のスレッドで調べる（失敗しても GPU なしとして続ける）
        {
            let app = app.clone();
            std::thread::spawn(move || {
                let found = std::panic::catch_unwind(lisorizon_engine::engine::gpus).unwrap_or_default();
                *app.gpus.lock() = Some(found);
                app.apply_policy();
                app.emit_state();
            });
        }
        app.governor.start();
        app.refresh_training();
        app.refresh();
        app.reload_list();
        *app.config_stamp.lock() = stamp(&paths::config());
        app.apply_startup();
        app
    }

    /// サインイン時の起動と lisorizon コマンド（どちらも初めからオン）を、設定に合わせる。
    /// 自動で入れるのは、インストーラーで入れたアプリだけ（開発中のビルドや試験では、Windows 全体の設定を変えない）
    fn apply_startup(&self) {
        let (login, cli) = {
            let ui = self.ui.lock();
            (ui.config.general.open_at_login, ui.config.cli.install)
        };
        let installed = crate::updater::installed().is_some();
        if !login {
            login::set(false);
        } else if installed || login::is_on() {
            login::set(true); // アプリを動かしたときに場所を直す
        }
        if cli && installed && !paths::is_custom_home() && crate::cli_install::installed().is_none() {
            if let Err(e) = crate::cli_install::install() {
                // memo を放してから ui を取る（ほかでは ui → memo の順に取る）
                let first = {
                    let mut m = self.memo.lock();
                    let first = m.cli_error_version != VERSION;
                    if first {
                        m.cli_error_version = VERSION.into();
                        m.save();
                    }
                    first
                };
                if first {
                    self.ui.lock().error = Some(say(&format!("端末の lisorizon コマンドを入れられませんでした。{e}"), &format!("Couldn't install the lisorizon terminal command. {e}")));
                }
            }
        }
    }

    /// 起動の指定：--serve（API を始める）・--load-model <名前>
    pub async fn launch(self: &Arc<Self>, serve: bool, load_model: Option<String>) {
        let enabled = self.ui.lock().config.api.enabled;
        if serve || enabled {
            self.toggle_server(true, false).await;
        }
        if let Some(name) = load_model {
            self.load(&name).await;
        }
        let app = self.clone();
        tauri::async_runtime::spawn(async move {
            loop {
                app.tick().await;
                tokio::time::sleep(Duration::from_secs(1)).await;
            }
        });
        // 定期実行
        let app = self.clone();
        tauri::async_runtime::spawn(async move {
            loop {
                tokio::time::sleep(Duration::from_secs(20)).await;
                app.check_schedules();
            }
        });
    }

    pub fn port(&self) -> u16 {
        let c = self.ui.lock().config.clone();
        self.port_override_or(&c)
    }
    pub fn port_override_or(&self, c: &AppConfig) -> u16 {
        self.port_override.unwrap_or_else(|| c.port())
    }
    fn budget_gb(&self, c: &AppConfig) -> f64 {
        self.total_gb * c.models.memory_percent as f64 / 100.0
    }
    pub fn fits(&self, m: &ModelInfo) -> bool {
        let c = self.ui.lock().config.clone();
        sched::cost(m.gb) <= self.budget_gb(&c)
    }

    // MARK: 設定

    /// 画面から設定を変えた
    pub fn set_config(self: &Arc<Self>, new: AppConfig) {
        let new = new.normalized();
        let old = {
            let mut ui = self.ui.lock();
            if ui.config == new {
                return;
            }
            std::mem::replace(&mut ui.config, new.clone())
        };
        let _ = config::file::save(&new);
        *self.config_stamp.lock() = stamp(&paths::config());
        self.config_changed(&old, &new);
    }

    fn config_changed(self: &Arc<Self>, old: &AppConfig, new: &AppConfig) {
        if old.general.open_at_login != new.general.open_at_login {
            login::set(new.general.open_at_login);
        }
        if old.protection.level != new.protection.level {
            self.governor.set_settings(new.protection.level.settings());
        }
        if old.models.folder != new.models.folder {
            self.refresh();
        }
        self.ui.lock().guard.idle_seconds = (new.models.unload_after_minutes * 60) as f64;
        if old.models != new.models || old.chat.context_mode != new.chat.context_mode || old.chat.context_tokens != new.chat.context_tokens || old.chat.grow_for_work != new.chat.grow_for_work {
            self.apply_policy();
        }
        self.share();
        self.emit_state();
    }

    /// CLI などが設定のファイルを書きかえたら読み直す
    fn watch_config(self: &Arc<Self>) {
        let now = stamp(&paths::config());
        let changed = {
            let mut s = self.config_stamp.lock();
            let c = now != *s;
            *s = now;
            c
        };
        if !changed {
            return;
        }
        let Some(c) = config::file::load() else { return };
        let c = c.normalized();
        let old = {
            let mut ui = self.ui.lock();
            if ui.config == c {
                return;
            }
            std::mem::replace(&mut ui.config, c.clone())
        };
        self.config_changed(&old, &c);
    }

    fn share(&self) {
        let ui = self.ui.lock();
        let mut s = self.shared.lock();
        s.keys = ui.keys.iter().cloned().chain(std::iter::once(self.cli_key.clone())).collect();
        s.required = ui.config.api.require_key;
        s.auto_load = ui.config.api.auto_load;
        s.folder = ui.config.models.folder.clone().map(PathBuf::from).unwrap_or_else(paths::default_models);
        s.vision = ui.config.models.vision.iter().filter_map(|(k, v)| match v.as_str() {
            "text" => Some((k.clone(), false)),
            "vision" => Some((k.clone(), true)),
            _ => None,
        }).collect();
    }

    fn apply_policy(&self) {
        let c = self.ui.lock().config.clone();
        let shared = self.shared.clone();
        let governor = self.governor.clone();
        let policy = Policy {
            budget_gb: self.budget_gb(&c),
            vision: Arc::new(move |name| shared.lock().vision.get(name).copied()),
            blocker: Arc::new(move || {
                let why = governor.decision().reasons;
                if why.contains(&HaltReason::Swap) || why.contains(&HaltReason::Memory) {
                    Some(say("メモリが足りないため、読み込めません。", "Memory is low, so the model was not loaded."))
                } else {
                    None
                }
            }),
            available: Arc::new(|| SensorReader::new().read().available_gb),
            low_memory: Arc::new(|need, free| {
                say(
                    &format!("空いているメモリが足りないため、読み込みませんでした（要るのは約 {need:.0} GB、空きは {free:.0} GB）。ほかのアプリを閉じてから試してください。"),
                    &format!("Not enough free memory, so the model was not loaded (needs about {need:.0} GB, {free:.0} GB free). Close other apps and try again."),
                )
            }),
            reclaim: {
                let me = self.me.lock().clone();
                Arc::new(move |short| {
                    let me = me.clone();
                    Box::pin(async move {
                        match me.upgrade() {
                            Some(app) => app.auto_reclaim(short).await,
                            None => 0.0,
                        }
                    })
                })
            },
            large_gb: self.total_gb * LARGE_SHARE,
            context_mode: c.chat.context_mode,
            context_tokens: c.chat.context_tokens as u32,
            grow_for_work: c.chat.grow_for_work,
            gpu: c.models.gpu,
            gpu_gb: self.gpus.lock().as_ref().and_then(|g| g.first().map(|g| g.memory_gb)),
            // キューで待つほかのアプリの頼みは、ほかのアプリのモデルが「使っていないモデルを降ろす」時間で自然に降りるまで待つ
            app_keep_seconds: (c.models.unload_after_minutes.max(1) * 60) as f64,
        };
        self.pool.set_policy(policy);
    }

    pub fn folder(&self) -> PathBuf {
        self.ui.lock().config.models.folder.clone().map(PathBuf::from).unwrap_or_else(paths::default_models)
    }

    // MARK: 1 秒ごと

    async fn tick(self: &Arc<Self>) {
        let (decision, reading) = self.governor.status();
        let loaded = self.pool.loaded();
        let waiting = self.pool.gate.waiting_count();
        let chat = {
            let mut ui = self.ui.lock();
            ui.decision = decision.clone();
            ui.reading = reading.clone();
            ui.loaded = loaded.clone();
            ui.waiting = waiting;
            // 使っていないアプリを見分けるため、前に出ているアプリの時刻を覚える
            if let Some(pid) = lisorizon_procs::foreground_pid() {
                ui.app_active_at.insert(pid, Instant::now());
            }
            let ready: Vec<String> = loaded.iter().filter(|m| !m.loading).map(|m| m.name.clone()).collect();
            // しばらく使わずに降ろしたモデルは、選んだままにする。フォルダから消えたときだけ外す
            if let Some(c) = ui.chat_model.clone() {
                if !ui.models.iter().any(|m| m.name == c) && !ui.generating {
                    ui.chat_model = None;
                }
            }
            if ui.chat_model.is_none() {
                let want = ui.config.chat.model.clone().unwrap_or_default();
                ui.chat_model = if ready.contains(&want) { Some(want) } else { ready.first().cloned() };
            }
            ui.chat_model.clone()
        };
        let limits = chat.map(|m| (self.pool.context_limit(&m, TaskKind::Chat), self.pool.context_limit(&m, TaskKind::Work)));
        self.ui.lock().limits = limits;
        self.log_pauses(&decision, &reading);
        self.guard_memory(&reading).await;
        let idle = self.ui.lock().config.models.unload_after_minutes.max(1) * 60;
        self.embedders.tidy(idle as f64).await;
        self.watch_config();
        // 新しい版：1 日に 1 回
        let (check, checking) = {
            let ui = self.ui.lock();
            (ui.config.general.check_updates, ui.checking_update)
        };
        let due = chrono::Utc::now().timestamp() - self.memo.lock().last_update_check > updates::INTERVAL as i64;
        if check && !checking && self.launched.elapsed().as_secs() > 20 && due {
            let app = self.clone();
            tauri::async_runtime::spawn(async move { app.check_for_updates(false).await });
        }
        // スワップ・メモリの停止は、休むだけでは減らない。30 秒続いたらモデルを降ろす
        let trouble = decision.reasons.contains(&HaltReason::Swap) || decision.reasons.contains(&HaltReason::Memory);
        let unload = {
            let mut ui = self.ui.lock();
            if trouble && !loaded.is_empty() {
                let since = *ui.swap_halt_since.get_or_insert_with(Instant::now);
                if since.elapsed().as_secs() > 30 {
                    ui.swap_halt_since = None;
                    true
                } else {
                    false
                }
            } else {
                ui.swap_halt_since = None;
                false
            }
        };
        if unload {
            self.stop();
            self.pool.unload_for_protection(None, UnloadReason::Protection, &memory_detail(&reading)).await;
            let mut ui = self.ui.lock();
            ui.loaded = self.pool.loaded();
            ui.error = Some(say(
                "PC を守るため、モデルをメモリから降ろしました。ほかの重いアプリを閉じるか、PC を再起動してください。",
                "Models were unloaded to protect your PC. Close other heavy apps or restart your PC.",
            ));
        }
        crate::tray::update(self);
        self.emit_state();
    }

    /// 保護で止まった・再開したことと、そのときの温度・メモリを残す（「よく止まる」と言われたとき、何が原因かをたどれるように）
    fn log_pauses(&self, decision: &Decision, reading: &Reading) {
        let line = {
            let mut ui = self.ui.lock();
            let before = ui.halted.as_ref().map(|(_, r)| r.clone()).unwrap_or_default();
            if before == decision.reasons {
                return;
            }
            let codes = decision.reasons.iter().map(|r| r.code()).collect::<Vec<_>>().join(",");
            let temp = reading.chip_c.map(|c| format!(" chip_c={c:.0}")).unwrap_or_default();
            let battery = reading.battery_percent.filter(|_| reading.on_battery).map(|p| format!(" battery={p}")).unwrap_or_default();
            let detail = format!("{temp}{battery} {}", memory_detail(reading));
            if decision.is_halted() {
                let since = ui.halted.as_ref().map(|(t, _)| *t).unwrap_or_else(Instant::now);
                ui.halted = Some((since, decision.reasons.clone()));
                format!("pause reason={codes}{detail}")
            } else {
                let lasted = ui.halted.take().map(|(t, _)| t.elapsed().as_secs()).unwrap_or(0);
                format!("resume paused_s={lasted}{detail}")
            }
        };
        self.pool.log(&line);
    }

    /// 使っていないモデルを降ろす。メモリの圧迫やスワップへの書き出しが始まったら、すぐ降ろす
    async fn guard_memory(self: &Arc<Self>, reading: &Reading) {
        let action = {
            let mut ui = self.ui.lock();
            let models: Vec<GuardModel> = ui.loaded.iter().map(|m| GuardModel { name: m.name.clone(), busy: m.busy || m.loading, idle_seconds: m.idle_seconds }).collect();
            ui.guard.check(reading, &models, uptime())
        };
        let Some(action) = action else { return };
        let reason = match action {
            GuardAction::Unload(names, r) => {
                let (chat, generating) = {
                    let ui = self.ui.lock();
                    (ui.chat_model.clone(), ui.generating)
                };
                let names: Vec<String> = names.into_iter().filter(|n| !(generating && chat.as_deref() == Some(n))).collect();
                if r == GuardReason::Idle {
                    for n in &names {
                        self.pool.unload(n, UnloadReason::Idle, "").await;
                    }
                } else {
                    self.pool.unload_for_protection(Some(names), unload_reason(r), &memory_detail(reading)).await;
                }
                r
            }
            GuardAction::UnloadAll(r) => {
                self.stop();
                self.pool.unload_for_protection(None, unload_reason(r), &memory_detail(reading)).await;
                r
            }
        };
        let mut ui = self.ui.lock();
        ui.loaded = self.pool.loaded();
        if reason != GuardReason::Idle {
            ui.error = Some(say(
                "PC のメモリが足りなくなりそうだったので、スワップを防ぐためにモデルをメモリから降ろしました。ほかのアプリを閉じてから、もう一度読み込んでください。",
                "Your PC was running low on memory, so the model was unloaded to prevent swapping. Close other apps, then load it again.",
            ));
        }
    }

    // MARK: アップデート

    /// これから新しい版を入れることを覚えておく
    pub fn note_update_attempt(&self) {
        let Some(v) = self.ui.lock().update.as_ref().map(|r| r.version.clone()) else { return };
        let mut m = self.memo.lock();
        m.attempted_version = v;
        m.attempted_at = chrono::Utc::now().timestamp();
        m.save();
    }

    /// 前に入れ始めた新しい版が入っていなければ、理由を画面に出す（一度だけ）
    pub fn report_failed_update(&self) {
        let message = {
            let mut m = self.memo.lock();
            if m.attempted_version.is_empty() {
                return;
            }
            let failed = if updates::is_newer(&m.attempted_version, VERSION) {
                let o = crate::updater::last_outcome(&m.attempted_version);
                // まだ入れている途中かもしれないので、次の起動で確かめる
                if o == crate::updater::Outcome::Missing && chrono::Utc::now().timestamp() - m.attempted_at < 180 {
                    return;
                }
                Some(crate::updater::failure_message(&m.attempted_version, &o))
            } else {
                None
            };
            m.attempted_version.clear();
            m.save();
            failed
        };
        if let Some(e) = message {
            self.ui.lock().error = Some(e);
            self.emit_state();
        }
    }

    /// 前に取ってきた新しい版を思い出す。サインイン時の起動なら、窓を出す前に入れて開き直す（true を返す）。
    /// それ以外の起動では待たせず、終了したときか「今すぐ」で入れる
    pub async fn restore_update(self: &Arc<Self>, at_login: bool) -> bool {
        let Some(r) = self.memo.lock().pending_update.clone() else { return false };
        if !updates::is_newer(&r.version, VERSION) {
            // もう入っている
            let mut m = self.memo.lock();
            m.pending_update = None;
            m.save();
            return false;
        }
        let (Some(i), Some(exe)) = (r.installer.clone(), crate::updater::installed()) else { return false };
        let found = tokio::task::spawn_blocking(move || updates::downloaded(&i, &crate::updater::folder())).await.ok().flatten();
        let Some(path) = found else {
            // 消えたり壊れたりしていれば、すぐに確かめ直す
            let mut m = self.memo.lock();
            m.pending_update = None;
            m.last_update_check = 0;
            m.save();
            return false;
        };
        let auto = {
            let mut ui = self.ui.lock();
            ui.update = Some(r.clone());
            ui.update_ready = Some(path.clone());
            ui.config.general.auto_update
        };
        self.emit_state();
        if !at_login || !auto {
            return false;
        }
        {
            let mut m = self.memo.lock();
            if m.tried_version == r.version {
                return false;
            }
            m.tried_version = r.version.clone();
            m.save();
        }
        UPDATE_ON_EXIT.lock().replace((path, exe, Some(&["--serve", "--hidden", "--at-login"])));
        crate::quit(&self.handle);
        true
    }

    pub async fn check_for_updates(self: &Arc<Self>, manual: bool) {
        {
            let mut ui = self.ui.lock();
            if ui.checking_update || (VERSION == "0.0.0" && !manual) {
                return;
            }
            ui.checking_update = true;
        }
        self.emit_state();
        {
            let mut m = self.memo.lock();
            m.last_update_check = chrono::Utc::now().timestamp();
            m.save();
        }
        let result = updates::latest(VERSION).await;
        let mut notify = None;
        let mut prepare = None;
        {
            let mut ui = self.ui.lock();
            ui.checking_update = false;
            match result {
                Ok(Some(r)) if updates::is_newer(&r.version, VERSION) => {
                    let auto = ui.config.general.auto_update && r.installer.is_some() && crate::updater::installed().is_some();
                    if auto {
                        // 取ってきて確かめてから知らせる
                        prepare = Some(r.clone());
                    } else if manual {
                        ui.error = Some(say(
                            &format!("新しい版 {} が出ています。左の欄の下の案内から入手できます。", r.version),
                            &format!("Version {} is available. Get it from the button at the bottom of the sidebar.", r.version),
                        ));
                    } else {
                        notify = Some(r.clone());
                    }
                    if ui.update.as_ref().map(|u| &u.version) != Some(&r.version) {
                        ui.update_ready = None;
                    }
                    ui.update = Some(r);
                }
                Ok(_) => {
                    ui.update = None;
                    ui.update_ready = None;
                    if manual {
                        ui.error = Some(say(&format!("最新の版です（{VERSION}）。"), &format!("You're up to date ({VERSION}).")));
                    }
                }
                Err(_) => {
                    // つながらないときは、1 時間後にもう一度
                    let mut m = self.memo.lock();
                    m.last_update_check = chrono::Utc::now().timestamp() - updates::INTERVAL as i64 + 3600;
                    m.save();
                    if manual {
                        ui.error = Some(say("確かめられませんでした。ネットにつながっているか確かめてください。", "Couldn't check. Make sure you're connected to the internet."));
                    }
                }
            }
        }
        if let Some(r) = notify {
            self.notify_update(&r, false);
        }
        self.emit_state();
        if let Some(r) = prepare {
            self.prepare_update(r, manual).await;
        }
    }

    /// 新しい版のインストーラーを取ってきて、SHA-256 を確かめる
    async fn prepare_update(self: &Arc<Self>, r: Release, manual: bool) {
        let Some(installer) = r.installer.clone() else { return };
        {
            let mut ui = self.ui.lock();
            if ui.update_downloading || ui.update_ready.is_some() {
                return;
            }
            ui.update_downloading = true;
        }
        self.emit_state();
        let result = updates::download(&installer, &crate::updater::folder(), VERSION).await;
        {
            let mut ui = self.ui.lock();
            ui.update_downloading = false;
            match &result {
                Ok(path) => {
                    ui.update_ready = Some(path.clone());
                    let mut m = self.memo.lock();
                    m.pending_update = Some(r.clone());
                    m.save();
                }
                Err(e) => {
                    eprintln!("update download failed: {e:#}");
                    // 取れなかったときは、ダウンロードのページを案内する
                    if manual {
                        ui.error = Some(say(
                            &format!("新しい版 {} を取ってこられませんでした。左の欄の下の案内から、ダウンロードのページを開けます。", r.version),
                            &format!("Couldn't download version {}. Open the download page from the button at the bottom of the sidebar.", r.version),
                        ));
                    }
                }
            }
        }
        if result.is_ok() && manual {
            self.ui.lock().error = Some(say(
                &format!("新しい版 {} を入れる準備ができました。終了したときに入れます。左の欄の下のボタンで、今すぐ入れることもできます。", r.version),
                &format!("Version {} is ready. It will be installed when you quit, or install it now from the button at the bottom of the sidebar.", r.version),
            ));
        } else if result.is_ok() {
            self.notify_update(&r, true);
        } else if !manual {
            self.notify_update(&r, false);
        }
        self.emit_state();
    }

    /// 終了するときに入れるインストーラー（自動アップデートがオンで、用意ができているとき）
    pub fn pending_installer(&self) -> Option<PathBuf> {
        let ui = self.ui.lock();
        if !ui.config.general.auto_update {
            return None;
        }
        ui.update_ready.clone().filter(|p| p.is_file())
    }

    /// 今すぐ入れる：アプリを終えて、入れたあとに開き直す
    pub fn install_update_now(&self) {
        let Some(path) = self.ui.lock().update_ready.clone().filter(|p| p.is_file()) else { return };
        let Some(exe) = crate::updater::installed() else { return };
        UPDATE_ON_EXIT.lock().replace((path, exe, Some(&[])));
        crate::quit(&self.handle);
    }

    /// Windows の通知で知らせる。同じ版は一度だけ。`ready` なら、取ってきて入れられるようになったこと
    fn notify_update(&self, r: &Release, ready: bool) {
        let mut m = self.memo.lock();
        if m.notified_version == r.version {
            return;
        }
        use tauri_plugin_notification::NotificationExt;
        let ok = self
            .handle
            .notification()
            .builder()
            .title(say("lisorizon-winX の新しい版が出ました", "A new version of lisorizon-winX is available"))
            .body(if ready {
                say(
                    &format!("{} を入れる準備ができました。終了したときに入れます。左の欄の下のボタンで、今すぐ入れることもできます。", r.name),
                    &format!("{} is ready. It will be installed when you quit, or install it now from the bottom of the sidebar.", r.name),
                )
            } else {
                say(&format!("{} を入れられます。左の欄の下から、ダウンロードのページを開けます。", r.name), &format!("{} is available. Open the download page from the bottom of the sidebar.", r.name))
            })
            .show()
            .is_ok();
        if ok {
            m.notified_version = r.version.clone();
            m.save();
        }
    }

    /// リリースのページを開く（このリポジトリのページだけ）
    pub fn open_release(&self) {
        let Some(r) = self.ui.lock().update.clone() else { return };
        if r.url.starts_with(&updates::pages()) {
            open_url(&r.url);
        }
    }

    // MARK: モデル

    pub fn refresh(&self) {
        // 埋め込みのモデルは会話に使えないので、別に持つ
        let (embed, list): (Vec<ModelInfo>, Vec<ModelInfo>) = models::scan(&self.folder()).into_iter().partition(|m| m.is_embedding());
        self.embedders.set_catalog(embed);
        let list = models::with_adapters(list, &training::folder());
        self.pool.set_catalog(list.clone());
        self.ui.lock().models = list;
    }

    pub async fn load(self: &Arc<Self>, name: &str) {
        let m = {
            let ui = self.ui.lock();
            if ui.loading_name.is_some() {
                return;
            }
            ui.models.iter().find(|m| m.name == name).cloned()
        };
        let Some(m) = m else { return };
        if !self.fits(&m) {
            self.ui.lock().error = Some(say("このモデルは、モデルに使うメモリの上限より大きいです。", "This model is larger than the memory limit for models."));
            return self.emit_state();
        }
        if self.governor.decision().is_halted() {
            self.ui.lock().error = Some(say("保護のため停止中です。落ち着いてから試してください。", "Paused for protection. Try again once it settles."));
            return self.emit_state();
        }
        self.ui.lock().loading_name = Some(m.name.clone());
        self.emit_state();
        let models = self.ui.lock().models.clone();
        self.pool.set_catalog(models);
        // 画面からの頼みは、キューで待たせない（待つのはほかのアプリの頼みだけ）
        let r = self.pool.load(&m.name, false, None).await;
        {
            let mut ui = self.ui.lock();
            ui.loading_name = None;
            if !ui.closing {
                match r {
                    Ok(()) => ui.chat_model = Some(m.name.clone()),
                    Err(e) => {
                        ui.error = Some(if e.status == 503 { e.message } else { say("モデルを読み込めませんでした：", "Could not load the model: ") + &e.message })
                    }
                }
                if ui.chat_model.is_some() {
                    let c = ui.chat_model.clone();
                    if ui.config.chat.model != c {
                        ui.config.chat.model = c;
                        let _ = config::file::save(&ui.config);
                    }
                }
            }
            ui.loaded = self.pool.loaded();
        }
        self.emit_state();
    }

    pub async fn unload(self: &Arc<Self>, name: &str) {
        if self.ui.lock().chat_model.as_deref() == Some(name) {
            self.stop();
        }
        self.pool.unload(name, UnloadReason::Requested, "").await;
        self.ui.lock().loaded = self.pool.loaded();
        self.emit_state();
    }

    pub async fn unload_all(self: &Arc<Self>) {
        self.stop();
        self.pool.unload_all().await;
        self.ui.lock().loaded = self.pool.loaded();
        self.emit_state();
    }

    pub fn set_chat_model(self: &Arc<Self>, name: &str) {
        {
            let mut ui = self.ui.lock();
            if ui.generating {
                return;
            }
            ui.chat_model = Some(name.to_string());
            if ui.config.chat.model.as_deref() != Some(name) {
                ui.config.chat.model = Some(name.to_string());
                let _ = config::file::save(&ui.config);
            }
        }
        *self.config_stamp.lock() = stamp(&paths::config());
        self.emit_state();
    }

    pub fn set_vision(self: &Arc<Self>, name: &str, mode: &str) {
        let mut c = self.ui.lock().config.clone();
        if mode == "auto" {
            c.models.vision.remove(name);
        } else {
            c.models.vision.insert(name.to_string(), mode.to_string());
        }
        self.set_config(c);
    }

    // MARK: ダウンロード

    fn valid_repo(id: &str) -> bool {
        let Some((a, b)) = id.split_once('/') else { return false };
        let ok = |s: &str| !s.is_empty() && s.chars().next().map(|c| c.is_ascii_alphanumeric()).unwrap_or(false) && s.chars().all(|c| c.is_ascii_alphanumeric() || "_.-".contains(c));
        let b = b.split(':').next().unwrap_or("");
        ok(a) && ok(b) && !id.contains("..")
    }

    /// Hugging Face から取る（画面と API の両方から）。「作者/モデル名」か「作者/モデル名:Q4_K_M」
    pub fn pull(self: &Arc<Self>, raw: &str) -> Result<(), APIError> {
        let id = raw.trim();
        if lisorizon_core::media::find(id).is_none() && !Self::valid_repo(id) {
            return Err(APIError::new(400, say("「作者/モデル名」の形で入れてください。", "Use the form author/model-name.")));
        }
        if self.downloader.busy() {
            return Err(APIError::new(409, say("ほかのモデルを取っています。", "Another download is in progress.")));
        }
        let app = self.clone();
        self.downloader.start(id, self.folder(), move |r| {
            if let Err(e) = r {
                if e != "cancelled" {
                    app.ui.lock().error = Some(say("ダウンロードできませんでした：", "Download failed: ") + &e);
                }
            }
            app.refresh();
            app.emit_state();
        })?;
        self.emit_state();
        Ok(())
    }

    // MARK: 会話

    pub fn reload_list(&self) {
        let mut ui = self.ui.lock();
        let mut list = self.store.list(&ui.query.clone());
        if let Some(p) = ui.project {
            list.retain(|h| h.project == Some(p));
        }
        ui.conversations = list;
    }

    // MARK: プロジェクト

    /// 左の欄でプロジェクトを選ぶ（None ですべての会話に戻る）。新しい会話もそこに入れる
    pub fn select_project(self: &Arc<Self>, id: Option<Uuid>) {
        {
            let mut ui = self.ui.lock();
            if id.is_some_and(|i| !ui.config.projects.iter().any(|p| p.id == i)) {
                return;
            }
            ui.project = id;
        }
        self.reload_list();
        let (empty, generating, mode, workspace) = {
            let ui = self.ui.lock();
            (ui.current.messages.is_empty(), ui.generating, ui.current.mode, ui.current.workspace.clone())
        };
        // 何も書いていない会話なら、そのプロジェクトの新しい会話にする
        if empty && !generating {
            self.new_conversation(mode, workspace);
        } else {
            self.emit_state();
        }
    }

    pub fn save_project(self: &Arc<Self>, p: lisorizon_core::project::Project) {
        if p.name.trim().is_empty() {
            return;
        }
        let mut cfg = self.ui.lock().config.clone();
        match cfg.projects.iter_mut().find(|x| x.id == p.id) {
            Some(x) => *x = p,
            None => cfg.projects.push(p),
        }
        self.set_config(cfg);
    }

    /// プロジェクトを消す（会話は残して、どのプロジェクトにも入っていないものにする）
    pub fn delete_project(self: &Arc<Self>, id: Uuid) {
        let mut cfg = self.ui.lock().config.clone();
        cfg.projects.retain(|p| p.id != id);
        for h in self.store.list("") {
            if h.project == Some(id) {
                if let Some(mut c) = self.store.load(&h.id) {
                    c.project = None;
                    let _ = self.store.save(&c);
                }
            }
        }
        {
            let mut ui = self.ui.lock();
            if ui.current.project == Some(id) {
                ui.current.project = None;
            }
            if ui.project == Some(id) {
                ui.project = None;
            }
        }
        self.set_config(cfg);
        self.reload_list();
        self.emit_current();
        self.emit_state();
    }

    /// 会話をプロジェクトに入れる・出す
    pub fn move_to_project(&self, conv: Uuid, project: Option<Uuid>) {
        let current = {
            let mut ui = self.ui.lock();
            if ui.current.id == conv {
                if ui.generating {
                    return;
                }
                ui.current.project = project;
                Some(ui.current.clone())
            } else {
                None
            }
        };
        match current {
            Some(c) => {
                self.save(&c);
                self.emit_current();
            }
            None => {
                if let Some(mut c) = self.store.load(&conv) {
                    c.project = project;
                    let _ = self.store.save(&c);
                }
            }
        }
        self.reload_list();
        self.emit_state();
    }

    pub fn set_query(&self, q: &str) {
        self.ui.lock().query = q.to_string();
        self.reload_list();
        self.emit_state();
    }

    pub fn new_conversation(&self, mode: ConversationMode, workspace: Option<String>) {
        let workspace = workspace.filter(|w| !w.trim().is_empty());
        {
            let mut ui = self.ui.lock();
            if ui.generating {
                return;
            }
            ui.current = Conversation::new(mode, ui.chat_model.clone(), workspace);
            ui.current.project = ui.project;
            // プロジェクトで決めたモデルが読み込んであれば、それにする
            let wanted = ui.project.and_then(|id| ui.config.projects.iter().find(|p| p.id == id)).and_then(|p| p.model.clone());
            if let Some(m) = wanted.filter(|m| ui.loaded.iter().any(|l| &l.name == m && !l.loading)) {
                ui.chat_model = Some(m.clone());
                ui.current.model = Some(m);
            }
            ui.usage = None;
            ui.attachments.clear();
        }
        self.rescan_skills();
        self.emit_current();
        self.emit_state();
    }

    pub fn open(&self, id: Uuid) {
        {
            let mut ui = self.ui.lock();
            if ui.generating || ui.current.id == id {
                return;
            }
            let Some(c) = self.store.load(&id) else { return };
            if let Some(m) = &c.model {
                if ui.loaded.iter().any(|l| &l.name == m && !l.loading) {
                    ui.chat_model = Some(m.clone());
                }
            }
            ui.current = c;
            ui.usage = None;
            ui.attachments.clear();
        }
        self.rescan_skills();
        self.emit_current();
        self.emit_state();
    }

    pub fn delete(&self, id: Uuid) {
        let replaced = {
            let mut ui = self.ui.lock();
            if ui.generating && ui.current.id == id {
                return;
            }
            self.store.delete(&id);
            checkpoint::delete_all(id);
            ui.allowed.remove(&id);
            if ui.current.id == id {
                ui.current = Conversation::new(ui.current.mode, ui.chat_model.clone(), None);
                true
            } else {
                false
            }
        };
        self.reload_list();
        if replaced {
            self.emit_current();
        }
        self.emit_state();
    }

    pub fn rename(&self, id: Uuid, title: &str) {
        let t = title.trim();
        if t.is_empty() {
            return;
        }
        let is_current = {
            let mut ui = self.ui.lock();
            if ui.current.id == id {
                ui.current.title = t.to_string();
                true
            } else {
                false
            }
        };
        if is_current {
            let c = self.ui.lock().current.clone();
            self.save(&c);
            self.emit_current();
        } else if let Some(mut c) = self.store.load(&id) {
            c.title = t.to_string();
            self.save(&c);
        }
        self.emit_state();
    }

    fn save(&self, c: &Conversation) {
        if !self.ui.lock().config.chat.save_history || c.messages.is_empty() {
            return;
        }
        let _ = self.store.save(c);
        self.reload_list();
    }

    pub fn set_workspace(&self, path: String) {
        if path.trim().is_empty() {
            return;
        }
        let c = {
            let mut ui = self.ui.lock();
            if ui.generating {
                return;
            }
            ui.current.workspace = Some(path);
            ui.current.clone()
        };
        if !c.messages.is_empty() {
            self.save(&c);
        }
        self.rescan_skills();
        self.emit_current();
        self.emit_state();
    }

    /// この会話だけの設定（道具・許す範囲）
    pub fn set_conversation_options(&self, tools: Option<bool>, approval: Option<String>) {
        let c = {
            let mut ui = self.ui.lock();
            if let Some(t) = tools {
                ui.current.tools = Some(t);
            }
            if let Some(a) = approval.and_then(|a| config::ApprovalMode::parse(&a)) {
                ui.current.approval = Some(a);
            }
            ui.current.clone()
        };
        if !c.messages.is_empty() {
            self.save(&c);
        }
        self.emit_current();
        self.emit_state();
    }

    pub fn attach(&self, paths: Vec<String>) {
        for p in paths {
            let path = Path::new(&p);
            match attachments::load(path) {
                Ok(a) => self.ui.lock().attachments.push(a),
                Err(e) => {
                    let name = path.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or(p.clone());
                    self.ui.lock().error = Some(say("添えられません：", "Could not attach: ") + &format!("{name} — {e}"));
                }
            }
        }
        self.emit_state();
    }

    pub fn remove_attachment(&self, id: Uuid) {
        self.ui.lock().attachments.retain(|a| a.id != id);
        self.emit_state();
    }

    pub fn send(self: &Arc<Self>, text: &str) {
        let text = text.trim();
        let message = {
            let mut ui = self.ui.lock();
            if ui.generating || (text.is_empty() && ui.attachments.is_empty()) {
                return;
            }
            let mut m = StoredMessage::user(text, std::mem::take(&mut ui.attachments));
            // 「/スキルの名前 頼み」
            let ctx = self.tool_context(&ui.current, &ui.config);
            if let Err(e) = lisorizon_core::skills::attach(&mut m, &ctx.skills) {
                ui.error = Some(e);
            }
            m
        };
        self.run(message);
    }

    // MARK: 直して送り直す・作り直す・ファイルを戻す

    /// 利用者の発言 id から後ろを消して、送り直す。text があれば直した頼みを、無ければ同じ頼みをもう一度。
    /// restore なら、消す頼みでのファイルの変更も戻す
    pub fn rewind(self: &Arc<Self>, id: Uuid, text: Option<String>, restore: bool) {
        let (message, result) = {
            let mut ui = self.ui.lock();
            if ui.generating {
                return;
            }
            let Some(i) = ui.current.messages.iter().position(|m| m.id == id && m.role == "user" && !m.compacted) else { return };
            let conv = ui.current.id;
            let turns: Vec<Uuid> = ui.current.messages[i..].iter().filter(|m| m.role == "user").map(|m| m.id).collect();
            let result = if restore {
                Some(checkpoint::restore(conv, &turns))
            } else {
                checkpoint::discard(conv, &turns);
                None
            };
            let old = ui.current.messages[i].clone();
            ui.current.messages.truncate(i);
            ui.usage = None;
            let message = match text {
                Some(t) => {
                    let t = t.trim();
                    if t.is_empty() && old.attachments.is_empty() {
                        None
                    } else {
                        let mut m = StoredMessage::user(t, old.attachments.clone());
                        let ctx = self.tool_context(&ui.current, &ui.config);
                        match lisorizon_core::skills::attach(&mut m, &ctx.skills) {
                            Ok(true) => {}
                            Ok(false) => m.skill = old.skill.clone(),
                            Err(e) => ui.error = Some(e),
                        }
                        Some(m)
                    }
                }
                None => {
                    let mut m = old.clone();
                    m.id = Uuid::new_v4();
                    m.date = chrono::Utc::now();
                    Some(m)
                }
            };
            ui.checkpoints = checkpoint::turns(conv);
            (message, result)
        };
        if let Some(r) = result.filter(|r| !r.failed.is_empty()) {
            self.ui.lock().error = Some(say("戻せなかったファイルがあります：\n", "Some files could not be restored:\n") + &r.failed.join("\n"));
        }
        let c = self.ui.lock().current.clone();
        self.save(&c);
        self.emit_current();
        match message {
            Some(m) => self.run(m),
            None => self.emit_state(),
        }
    }

    /// 会話はそのままで、利用者の発言 id の頼みより前の状態にファイルを戻す
    pub fn restore_files(&self, id: Uuid) {
        let c = {
            let mut ui = self.ui.lock();
            if ui.generating {
                return;
            }
            let Some(i) = ui.current.messages.iter().position(|m| m.id == id && m.role == "user") else { return };
            let conv = ui.current.id;
            let turns: Vec<Uuid> = ui.current.messages[i..].iter().filter(|m| m.role == "user").map(|m| m.id).collect();
            let r = checkpoint::restore(conv, &turns);
            if !r.failed.is_empty() {
                ui.error = Some(say("戻せなかったファイルがあります：\n", "Some files could not be restored:\n") + &r.failed.join("\n"));
            }
            // AI にも分かるよう、会話に書いておく
            let note = say(
                &format!("（ファイルを「{}」の頼みの前の状態に戻しました。変えたファイル・フォルダ：{} 件）", Conversation::title_from(&ui.current.messages[i].text), r.changed),
                &format!("(Files were restored to how they were before the request “{}”. Restored: {})", Conversation::title_from(&ui.current.messages[i].text), r.changed),
            );
            ui.current.messages.push(StoredMessage::new("assistant", note));
            ui.checkpoints = checkpoint::turns(conv);
            ui.current.clone()
        };
        self.save(&c);
        self.emit_current();
        self.emit_state();
    }

    // MARK: スキル

    /// スキルを探し直す（利用者のものと、いまの作業フォルダのもの）
    pub fn refresh_skills(&self) {
        self.rescan_skills();
        self.emit_state();
    }

    fn rescan_skills(&self) {
        {
            let mut ui = self.ui.lock();
            ui.checkpoints = checkpoint::turns(ui.current.id);
        }
        let w = {
            let ui = self.ui.lock();
            if ui.current.mode == ConversationMode::Work { ui.current.workspace.clone().map(PathBuf::from) } else { None }
        };
        let found = lisorizon_core::skills::scan(w.as_deref());
        self.ui.lock().skills = found;
    }

    pub fn import_skill(&self, path: &str) {
        match lisorizon_core::skills::import(Path::new(path)) {
            Ok(k) => {
                if k.has_scripts {
                    self.ui.lock().error = Some(say(
                        &format!("スキル「{}」を入れました。このスキルにはスクリプトが入っています。スクリプトは作業モードで、たずねてから動かします。", k.name),
                        &format!("Added the skill “{}”. It contains scripts; they run only in work mode, after asking you.", k.name),
                    ));
                }
            }
            Err(e) => self.ui.lock().error = Some(say("スキルを入れられません：", "Could not add the skill: ") + &e),
        }
        self.refresh_skills();
    }

    pub fn create_skill(&self, name: &str, description: &str, body: &str) -> Result<(), String> {
        lisorizon_core::skills::create(name.trim(), description, body)?;
        self.refresh_skills();
        Ok(())
    }

    pub fn delete_skill(&self, name: &str) {
        if let Err(e) = lisorizon_core::skills::delete(name) {
            self.ui.lock().error = Some(e);
        }
        self.refresh_skills();
    }

    /// 作業フォルダの変更を点検してもらう
    pub fn review(self: &Arc<Self>) {
        let w = {
            let mut ui = self.ui.lock();
            if ui.generating || ui.current.mode != ConversationMode::Work {
                return;
            }
            let Some(w) = ui.current.workspace.clone() else { return };
            ui.generating = true;
            w
        };
        self.emit_state();
        let app = self.clone();
        tauri::async_runtime::spawn(async move {
            let m = tools::command::review_message(Path::new(&w), "").await;
            app.ui.lock().generating = false;
            app.run(m);
        });
    }

    fn client(&self) -> Arc<LocalModelClient> {
        let g = self.governor.clone();
        Arc::new(LocalModelClient { pool: self.pool.clone(), pacer: Arc::new(move || Arc::new(GovernorPacer(g.clone())) as Arc<dyn Pacer>), priority: Priority::High })
    }

    fn tool_context(&self, c: &Conversation, cfg: &AppConfig) -> ToolContext {
        let mut cfg = cfg.clone();
        if let Some(a) = c.approval {
            cfg.agent.approval = a;
        }
        let c_project = c.project.and_then(|id| cfg.projects.iter().find(|p| p.id == id).cloned());
        let workspace = c.workspace.as_ref().map(PathBuf::from);
        let skills = lisorizon_core::skills::enabled(&cfg, if c.mode == ConversationMode::Work { workspace.as_deref() } else { None });
        ToolContext {
            mode: c.mode,
            workspace,
            folders: cfg.agent.folders.iter().map(PathBuf::from).collect(),
            memory: if cfg.chat.memory { Some(self.memory.clone()) } else { None },
            config: cfg,
            skills,
            checkpoint: None,
            project: c_project,
        }
    }

    /// 縮める（要約）を今すぐ行う
    pub fn compact_now(self: &Arc<Self>) {
        let (start, ctx, model) = {
            let mut ui = self.ui.lock();
            let Some(model) = ui.chat_model.clone() else { return };
            if ui.generating || ui.current.messages.iter().filter(|m| !m.compacted).count() <= 2 {
                return;
            }
            ui.current.model = Some(model.clone());
            ui.generating = true;
            let start = ui.current.clone();
            let ctx = self.tool_context(&start, &ui.config);
            (start, ctx, model)
        };
        self.emit_state();
        let cancel = Arc::new(Notify::new());
        *self.cancel.lock() = Some(cancel.clone());
        let app = self.clone();
        tauri::async_runtime::spawn(async move {
            let host = Arc::new(AppHost { app: app.clone(), id: start.id });
            let client = app.client();
            let runner = AgentRunner::new(client.clone(), vec![], ctx, host);
            let task = if start.mode == ConversationMode::Work { TaskKind::Work } else { TaskKind::Chat };
            use lisorizon_core::agent::ModelClient;
            let limit = client.context_limit(Some(&model), task).await;
            let r = tokio::select! {
                r = runner.summarize(&start, limit, true) => Some(r),
                _ = cancel.notified() => None,
            };
            match r {
                Some(Ok(Some((summary, ids)))) => {
                    let c = {
                        let mut ui = app.ui.lock();
                        if ui.current.id != start.id {
                            None
                        } else {
                            ui.current.apply(&AgentEvent::Compacted { summary, ids });
                            Some(ui.current.clone())
                        }
                    };
                    if let Some(c) = c {
                        app.save(&c);
                        app.emit_current();
                    }
                }
                Some(Err(e)) => app.ui.lock().error = Some(error_text(&e)),
                _ => {}
            }
            app.finish_job();
        });
    }

    fn run(self: &Arc<Self>, message: StoredMessage) {
        let prepared = {
            let mut ui = self.ui.lock();
            match ui.chat_model.clone() {
                None => {
                    ui.error = Some(say("先にモデルを選んでください。", "Choose a model first."));
                    None
                }
                Some(_) if ui.current.mode == ConversationMode::Work && ui.current.workspace.as_deref().map_or(true, |w| w.trim().is_empty()) => {
                    ui.error = Some(say("先に作業フォルダを選んでください。", "Choose a work folder first."));
                    None
                }
                Some(model) => {
                    ui.current.model = Some(model);
                    let start = ui.current.clone();
                    let cfg = ui.config.clone();
                    let ctx = self.tool_context(&start, &cfg);
                    let use_tools = start.tools.unwrap_or(cfg.agent.tools);
                    let allowed = ui.allowed.get(&start.id).cloned().unwrap_or_default();
                    ui.generating = true;
                    ui.speed = None;
                    ui.status = AgentStatus::Thinking;
                    Some((start, cfg, ctx, use_tools, allowed))
                }
            }
        };
        let Some((start, cfg, mut ctx, use_tools, allowed)) = prepared else {
            return self.emit_state();
        };
        // ファイルを変える前の控え（この頼みの id で残す）
        ctx.checkpoint = Some(checkpoint::Recorder::new(start.id, message.id));
        self.emit_state();
        let cancel = Arc::new(Notify::new());
        *self.cancel.lock() = Some(cancel.clone());
        let app = self.clone();
        tauri::async_runtime::spawn(async move {
            let mut mcp_tools = if use_tools { app.mcp.tools(&cfg.agent.mcp).await } else { vec![] };
            mcp_tools.extend(app.own_tools());
            app.ui.lock().mcp_problems = app.mcp.problems().await;
            let tools = if use_tools { tools::tools_for(&ctx, mcp_tools) } else { vec![] };
            let host = Arc::new(AppHost { app: app.clone(), id: start.id });
            let mut runner = AgentRunner::new(app.client(), tools, ctx, host);
            runner.allowed = allowed;
            let result = tokio::select! {
                r = runner.send(message, start.clone()) => Some(r),
                _ = cancel.notified() => None,
            };
            let save = match result {
                Some(Ok(done)) => {
                    let mut ui = app.ui.lock();
                    if ui.current.id == done.id {
                        ui.current = done.clone();
                    }
                    Some(done)
                }
                other => {
                    if let Some(Err(e)) = &other {
                        if e.downcast_ref::<lisorizon_core::error::Cancelled>().is_none() {
                            app.ui.lock().error = Some(error_text(e));
                        }
                    }
                    let mut ui = app.ui.lock();
                    if ui.current.id == start.id {
                        // 途中で止めた空の返事は残さない
                        if let Some(last) = ui.current.messages.last() {
                            if last.role == "assistant" && last.text.is_empty() && last.tool_calls.is_empty() {
                                ui.current.messages.pop();
                            }
                        }
                        Some(ui.current.clone())
                    } else {
                        None
                    }
                }
            };
            if let Some(c) = save {
                app.save(&c);
            }
            {
                let mut ui = app.ui.lock();
                ui.allowed.insert(start.id, runner.allowed.clone());
                if ui.current.id == start.id {
                    ui.checkpoints = checkpoint::turns(start.id);
                }
            }
            app.emit_current();
            app.finish_job();
        });
    }

    fn finish_job(&self) {
        {
            let mut ui = self.ui.lock();
            ui.generating = false;
            ui.status = AgentStatus::Idle;
        }
        *self.cancel.lock() = None;
        if let Some((_, tx)) = self.approval.lock().take() {
            let _ = tx.send(ApprovalDecision::Deny);
        }
        self.emit_state();
    }

    pub fn stop(&self) {
        if let Some(c) = self.cancel.lock().clone() {
            c.notify_one();
        }
        if let Some((_, tx)) = self.approval.lock().take() {
            let _ = tx.send(ApprovalDecision::Deny);
        }
    }

    pub fn answer(&self, d: ApprovalDecision) {
        if let Some((_, tx)) = self.approval.lock().take() {
            let _ = tx.send(d);
        }
        self.emit_state();
    }

    fn apply(&self, e: AgentEvent, id: Uuid) {
        let out = {
            let mut ui = self.ui.lock();
            if ui.current.id != id {
                return;
            }
            ui.current.apply(&e);
            match e {
                AgentEvent::Status(s) => {
                    ui.status = s;
                    None
                }
                AgentEvent::Usage { prompt_tokens, limit, tokens_per_second } => {
                    ui.usage = Some((prompt_tokens, limit));
                    if tokens_per_second > 0.0 {
                        ui.speed = Some(tokens_per_second);
                    }
                    None
                }
                AgentEvent::Append(m) => Some(ConvEvent::Append { id, message: m }),
                AgentEvent::Delta { text, thinking } => Some(ConvEvent::Delta { id, text, thinking }),
                AgentEvent::ToolCalls(calls) => Some(ConvEvent::ToolCalls { id, calls }),
                AgentEvent::Compacted { .. } | AgentEvent::Model(_) | AgentEvent::DropLast => Some(ConvEvent::Replace { conversation: ui.current.clone() }),
            }
        };
        match out {
            Some(ev) => {
                let _ = self.handle.emit("conv", ev);
            }
            None => self.emit_state(),
        }
    }

    async fn ask(&self, r: ApprovalRequest) -> ApprovalDecision {
        let (tx, rx) = oneshot::channel();
        {
            let mut a = self.approval.lock();
            if let Some((_, old)) = a.take() {
                let _ = old.send(ApprovalDecision::Deny);
            }
            if !self.ui.lock().generating {
                return ApprovalDecision::Deny;
            }
            *a = Some((r, tx));
        }
        self.emit_state();
        if let Some(w) = self.handle.get_webview_window("main") {
            if !w.is_focused().unwrap_or(false) {
                let _ = w.request_user_attention(Some(tauri::UserAttentionType::Informational));
            }
        }
        rx.await.unwrap_or(ApprovalDecision::Deny)
    }

    // MARK: 覚えておくこと

    pub fn forget(&self, id: Uuid) {
        let _ = self.memory.remove(&id);
        self.reload_memory();
    }
    pub fn forget_all(&self) {
        let _ = self.memory.remove_all();
        self.reload_memory();
    }
    pub fn reload_memory(&self) {
        self.ui.lock().memory_items = self.memory.items();
        self.emit_state();
    }

    // MARK: API

    /// remember：次に開いたときも同じにする（画面で切り替えたとき）
    pub async fn toggle_server(self: &Arc<Self>, on: bool, remember: bool) {
        {
            let mut ui = self.ui.lock();
            if ui.switching {
                return;
            }
            ui.switching = true;
        }
        if remember {
            let mut c = self.ui.lock().config.clone();
            c.api.enabled = on;
            self.set_config(c);
        }
        if let Some(mut s) = self.server.lock().take() {
            s.stop();
        }
        self.ui.lock().server_on = false;
        write_running(None);
        if on {
            let port = self.port();
            let governor = self.governor.clone();
            let g2 = governor.clone();
            let g3 = governor.clone();
            let shared = self.shared.clone();
            let shared2 = self.shared.clone();
            let app = self.clone();
            let downloader = self.downloader.clone();
            let ctx = ServerContext {
                pool: self.pool.clone(),
                media: self.media.clone(),
                embedders: self.embedders.clone(),
                pacer: Arc::new(move || Arc::new(GovernorPacer(governor.clone())) as Arc<dyn Pacer>),
                access: Arc::new(move || {
                    let s = shared.lock();
                    (s.keys.clone(), s.required, s.auto_load)
                }),
                protection: Arc::new(move || protection_json(&g2.status())),
                version: VERSION.to_string(),
                paused: Arc::new(move || {
                    let d = g3.decision();
                    if !d.is_halted() {
                        return None;
                    }
                    let why: Vec<&str> = d.reasons.iter().map(|r| r.code()).collect();
                    Some((format!("paused to protect this PC ({}); try again later", why.join(", ")), g3.settings().cooldown_seconds.max(10.0) as u64))
                }),
                pull: Arc::new(move |name| app.pull(&name)),
                download: Arc::new(move || {
                    let v = downloader.state.lock().as_ref().map(|s| s.json());
                    v.unwrap_or_else(|| shared2.lock().download.clone())
                }),
                memory: {
                    let app = self.clone();
                    Arc::new(move || {
                        let app = app.clone();
                        Box::pin(async move { app.memory_json() })
                    })
                },
                reclaim: {
                    let app = self.clone();
                    Arc::new(move |need| {
                        let app = app.clone();
                        Box::pin(async move { app.api_reclaim(need).await })
                    })
                },
                web: {
                    let app = self.clone();
                    Arc::new(move |r| {
                        let cfg = app.ui.lock().config.web.clone();
                        Box::pin(async move { lisorizon_core::tools::web::answer(r, &cfg).await })
                    })
                },
            };
            match APIServer::start(port, ctx).await {
                Ok(s) => {
                    *self.server.lock() = Some(s);
                    self.ui.lock().server_on = true;
                    write_running(Some(port));
                }
                Err(_) => {
                    self.ui.lock().error = Some(say(
                        &format!("API を始められません。ポート {port} がほかで使われているかもしれません。"),
                        &format!("Could not start the API. Port {port} may be in use."),
                    ))
                }
            }
        }
        self.ui.lock().switching = false;
        crate::tray::update(self);
        self.emit_state();
    }

    // MARK: 鍵

    pub fn add_key(self: &Arc<Self>, name: &str, priority: Priority, can_manage: bool) {
        let n = name.trim();
        if n.is_empty() {
            return;
        }
        let (key, secret) = APIKey::make(n, priority, can_manage);
        {
            let mut ui = self.ui.lock();
            ui.keys.push(key);
            ui.new_key = Some((n.to_string(), secret));
        }
        self.keys_changed();
    }
    pub fn remove_key(self: &Arc<Self>, id: Uuid) {
        self.ui.lock().keys.retain(|k| k.id != id);
        self.keys_changed();
    }
    pub fn update_key(self: &Arc<Self>, k: APIKey) {
        {
            let mut ui = self.ui.lock();
            if let Some(i) = ui.keys.iter().position(|x| x.id == k.id) {
                // 鍵の中身（hash）は画面から変えさせない
                let hash = ui.keys[i].hash.clone();
                ui.keys[i] = APIKey { hash, ..k };
            }
        }
        self.keys_changed();
    }
    fn keys_changed(self: &Arc<Self>) {
        let keys = self.ui.lock().keys.clone();
        if let Ok(d) = serde_json::to_vec_pretty(&keys) {
            let _ = paths::write_private(&d, &paths::keys());
        }
        // 鍵が無くなったら「鍵のないアプリは使えない」を外す
        let mut c = self.ui.lock().config.clone();
        if keys.is_empty() && c.api.require_key {
            c.api.require_key = false;
            self.set_config(c);
        }
        self.share();
        self.emit_state();
    }

    // MARK: 終わり

    /// GPU の計算が終わってから閉じる
    pub async fn shutdown(self: &Arc<Self>) {
        self.ui.lock().closing = true;
        self.stop();
        if let Some(mut s) = self.server.lock().take() {
            s.stop();
        }
        write_running(None);
        self.downloader.cancel();
        self.stop_create();
        self.stop_library();
        self.train_stop();
        self.mcp.stop_all().await;
        for _ in 0..600 {
            // 鍵は待つ前に必ず放す
            let quiet = {
                let ui = self.ui.lock();
                ui.loading_name.is_none() && ui.making.is_none() && !self.training_busy()
            };
            if quiet {
                break;
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        self.embedders.close().await;
        self.pool.unload_all().await;
        self.governor.stop();
    }

    /// おすすめのモデルと、選んだもとになった PC の様子
    fn recommendations(&self, memory_percent: f64) -> Value {
        use lisorizon_core::recommend::{self, Hardware};
        let Some(gpu) = self.gpus.lock().as_ref().map(|g| g.first().cloned()) else {
            // まだ GPU を調べている
            return json!({"hardware": null, "budgetGB": 0, "items": []});
        };
        let hw = Hardware { memory_gb: self.total_gb, gpu, memory_percent };
        json!({"hardware": hw, "budgetGB": recommend::budget(&hw), "items": recommend::recommend(&hw)})
    }

    // MARK: 画面へ

    pub fn emit_state(&self) {
        let _ = self.handle.emit("state", self.snapshot());
    }

    pub fn emit_current(&self) {
        let c = self.ui.lock().current.clone();
        let _ = self.handle.emit("conv", ConvEvent::Replace { conversation: c });
    }

    pub fn current(&self) -> Conversation {
        self.ui.lock().current.clone()
    }

    pub fn snapshot(&self) -> Value {
        let approval = self.approval.lock().as_ref().map(|(r, _)| r.clone());
        let server_on;
        let v = {
            let ui = self.ui.lock();
            server_on = ui.server_on;
            let budget = self.budget_gb(&ui.config);
            let models: Vec<Value> = ui
                .models
                .iter()
                .map(|m| {
                    json!({
                        "name": m.name, "gb": m.gb, "vision": m.mmproj.is_some(),
                        "fits": sched::cost(m.gb) <= budget, "large": sched::cost(m.gb) >= self.total_gb * LARGE_SHARE,
                        "visionMode": ui.config.models.vision.get(&m.name).cloned().unwrap_or_else(|| "auto".into()),
                    })
                })
                .collect();
            let keys: Vec<Value> = ui
                .keys
                .iter()
                .map(|k| json!({"id": k.id, "name": k.name, "hint": k.hint, "priority": k.priority, "canManage": k.can_manage, "autoLoad": k.auto_load, "models": k.models, "maxTokens": k.max_tokens}))
                .collect();
            let d = &ui.decision;
            json!({
                "lang": lisorizon_core::lang::code(),
                "version": VERSION,
                "memoryGB": self.total_gb,
                "recommend": self.recommendations(ui.config.models.memory_percent as f64),
                "config": ui.config,
                "configPath": paths::config(),
                "conversationsPath": paths::conversations(),
                "folder": ui.config.models.folder.clone().map(PathBuf::from).unwrap_or_else(paths::default_models),
                "models": models,
                "loaded": ui.loaded,
                "chatModel": ui.chat_model,
                "loadingName": ui.loading_name,
                "speed": ui.speed,
                "error": ui.error,
                "decision": {"duty": d.duty, "halted": d.is_halted(), "reasons": d.reasons},
                "reclaim": {
                    "candidates": ui.reclaim_candidates.iter().map(reclaim::candidate_json).collect::<Vec<_>>(),
                    "log": ui.reclaim_log.iter().take(10).collect::<Vec<_>>(),
                },
                "reading": {"chipC": ui.reading.chip_c, "swapGB": ui.reading.swap_gb, "availableGB": ui.reading.available_gb, "onBattery": ui.reading.on_battery, "battery": ui.reading.battery_percent},
                "protection": ui.config.protection.level.settings(),
                "port": self.port_override.unwrap_or_else(|| ui.config.port()),
                "newKey": ui.new_key.as_ref().map(|(n, s)| json!({"name": n, "secret": s})),
                "waiting": ui.waiting,
                "limits": ui.limits.map(|(c, w)| json!({"chat": c, "work": w})),
                "conversations": ui.conversations,
                "query": ui.query,
                "generating": ui.generating,
                "status": ui.status,
                "usage": ui.usage.map(|(p, l)| json!({"prompt": p, "limit": l})),
                "attachments": ui.attachments.iter().map(|a| json!({"id": a.id, "name": a.name, "kind": a.kind})).collect::<Vec<_>>(),
                "memoryItems": ui.memory_items,
                "mcpProblems": ui.mcp_problems,
                "checkpoints": ui.checkpoints,
                "project": ui.project,
                "skills": ui.skills.iter().map(|k| json!({
                    "name": k.name, "description": k.description, "source": k.source, "hasScripts": k.has_scripts,
                    "enabled": ui.config.agent.skills.get(&k.name).copied().unwrap_or(true), "dir": k.dir,
                })).collect::<Vec<_>>(),
                "update": ui.update,
                "checkingUpdate": ui.checking_update,
                "updateReady": ui.update_ready.is_some(),
                "updateDownloading": ui.update_downloading,
                "canAutoUpdate": crate::updater::installed().is_some(),
                "keys": keys,
                "download": self.downloader.state.lock().as_ref().filter(|s| !s.done && s.error.is_none()).map(|s| json!({"model": s.model, "progress": s.progress})),
                "tools": tools::ENTRIES.iter().map(|e| json!({"name": e.name, "ja": e.ja, "en": e.en})).collect::<Vec<_>>(),
                "settingsTab": ui.settings_tab,
            })
        };
        let mut v = v;
        v["serverOn"] = json!(server_on);
        v["create"] = self.create_json();
        v["training"] = self.training_json();
        {
            let ui = self.ui.lock();
            v["making"] = json!(ui.making);
            v["items"] = json!(ui.items);
            v["createError"] = json!(ui.create_error);
            v["library"] = json!({"summary": ui.library, "progress": ui.library_progress, "problem": ui.library_problem, "ready": !self.embedders.models().is_empty(), "suggested": library::SUGGESTED});
        }
        v["approval"] = json!(approval);
        v
    }
}

fn unload_reason(r: GuardReason) -> UnloadReason {
    match r {
        GuardReason::Idle => UnloadReason::Idle,
        GuardReason::Pressure => UnloadReason::MemoryPressure,
        GuardReason::Swapping => UnloadReason::Swapping,
        GuardReason::SwapGrew => UnloadReason::SwapGrew,
    }
}

/// そのときの PC の様子（記録に残す）
fn memory_detail(r: &Reading) -> String {
    let mut v = vec![];
    if let Some(g) = r.available_gb {
        v.push(format!("free_gb={g:.1}"));
    }
    if let Some(g) = r.swap_gb {
        v.push(format!("swap_gb={g:.1}"));
    }
    v.join(" ")
}

pub fn error_text(e: &anyhow::Error) -> String {
    e.downcast_ref::<APIError>().map(|a| a.message.clone()).unwrap_or_else(|| format!("{e:#}"))
}

pub fn protection_json(s: &(Decision, Reading)) -> Value {
    let (d, r) = s;
    json!({
        "state": if d.is_halted() { "paused" } else if d.duty < 0.999 { "slowed" } else { "full" },
        "speed": (d.duty * 100.0).round() / 100.0,
        "reasons": d.reasons.iter().map(|r| r.code()).collect::<Vec<_>>(),
        "chip_c": r.chip_c.map(|c| c.round()),
        "swap_gb": r.swap_gb.map(|g| (g * 10.0).round() / 10.0),
    })
}

fn stamp(p: &Path) -> Option<std::time::SystemTime> {
    std::fs::metadata(p).and_then(|m| m.modified()).ok()
}

fn load_keys() -> Vec<APIKey> {
    std::fs::read(paths::keys()).ok().and_then(|d| serde_json::from_slice(&d).ok()).unwrap_or_default()
}

/// CLI がアプリの API を使うための鍵。ファイルに置き、アプリはその鍵を受け付ける
fn cli_key() -> APIKey {
    let mut secret = std::fs::read_to_string(paths::cli_token()).map(|s| s.trim().to_string()).unwrap_or_default();
    if secret.len() < 20 {
        secret = APIKey::make("CLI", Priority::Normal, true).1;
        let _ = paths::write_private(secret.as_bytes(), &paths::cli_token());
    }
    let (mut k, _) = APIKey::make("CLI", Priority::Normal, true);
    k.id = Uuid::parse_str("00000000-0000-0000-0000-00000000c11a").unwrap();
    k.hash = APIKey::digest(&secret);
    k.hint = secret[secret.len() - 4..].to_string();
    k.auto_load = None;
    k
}

/// 動いているアプリの口（CLI が見つけるため）
fn write_running(port: Option<u16>) {
    let v = json!({"pid": std::process::id(), "port": port, "exe": std::env::current_exe().ok()});
    let _ = paths::write_private(&serde_json::to_vec(&v).unwrap_or_default(), &paths::running());
}

pub fn remove_running() {
    let _ = std::fs::remove_file(paths::running());
}

pub fn open_url(url: &str) {
    if url.starts_with("https://") {
        let _ = std::process::Command::new("rundll32").args(["url.dll,FileProtocolHandler", url]).spawn();
    }
}

/// エクスプローラーで見せる（ファイルなら選んだ形で）
pub fn reveal(path: &Path) {
    use std::os::windows::process::CommandExt;
    let mut c = std::process::Command::new("explorer.exe");
    if path.is_file() {
        c.raw_arg(format!("/select,\"{}\"", path.display()));
    } else {
        let _ = std::fs::create_dir_all(path);
        c.arg(path);
    }
    let _ = c.spawn();
}

/// エージェントの知らせを画面に渡す
struct AppHost {
    app: Arc<App>,
    id: Uuid,
}

#[async_trait]
impl AgentHost for AppHost {
    async fn approve(&self, request: ApprovalRequest) -> ApprovalDecision {
        self.app.ask(request).await
    }
    async fn handle(&self, event: AgentEvent) {
        self.app.apply(event, self.id);
    }
}

