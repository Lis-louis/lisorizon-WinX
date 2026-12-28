//! 定期実行：決まった時刻に、新しい会話で AI に頼む（見ていなくても動くので、たずねる道具は使わない）

use super::*;
use lisorizon_core::schedule::Schedule;

/// 1 回の実行の時間の上限
const LIMIT: Duration = Duration::from_secs(30 * 60);

/// 見ている人がいないので、たずねる道具は断る
struct Unattended;

#[async_trait]
impl AgentHost for Unattended {
    async fn approve(&self, _r: ApprovalRequest) -> ApprovalDecision {
        ApprovalDecision::Deny
    }
    async fn handle(&self, _e: AgentEvent) {}
}

impl App {
    /// 時刻になった定期実行を始める（20 秒ごとに呼ぶ）
    pub(crate) fn check_schedules(self: &Arc<Self>) {
        let now = chrono::Local::now();
        let today = now.date_naive().format("%Y-%m-%d").to_string();
        let due: Vec<Schedule> = {
            let ui = self.ui.lock();
            let mut memo = self.memo.lock();
            let due: Vec<Schedule> = ui
                .config
                .schedules
                .iter()
                .filter(|s| {
                    let last = memo.schedule_runs.get(&s.id.to_string()).and_then(|d| chrono::NaiveDate::parse_from_str(d, "%Y-%m-%d").ok());
                    s.due(now, last)
                })
                .cloned()
                .collect();
            if !due.is_empty() {
                for s in &due {
                    memo.schedule_runs.insert(s.id.to_string(), today.clone());
                }
                // 消えた予定の記録は捨てる
                let ids: Vec<String> = ui.config.schedules.iter().map(|s| s.id.to_string()).collect();
                memo.schedule_runs.retain(|k, _| ids.contains(k));
                memo.save();
            }
            due
        };
        for s in due {
            self.run_schedule(s);
        }
    }

    /// 今すぐ動かす（設定の「今すぐ試す」）
    pub fn run_schedule_now(self: &Arc<Self>, id: Uuid) {
        let s = self.ui.lock().config.schedules.iter().find(|s| s.id == id).cloned();
        if let Some(s) = s {
            self.run_schedule(s);
        }
    }

    fn run_schedule(self: &Arc<Self>, s: Schedule) {
        let app = self.clone();
        tauri::async_runtime::spawn(async move {
            let result = app.schedule_job(&s).await;
            let (title, body) = match result {
                Ok(text) => (format!("⏰ {}", s.name), text.chars().take(180).collect::<String>()),
                Err(e) => (say(&format!("⏰ {} を実行できませんでした", s.name), &format!("⏰ {} could not run", s.name)), e),
            };
            use tauri_plugin_notification::NotificationExt;
            let _ = app.handle.notification().builder().title(title).body(body).show();
        });
    }

    async fn schedule_job(self: &Arc<Self>, s: &Schedule) -> Result<String, String> {
        let (cfg, model) = {
            let ui = self.ui.lock();
            let ready = |m: &String| ui.loaded.iter().any(|l| &l.name == m && !l.loading);
            let project_model = s.project.and_then(|id| ui.config.projects.iter().find(|p| p.id == id)).and_then(|p| p.model.clone()).filter(ready);
            let model = project_model.or_else(|| ui.chat_model.clone().filter(ready)).or_else(|| ui.config.chat.model.clone().filter(ready));
            (ui.config.clone(), model)
        };
        let model = model.ok_or_else(|| say("モデルが読み込まれていません。", "No model is loaded."))?;
        let workspace = if s.mode == ConversationMode::Work {
            Some(s.workspace.clone().filter(|w| Path::new(w).is_dir()).ok_or_else(|| say("作業フォルダが見つかりません。", "The work folder was not found."))?)
        } else {
            None
        };
        let mut conv = Conversation::new(s.mode, Some(model), workspace);
        conv.title = format!("⏰ {}", s.name);
        conv.project = s.project;
        let message = StoredMessage::user(s.prompt.trim(), vec![]);
        let mut ctx = self.tool_context(&conv, &cfg);
        ctx.checkpoint = Some(checkpoint::Recorder::new(conv.id, message.id));
        let use_tools = cfg.agent.tools;
        let mut mcp_tools = if use_tools { self.mcp.tools(&cfg.agent.mcp).await } else { vec![] };
        mcp_tools.extend(self.media_tools());
        let tools = if use_tools { tools::tools_for(&ctx, mcp_tools) } else { vec![] };
        let mut runner = AgentRunner::new(self.client(), tools, ctx, Arc::new(Unattended));
        let done = tokio::time::timeout(LIMIT, runner.send(message, conv)).await.map_err(|_| say("時間がかかりすぎたので止めました。", "Stopped: it took too long."))?.map_err(|e| error_text(&e))?;
        let answer = done.messages.iter().rev().find(|m| m.role == "assistant" && !m.text.is_empty()).map(|m| m.text.clone()).unwrap_or_default();
        if cfg.chat.save_history {
            let _ = self.store.save(&done);
            self.reload_list();
            self.emit_state();
        }
        Ok(answer)
    }
}
