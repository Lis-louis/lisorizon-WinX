//! プロジェクト：会話のまとまり。まとまりごとに、AI への指示・資料・モデルを決めておく

use serde::{Deserialize, Serialize};
use std::path::Path;
use uuid::Uuid;

/// 資料として AI に渡す文の長さの上限（文字。すべての資料の合計）
pub const MAX_DOCS: usize = 40_000;

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Project {
    pub id: Uuid,
    pub name: String,
    /// このプロジェクトの会話で、いつも AI に渡す指示
    #[serde(default)]
    pub instructions: String,
    /// 資料（文・PDF のファイルの場所）
    #[serde(default)]
    pub files: Vec<String>,
    /// 使うモデル（読み込んであれば、会話を始めるときに切り替える）
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
}

impl Project {
    pub fn new(name: &str) -> Self {
        Project { id: Uuid::new_v4(), name: name.trim().to_string(), instructions: String::new(), files: vec![], model: None }
    }

    /// はじめの指示に足す文（指示と資料）
    pub fn prompt(&self) -> String {
        let mut s = format!("\n\nThis conversation belongs to the project “{}”.", self.name);
        let ins = self.instructions.trim();
        if !ins.is_empty() {
            s += &format!("\nProject instructions:\n{ins}");
        }
        let mut left = MAX_DOCS;
        let mut docs = vec![];
        for f in &self.files {
            if left < 200 {
                docs.push(format!("[File: {}] (left out: the project files are too long)", name_of(f)));
                continue;
            }
            match crate::conversation::attachments::load(Path::new(f)) {
                Ok(a) => {
                    let Some(text) = a.text else { continue };
                    let cut: String = text.chars().take(left).collect();
                    left -= cut.chars().count();
                    let more = if cut.len() < text.len() { "\n…(cut)" } else { "" };
                    docs.push(format!("[File: {}]\n```\n{cut}{more}\n```", a.name));
                }
                Err(_) => docs.push(format!("[File: {}] (could not be read)", name_of(f))),
            }
        }
        if !docs.is_empty() {
            s += &format!("\nProject reference files. Use them when they help:\n{}", docs.join("\n\n"));
        }
        s
    }
}

fn name_of(p: &str) -> String {
    Path::new(p).file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_else(|| p.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn prompt_has_instructions_and_files() {
        let t = tempfile::tempdir().unwrap();
        let f = t.path().join("terms.md");
        std::fs::write(&f, "Use metric units.").unwrap();
        let mut p = Project::new(" Garden ");
        p.instructions = "Answer as a gardener.".into();
        p.files = vec![f.display().to_string(), t.path().join("missing.txt").display().to_string()];
        let s = p.prompt();
        assert!(s.contains("“Garden”"));
        assert!(s.contains("Answer as a gardener."));
        assert!(s.contains("[File: terms.md]") && s.contains("Use metric units."));
        assert!(s.contains("missing.txt] (could not be read)"));
    }
}
