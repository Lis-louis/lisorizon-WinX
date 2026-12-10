//! フック：利用者が決めたコマンドを、道具を使う前・後や、返事が終わったときに動かす
//!
//! コマンドは PowerShell で動き、標準入力に JSON（何が起きたか）を受け取る。
//! 道具の前のフックが終了コード 2 で終われば、道具を使わずに止める（標準エラーの文を AI に伝える）

use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::path::Path;
use std::process::Stdio;
use std::time::Duration;
use tokio::io::AsyncWriteExt;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub enum HookEvent {
    /// 道具を使う前（終了コード 2 で止められる）
    #[default]
    BeforeTool,
    /// 道具を使った後（終了コード 2 なら、標準エラーの文を結果に足して AI に伝える）
    AfterTool,
    /// 返事が終わったとき
    Stop,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Hook {
    #[serde(default)]
    pub event: HookEvent,
    /// 対象の道具（空か * ならすべて。「,」で区切る。「mcp_*」のように終わりに * で前方一致）
    #[serde(default)]
    pub tools: String,
    pub command: String,
    #[serde(default = "yes")]
    pub enabled: bool,
}
fn yes() -> bool {
    true
}

/// 時間の上限（秒）
const TIMEOUT: u64 = 60;

impl Hook {
    pub fn matches(&self, event: HookEvent, tool: &str) -> bool {
        if !self.enabled || self.event != event || self.command.trim().is_empty() {
            return false;
        }
        let t = self.tools.trim();
        if t.is_empty() || t == "*" || event == HookEvent::Stop {
            return true;
        }
        t.split(',').map(str::trim).filter(|p| !p.is_empty()).any(|p| match p.strip_suffix('*') {
            Some(prefix) => tool.starts_with(prefix),
            None => p == tool,
        })
    }
}

#[derive(Debug, Default, PartialEq)]
pub struct Outcome {
    /// 止める理由（道具の前のフックが 2 で終わった）
    pub blocked: Option<String>,
    /// AI に伝えること（道具の後のフックが 2 で終わった）
    pub feedback: Vec<String>,
}

/// 合うフックを順に動かす
pub async fn run(hooks: &[Hook], event: HookEvent, tool: &str, payload: Value, cwd: Option<&Path>) -> Outcome {
    let mut out = Outcome::default();
    for h in hooks.iter().filter(|h| h.matches(event, tool)) {
        let (code, stderr) = match exec(&h.command, &payload, cwd).await {
            Ok(r) => r,
            Err(e) => {
                tracing::warn!("hook failed: {e}");
                continue;
            }
        };
        if code == 2 {
            let msg = if stderr.trim().is_empty() { "A hook stopped this.".to_string() } else { stderr.trim().to_string() };
            match event {
                HookEvent::BeforeTool => {
                    out.blocked = Some(msg);
                    return out;
                }
                _ => out.feedback.push(msg),
            }
        }
    }
    out
}

/// 何が起きたかを JSON にする
pub fn payload(event: HookEvent, tool: &str, args: &Value, result: Option<&str>, conversation: &str, workspace: Option<&Path>) -> Value {
    let mut v = json!({
        "event": event,
        "tool": tool,
        "arguments": args,
        "conversation": conversation,
        "workspace": workspace.map(|w| w.display().to_string()),
    });
    if let Some(r) = result {
        v["result"] = json!(r.chars().take(20_000).collect::<String>());
    }
    v
}

async fn exec(command: &str, payload: &Value, cwd: Option<&Path>) -> anyhow::Result<(i32, String)> {
    let mut cmd = if cfg!(windows) {
        let mut c = tokio::process::Command::new("powershell.exe");
        c.args(["-NoProfile", "-NonInteractive", "-ExecutionPolicy", "Bypass", "-Command", command]);
        c
    } else {
        let mut c = tokio::process::Command::new("sh");
        c.args(["-c", command]);
        c
    };
    if let Some(d) = cwd.filter(|d| d.is_dir()) {
        cmd.current_dir(d);
    }
    cmd.stdin(Stdio::piped()).stdout(Stdio::null()).stderr(Stdio::piped()).kill_on_drop(true);
    #[cfg(windows)]
    cmd.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
    let mut child = cmd.spawn()?;
    if let Some(mut stdin) = child.stdin.take() {
        let data = payload.to_string();
        let _ = stdin.write_all(data.as_bytes()).await;
    }
    let out = tokio::time::timeout(Duration::from_secs(TIMEOUT), child.wait_with_output()).await.map_err(|_| anyhow::anyhow!("the hook took longer than {TIMEOUT} seconds"))??;
    let stderr = String::from_utf8_lossy(&out.stderr).chars().take(4000).collect();
    Ok((out.status.code().unwrap_or(-1), stderr))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn hook(event: HookEvent, tools: &str, command: &str) -> Hook {
        Hook { event, tools: tools.into(), command: command.into(), enabled: true }
    }

    #[test]
    fn matching() {
        assert!(hook(HookEvent::BeforeTool, "", "x").matches(HookEvent::BeforeTool, "write_file"));
        assert!(hook(HookEvent::BeforeTool, "write_file, edit_file", "x").matches(HookEvent::BeforeTool, "edit_file"));
        assert!(hook(HookEvent::BeforeTool, "github_*", "x").matches(HookEvent::BeforeTool, "github_create_issue"));
        assert!(!hook(HookEvent::BeforeTool, "github_*", "x").matches(HookEvent::BeforeTool, "web_fetch"));
        assert!(!hook(HookEvent::AfterTool, "", "x").matches(HookEvent::BeforeTool, "web_fetch"));
    }

    #[cfg(windows)]
    #[tokio::test]
    async fn blocks_with_exit_code_2() {
        let hooks = vec![
            hook(HookEvent::BeforeTool, "run_command", "$j = [Console]::In.ReadToEnd() | ConvertFrom-Json; if ($j.arguments.command -match 'rm') { [Console]::Error.Write('no deleting'); exit 2 }"),
        ];
        let p = payload(HookEvent::BeforeTool, "run_command", &json!({"command": "rm x"}), None, "c", None);
        let r = run(&hooks, HookEvent::BeforeTool, "run_command", p, None).await;
        assert_eq!(r.blocked.as_deref(), Some("no deleting"));
        let p = payload(HookEvent::BeforeTool, "run_command", &json!({"command": "ls"}), None, "c", None);
        assert_eq!(run(&hooks, HookEvent::BeforeTool, "run_command", p, None).await, Outcome::default());
    }
}
