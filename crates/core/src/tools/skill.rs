//! スキル（手順書）を読む道具

use super::basic::{s, schema};
use crate::agent::{tool_err, AgentTool, ToolContext, ToolError, ToolOutput, ToolRisk, ToolSpec};
use crate::lang::say;
use async_trait::async_trait;
use serde_json::Value;

fn find<'a>(ctx: &'a ToolContext, name: Option<&str>) -> Result<&'a crate::skills::Skill, ToolError> {
    let Some(name) = name.map(|n| n.trim().trim_start_matches('/')) else { return tool_err("name is required.") };
    ctx.skills.iter().find(|k| k.name == name || k.name.eq_ignore_ascii_case(name)).ok_or_else(|| {
        ToolError(format!("There is no skill named {name}. Skills: {}", ctx.skills.iter().map(|k| k.name.as_str()).collect::<Vec<_>>().join(", ")))
    })
}

pub struct UseSkillTool(ToolSpec);
impl Default for UseSkillTool {
    fn default() -> Self {
        UseSkillTool(ToolSpec {
            name: "use_skill".into(),
            description: "Read a skill (a step-by-step guide from the list in your instructions). Call it before doing a task that matches the skill, then follow the guide.".into(),
            parameters: schema(&[("name", "string", "The skill's name.")], &["name"]),
            risk: ToolRisk::Read,
        })
    }
}
#[async_trait]
impl AgentTool for UseSkillTool {
    fn spec(&self) -> &ToolSpec {
        &self.0
    }
    fn summary(&self, a: &Value) -> String {
        format!("{}：{}", say("スキルを使う", "Use skill"), s(a, "name").unwrap_or(""))
    }
    async fn run(&self, a: &Value, ctx: &ToolContext) -> Result<ToolOutput, ToolError> {
        let k = find(ctx, s(a, "name"))?;
        let mut text = k.instructions().map_err(ToolError)?;
        if k.has_scripts {
            text += &if ctx.mode == crate::conversation::ConversationMode::Work {
                format!("\n\nThis skill's folder is {}. You may run its scripts with run_command using full paths.", k.dir.display())
            } else {
                "\n\nScripts in this skill can run only in work mode. Here, do the steps yourself without running them.".to_string()
            };
        }
        Ok(ToolOutput::new(text))
    }
}

pub struct ReadSkillFileTool(ToolSpec);
impl Default for ReadSkillFileTool {
    fn default() -> Self {
        ReadSkillFileTool(ToolSpec {
            name: "read_skill_file".into(),
            description: "Read a file that comes with a skill (a template, reference or example listed by use_skill).".into(),
            parameters: schema(&[("name", "string", "The skill's name."), ("path", "string", "The file, as use_skill listed it.")], &["name", "path"]),
            risk: ToolRisk::Read,
        })
    }
}
#[async_trait]
impl AgentTool for ReadSkillFileTool {
    fn spec(&self) -> &ToolSpec {
        &self.0
    }
    fn summary(&self, a: &Value) -> String {
        format!("{}：{} / {}", say("スキルのファイルを読む", "Read skill file"), s(a, "name").unwrap_or(""), s(a, "path").unwrap_or(""))
    }
    async fn run(&self, a: &Value, ctx: &ToolContext) -> Result<ToolOutput, ToolError> {
        let k = find(ctx, s(a, "name"))?;
        let Some(rel) = s(a, "path") else { return tool_err("path is required.") };
        let p = k.file_path(rel).map_err(ToolError)?;
        let mut text = super::files::access::read_text(&p, super::files::access::MAX_READ)?;
        if k.source == crate::skills::SkillSource::User && ctx.mode == crate::conversation::ConversationMode::Work {
            // 作業モードでスクリプトを動かすときのために、本当の場所を知らせる
            text = format!("(Full path: {})\n{text}", p.display());
        }
        Ok(ToolOutput::new(text))
    }
}
