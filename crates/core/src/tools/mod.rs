//! エージェントの道具

pub mod basic;
pub mod command;
pub mod files;
pub mod mcp;
pub mod skill;
pub mod web;

use crate::agent::{AgentTool, ToolContext};
use crate::conversation::ConversationMode;
use std::sync::Arc;

/// 設定の画面に出す道具（名前・日本語・英語・どの会話で使うか）
#[derive(Clone, Debug, serde::Serialize)]
pub struct Entry {
    pub name: &'static str,
    pub ja: &'static str,
    pub en: &'static str,
    pub modes: &'static [ConversationMode],
}

const BOTH: &[ConversationMode] = &[ConversationMode::Chat, ConversationMode::Work];

pub const ENTRIES: &[Entry] = &[
    Entry { name: "current_time", ja: "時刻を見る", en: "Check the time", modes: BOTH },
    Entry { name: "calculate", ja: "計算する", en: "Calculate", modes: BOTH },
    Entry { name: "list_files", ja: "ファイルの一覧を見る", en: "List files", modes: BOTH },
    Entry { name: "read_file", ja: "ファイルを読む", en: "Read files", modes: BOTH },
    Entry { name: "search_files", ja: "ファイルを探す", en: "Search files", modes: BOTH },
    Entry { name: "write_file", ja: "ファイルを書く", en: "Write files", modes: BOTH },
    Entry { name: "edit_file", ja: "ファイルを書き換える", en: "Edit files", modes: BOTH },
    Entry { name: "move_file", ja: "ファイルを動かす・名前を変える", en: "Move and rename files", modes: BOTH },
    Entry { name: "make_folder", ja: "フォルダを作る", en: "Make folders", modes: BOTH },
    Entry { name: "run_command", ja: "コマンドを動かす（作業モード）", en: "Run commands (work mode)", modes: &[ConversationMode::Work] },
    Entry { name: "web_search", ja: "Web で調べる", en: "Search the web", modes: BOTH },
    Entry { name: "web_fetch", ja: "Web のページを読む", en: "Read web pages", modes: BOTH },
    Entry { name: "search_library", ja: "資料から探す", en: "Search your documents", modes: BOTH },
    Entry { name: "generate_image", ja: "画像をつくる", en: "Make images", modes: BOTH },
    Entry { name: "generate_video", ja: "動画をつくる", en: "Make videos", modes: BOTH },
    Entry { name: "remember", ja: "覚えておく", en: "Remember things", modes: &[ConversationMode::Chat] },
    Entry { name: "clipboard_read", ja: "クリップボードを読む", en: "Read the clipboard", modes: BOTH },
    Entry { name: "clipboard_write", ja: "クリップボードに入れる", en: "Copy to the clipboard", modes: BOTH },
    Entry { name: "use_skill", ja: "スキルを使う", en: "Use skills", modes: BOTH },
    Entry { name: "update_plan", ja: "計画を立てて進める（作業モード）", en: "Plan and track steps (work mode)", modes: &[ConversationMode::Work] },
];

const FILE_TOOLS: &[&str] = &["list_files", "read_file", "search_files", "write_file", "edit_file", "move_file", "make_folder"];

pub fn built_in() -> Vec<Arc<dyn AgentTool>> {
    vec![
        Arc::new(basic::TimeTool::default()),
        Arc::new(basic::CalculateTool::default()),
        Arc::new(files::ListFilesTool::default()),
        Arc::new(files::ReadFileTool::default()),
        Arc::new(files::SearchFilesTool::default()),
        Arc::new(files::WriteFileTool::default()),
        Arc::new(files::EditFileTool::default()),
        Arc::new(files::MoveFileTool::default()),
        Arc::new(files::MakeFolderTool::default()),
        Arc::new(command::RunCommandTool::default()),
        Arc::new(web::WebSearchTool::default()),
        Arc::new(web::WebFetchTool::default()),
        Arc::new(basic::RememberTool::default()),
        Arc::new(basic::ClipboardReadTool::default()),
        Arc::new(basic::ClipboardWriteTool::default()),
        Arc::new(skill::UseSkillTool::default()),
        Arc::new(skill::ReadSkillFileTool::default()),
        Arc::new(basic::UpdatePlanTool::default()),
    ]
}

/// 会話の種類と設定から、使う道具を選ぶ
pub fn tools_for(ctx: &ToolContext, mcp: Vec<Arc<dyn AgentTool>>) -> Vec<Arc<dyn AgentTool>> {
    let cfg = &ctx.config;
    let roots_empty = ctx.roots().is_empty();
    let on = |t: &Arc<dyn AgentTool>| -> bool {
        let name = t.spec().name.as_str();
        if let Some(e) = ENTRIES.iter().find(|e| e.name == name) {
            if !e.modes.contains(&ctx.mode) {
                return false;
            }
        }
        if FILE_TOOLS.contains(&name) && roots_empty {
            return false;
        }
        if name == "run_command" && (ctx.mode != ConversationMode::Work || ctx.workspace.is_none()) {
            return false;
        }
        if name.starts_with("web_") && !cfg.web.enabled {
            return false;
        }
        if name == "remember" && (!cfg.chat.memory || ctx.memory.is_none()) {
            return false;
        }
        if (name == "use_skill" || name == "read_skill_file") && ctx.skills.is_empty() {
            return false;
        }
        // スキルのファイルを読む道具は「スキルを使う」と一緒にオン・オフする
        if name == "read_skill_file" {
            return cfg.agent.enabled.get("use_skill").copied().unwrap_or(true);
        }
        cfg.agent.enabled.get(name).copied().unwrap_or(true)
    };
    let mut out: Vec<Arc<dyn AgentTool>> = built_in().into_iter().filter(on).collect();
    out.extend(mcp.into_iter().filter(|t| cfg.agent.enabled.get(&t.spec().name).copied().unwrap_or(true)));
    out
}
