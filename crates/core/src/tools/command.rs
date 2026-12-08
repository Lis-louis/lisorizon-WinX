//! 作業モードのコマンド（PowerShell を囲いの中で動かす）

use super::basic::s;
use crate::agent::{tool_err, AgentTool, ToolContext, ToolError, ToolOutput, ToolRisk, ToolSpec};
use crate::conversation::ConversationMode;
use crate::lang::say;
use async_trait::async_trait;
use serde_json::{json, Value};

pub struct RunCommandTool(ToolSpec);
impl Default for RunCommandTool {
    fn default() -> Self {
        RunCommandTool(ToolSpec {
            name: "run_command".into(),
            description: "Run a Windows PowerShell command in the work folder, for example to build, test, or use git. It can write only inside the work folder and cannot read the user's other files; the work folder may appear as the drive Work:. Do not start servers or commands that never end.".into(),
            parameters: json!({"type": "object", "properties": {"command": {"type": "string", "description": "The PowerShell command to run."}}, "required": ["command"]}),
            risk: ToolRisk::Execute,
        })
    }
}

#[async_trait]
impl AgentTool for RunCommandTool {
    fn spec(&self) -> &ToolSpec {
        &self.0
    }
    fn summary(&self, a: &Value) -> String {
        format!("{}：{}", say("コマンド", "Command"), s(a, "command").unwrap_or(""))
    }
    async fn preview(&self, a: &Value, _c: &ToolContext) -> Option<String> {
        s(a, "command").map(String::from)
    }
    async fn run(&self, a: &Value, ctx: &ToolContext) -> Result<ToolOutput, ToolError> {
        let Some(cmd) = s(a, "command").filter(|c| !c.trim().is_empty()) else { return tool_err("command is required.") };
        let (ConversationMode::Work, Some(dir)) = (ctx.mode, &ctx.workspace) else { return tool_err("Commands can run only in work mode.") };
        let timeout = ctx.config.agent.command_timeout as u64;
        let r = crate::sandbox::run(cmd, dir, ctx.config.agent.command_network, timeout, 64 * 1024).await.map_err(|e| ToolError(e.to_string()))?;
        let mut out = if r.output.trim().is_empty() { "(no output)".to_string() } else { r.output };
        if r.timed_out {
            out += &format!("\n(stopped: took longer than {timeout} seconds)");
        }
        out += &format!("\n(exit code {})", r.status);
        Ok(ToolOutput::new(out))
    }
}

/// 作業フォルダの変更を点検してもらう（git の差分を添える。git は読むだけなので囲いの外で動かす）
pub async fn review_message(workspace: &std::path::Path, focus: &str) -> crate::conversation::StoredMessage {
    use crate::conversation::{Attachment, StoredMessage};
    let ask = say(
        "このフォルダの、まだコミットしていない変更を点検してください。不具合・抜け・危ないところを、重い順に、ファイルと行を添えて挙げてください。直す必要がなければ、そう言ってください。",
        "Review the uncommitted changes in this folder. List bugs, gaps and risky parts, most serious first, with file and line. If nothing needs fixing, say so.",
    );
    let extra = if focus.trim().is_empty() { String::new() } else { format!("\n{focus}") };
    let dir = workspace.to_path_buf();
    let result = tokio::task::spawn_blocking(move || {
        let git = |args: &[&str]| -> Option<String> {
            let mut c = std::process::Command::new("git");
            c.args(args).current_dir(&dir).env("GIT_PAGER", "cat").env("NO_COLOR", "1");
            #[cfg(windows)]
            {
                use std::os::windows::process::CommandExt;
                c.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
            }
            let o = c.output().ok()?;
            if !o.status.success() {
                return None;
            }
            Some(crate::tools::files::access::decode_text(&o.stdout))
        };
        git(&["rev-parse", "--is-inside-work-tree"])?;
        let status = git(&["status", "--short"]).unwrap_or_default();
        let stat = git(&["diff", "HEAD", "--stat"]).unwrap_or_default();
        let diff = git(&["diff", "HEAD"]).unwrap_or_default();
        Some((status, stat, diff))
    })
    .await
    .ok()
    .flatten();
    match result {
        None => StoredMessage::user(format!("{ask}{extra}\n{}", say("（git の管理下ではないので、必要なファイルを読んで点検してください）", "(This folder is not a git repository; read the relevant files to review.)")), vec![]),
        Some((status, stat, diff)) => {
            if diff.trim().is_empty() && status.trim().is_empty() {
                return StoredMessage::user(format!("{ask}{extra}\n{}", say("（変更は見つかりませんでした）", "(No changes were found.)")), vec![]);
            }
            let mut out = format!("{status}---\n{stat}---\n{diff}");
            if out.chars().count() > 150_000 {
                out = out.chars().take(150_000).collect::<String>() + "\n…(truncated)";
            }
            StoredMessage::user(format!("{ask}{extra}"), vec![Attachment::text("git diff", out)])
        }
    }
}
