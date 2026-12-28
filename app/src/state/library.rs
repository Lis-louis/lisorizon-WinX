//! 会話で答えに使う資料：索引を埋め込みのモデルで作り、会話の道具から探せるようにする

use super::{error_text, App};
use lisorizon_core::agent::{AgentTool, ToolError};
use lisorizon_core::error::APIError;
use lisorizon_core::governor::GovernorPacer;
use lisorizon_core::lang::say;
use lisorizon_core::library::{Embed, Find, Hit, SearchLibrary};
use lisorizon_core::scheduling::Priority;
use lisorizon_engine::ModelInfo;
use std::path::PathBuf;
use std::sync::atomic::Ordering;
use std::sync::Arc;

/// まだ埋め込みのモデルが無いときにすすめるもの（0.6 GB・Apache-2.0）
pub const SUGGESTED: &str = "Qwen/Qwen3-Embedding-0.6B-GGUF:Q8_0";

impl App {
    fn embed_with(self: &Arc<Self>, m: ModelInfo, priority: Priority) -> Embed {
        let app = self.clone();
        Arc::new(move |texts, query| {
            let (app, m) = (app.clone(), m.clone());
            Box::pin(async move {
                // Qwen3-Embedding は、探す言葉の前に頼みの説明を付ける作り
                let texts = if query && m.name.to_lowercase().contains("qwen3-embedding") {
                    texts.into_iter().map(|t| format!("Instruct: Given a question, retrieve passages from the user's documents that answer it\nQuery:{t}")).collect()
                } else {
                    texts
                };
                let pacer = Arc::new(GovernorPacer(app.governor.clone()));
                app.embedders.embed(&m, texts, priority, "library", pacer).await.map(|r| r.0).map_err(|e: APIError| ToolError(e.message))
            })
        })
    }

    fn library_model(&self) -> Result<ModelInfo, ToolError> {
        self.embedders.models().into_iter().next().ok_or_else(|| {
            ToolError(say("資料を読むための埋め込みのモデルがありません。設定の「資料」で入れてください。", "There is no embedding model. Get one in Settings › Library."))
        })
    }

    /// 変わった分だけ読み込む。もう読み込んでいれば、それが終わるのを待つ
    async fn update_library(self: &Arc<Self>, lib: &mut lisorizon_core::library::Library) -> Result<(), ToolError> {
        let folders: Vec<PathBuf> = self.ui.lock().config.library.folders.iter().map(PathBuf::from).collect();
        let m = self.library_model()?;
        let embed = self.embed_with(m.clone(), Priority::Low);
        let app = self.clone();
        let r = lib
            .update(&folders, &m.name, &embed, &self.library_stop, &move |done, total| {
                app.ui.lock().library_progress = Some((done, total));
                app.emit_state();
            })
            .await;
        {
            let mut ui = self.ui.lock();
            ui.library_progress = None;
            ui.library = lib.summary();
        }
        self.emit_state();
        r
    }

    /// 画面から
    pub fn refresh_library(self: &Arc<Self>) {
        self.library_stop.store(false, Ordering::SeqCst);
        self.ui.lock().library_problem = None;
        let app = self.clone();
        tauri::async_runtime::spawn(async move {
            let mut lib = app.index.lock().await;
            if let Err(e) = app.update_library(&mut lib).await {
                if e.0 != "cancelled" {
                    app.ui.lock().library_problem = Some(error_text(&e.into()));
                }
            }
            app.emit_state();
        });
    }
    pub fn stop_library(&self) {
        self.library_stop.store(true, Ordering::SeqCst);
    }

    async fn find(self: Arc<Self>, query: String) -> Result<Vec<Hit>, ToolError> {
        self.library_stop.store(false, Ordering::SeqCst);
        let mut lib = self.index.lock().await;
        self.update_library(&mut lib).await?;
        let embed = self.embed_with(self.library_model()?, Priority::High);
        lib.search(&query, 6, &embed).await
    }

    /// 会話で使える道具（資料のフォルダを足したときだけ）
    pub(super) fn library_tool(self: &Arc<Self>) -> Option<Arc<dyn AgentTool>> {
        if self.ui.lock().config.library.folders.is_empty() || self.embedders.models().is_empty() {
            return None;
        }
        let app = self.clone();
        let find: Find = Arc::new(move |q| Box::pin(app.clone().find(q)));
        Some(Arc::new(SearchLibrary::new(find)))
    }
}
