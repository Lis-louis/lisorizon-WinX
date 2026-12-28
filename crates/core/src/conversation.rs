//! 会話と、覚えておくこと

use crate::config::{paths, ApprovalMode};
use crate::openai::FunctionCall;
use chrono::{DateTime, Utc};
use parking_lot::Mutex;
use serde::{Deserialize, Serialize};
use std::path::PathBuf;
use uuid::Uuid;

/// 会話の種類
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize, Default)]
#[serde(rename_all = "lowercase")]
pub enum ConversationMode {
    /// ふだんの会話（対話と日常の処理）
    #[default]
    Chat,
    /// 作業モード（作業フォルダのファイルとコマンドを使う）
    Work,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum AttachmentKind {
    Text,
    Image,
}

/// 会話に添えたもの
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Attachment {
    pub id: Uuid,
    pub name: String,
    pub kind: AttachmentKind,
    /// 文の中身（文・PDF から取り出したもの）
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub text: Option<String>,
    /// 画像の中身（data: URL）
    #[serde(default, rename = "dataURL", skip_serializing_if = "Option::is_none")]
    pub data_url: Option<String>,
}

impl Attachment {
    pub fn text(name: &str, text: String) -> Self {
        Attachment { id: Uuid::new_v4(), name: name.into(), kind: AttachmentKind::Text, text: Some(text), data_url: None }
    }
    pub fn image(name: &str, data_url: String) -> Self {
        Attachment { id: Uuid::new_v4(), name: name.into(), kind: AttachmentKind::Image, text: None, data_url: Some(data_url) }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ToolStatus {
    Done,
    Denied,
    Failed,
}

/// 道具を使った記録
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ToolUse {
    pub status: ToolStatus,
    /// 人が読む短い説明（「ファイルを読む：notes.txt」など）
    pub summary: String,
    /// 書き換えの差分（あれば）
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub diff: Option<String>,
    /// 作った画像・動画（作ったもののフォルダの中の名前）
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub images: Vec<String>,
}

/// 会話の 1 つの発言
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StoredMessage {
    pub id: Uuid,
    /// user・assistant・tool
    pub role: String,
    pub text: String,
    #[serde(default)]
    pub thinking: String,
    #[serde(default)]
    pub tool_calls: Vec<FunctionCall>,
    #[serde(default, rename = "toolCallID", skip_serializing_if = "Option::is_none")]
    pub tool_call_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tool_name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tool_use: Option<ToolUse>,
    #[serde(default)]
    pub attachments: Vec<Attachment>,
    /// 要約に入れたので、モデルには渡さない
    #[serde(default)]
    pub compacted: bool,
    /// 「/名前」で呼んだスキル（利用者の発言だけ）
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub skill: Option<SkillUse>,
    pub date: DateTime<Utc>,
}

/// 発言で呼んだスキル。呼んだときの手順書を残す（あとでスキルが変わっても会話は同じに読める）
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct SkillUse {
    pub name: String,
    pub instructions: String,
}

impl StoredMessage {
    pub fn new(role: &str, text: impl Into<String>) -> Self {
        StoredMessage {
            id: Uuid::new_v4(),
            role: role.into(),
            text: text.into(),
            thinking: String::new(),
            tool_calls: vec![],
            tool_call_id: None,
            tool_name: None,
            tool_use: None,
            attachments: vec![],
            compacted: false,
            skill: None,
            date: Utc::now(),
        }
    }
    pub fn user(text: impl Into<String>, attachments: Vec<Attachment>) -> Self {
        let mut m = Self::new("user", text);
        m.attachments = attachments;
        m
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Conversation {
    pub id: Uuid,
    pub title: String,
    pub created: DateTime<Utc>,
    pub updated: DateTime<Utc>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    #[serde(default)]
    pub mode: ConversationMode,
    /// 作業モードの作業フォルダ
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub workspace: Option<String>,
    /// 道具を使うか（None なら設定に従う）
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tools: Option<bool>,
    /// 許す範囲（None なら設定に従う）
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub approval: Option<ApprovalMode>,
    /// 縮めた部分の要約
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub summary: Option<String>,
    /// 入っているプロジェクト
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub project: Option<Uuid>,
    #[serde(default)]
    pub messages: Vec<StoredMessage>,
}

impl Default for Conversation {
    fn default() -> Self {
        Conversation::new(ConversationMode::Chat, None, None)
    }
}

impl Conversation {
    pub fn new(mode: ConversationMode, model: Option<String>, workspace: Option<String>) -> Self {
        let now = Utc::now();
        Conversation { id: Uuid::new_v4(), title: String::new(), created: now, updated: now, model, mode, workspace, tools: None, approval: None, summary: None, project: None, messages: vec![] }
    }

    /// Markdown に書き出す（考えた過程は入れない）
    pub fn to_markdown(&self) -> String {
        use crate::lang::say;
        let title = if self.title.is_empty() { say("（無題）", "(Untitled)") } else { self.title.clone() };
        let mut s = format!("# {title}\n\n");
        let local = self.created.with_timezone(&chrono::Local);
        s += &format!("- {}: {}\n", say("日時", "Date"), local.format("%Y-%m-%d %H:%M"));
        if let Some(m) = &self.model {
            s += &format!("- {}: {m}\n", say("モデル", "Model"));
        }
        if self.mode == ConversationMode::Work {
            s += &format!("- {}: {}\n", say("作業フォルダ", "Work folder"), self.workspace.clone().unwrap_or_default());
        }
        if let Some(sum) = self.summary.as_ref().filter(|x| !x.is_empty()) {
            s += &format!("\n> {}\n>\n> {}\n", say("ここより前の会話の要約：", "Summary of earlier messages:"), sum.replace('\n', "\n> "));
        }
        for m in self.messages.iter().filter(|m| !m.compacted) {
            match m.role.as_str() {
                "user" => {
                    s += &format!("\n---\n\n**{}**", say("あなた", "You"));
                    if let Some(k) = &m.skill {
                        s += &format!(" `/{}`", k.name);
                    }
                    s += "\n\n";
                    for a in &m.attachments {
                        s += &format!("📎 {}\n\n", a.name);
                    }
                    s += &m.text;
                    s += "\n";
                }
                "assistant" => {
                    if m.text.trim().is_empty() {
                        continue;
                    }
                    s += &format!("\n**lisorizon**\n\n{}\n", m.text);
                }
                "tool" => {
                    let (sum, st) = m.tool_use.as_ref().map(|u| (u.summary.clone(), u.status)).unwrap_or((m.tool_name.clone().unwrap_or_default(), ToolStatus::Done));
                    let mark: String = match st {
                        ToolStatus::Done => "✓".into(),
                        ToolStatus::Denied => say("（断った）", "(denied)"),
                        ToolStatus::Failed => say("（失敗）", "(failed)"),
                    };
                    s += &format!("\n> 🔧 {sum} {mark}\n");
                }
                _ => {}
            }
        }
        s
    }

    /// 最初の発言から題を作る
    pub fn title_from(text: &str) -> String {
        let line = text.lines().next().unwrap_or(text).trim();
        if line.chars().count() > 40 { line.chars().take(40).collect::<String>() + "…" } else { line.to_string() }
    }
}

/// 一覧に出す分
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ConversationHeader {
    pub id: Uuid,
    pub title: String,
    pub updated: DateTime<Utc>,
    pub mode: ConversationMode,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub project: Option<Uuid>,
}

/// 会話を 1 つずつ JSON のファイルにして保存する
pub struct ConversationStore {
    pub directory: PathBuf,
    lock: Mutex<()>,
}

impl Default for ConversationStore {
    fn default() -> Self {
        Self::new(paths::conversations())
    }
}

impl ConversationStore {
    pub fn new(directory: PathBuf) -> Self {
        ConversationStore { directory, lock: Mutex::new(()) }
    }

    fn file(&self, id: &Uuid) -> PathBuf {
        self.directory.join(format!("{}.json", id.to_string().to_uppercase()))
    }

    pub fn save(&self, c: &Conversation) -> std::io::Result<()> {
        let data = serde_json::to_vec(c).map_err(std::io::Error::other)?;
        let _g = self.lock.lock();
        paths::write_private(&data, &self.file(&c.id))
    }
    pub fn load(&self, id: &Uuid) -> Option<Conversation> {
        let _g = self.lock.lock();
        let d = std::fs::read(self.file(id)).ok()?;
        serde_json::from_slice(&d).ok()
    }
    pub fn delete(&self, id: &Uuid) {
        let _g = self.lock.lock();
        let _ = std::fs::remove_file(self.file(id));
    }

    /// 新しい順。query があれば、題か中身にそれを含むものだけ
    pub fn list(&self, query: &str) -> Vec<ConversationHeader> {
        let files: Vec<PathBuf> = {
            let _g = self.lock.lock();
            std::fs::read_dir(&self.directory).map(|r| r.filter_map(|e| e.ok().map(|e| e.path())).collect()).unwrap_or_default()
        };
        let q = query.trim().to_lowercase();
        let mut out = vec![];
        for f in files {
            if f.extension().and_then(|e| e.to_str()) != Some("json") {
                continue;
            }
            let Ok(d) = std::fs::read(&f) else { continue };
            let Ok(c) = serde_json::from_slice::<Conversation>(&d) else { continue };
            if !q.is_empty() && !c.title.to_lowercase().contains(&q) && !c.messages.iter().any(|m| m.text.to_lowercase().contains(&q)) {
                continue;
            }
            out.push(ConversationHeader { id: c.id, title: c.title, updated: c.updated, mode: c.mode, project: c.project });
        }
        out.sort_by(|a, b| b.updated.cmp(&a.updated));
        out
    }

    /// id の頭の数文字からも探す（CLI 用）
    pub fn find(&self, prefix: &str) -> Option<Conversation> {
        let p = prefix.to_lowercase();
        let hits: Vec<_> = self.list("").into_iter().filter(|h| h.id.to_string().starts_with(&p)).collect();
        if hits.len() == 1 { self.load(&hits[0].id) } else { None }
    }
}

/// 覚えておくこと 1 つ
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct MemoryItem {
    pub id: Uuid,
    pub text: String,
    pub created: DateTime<Utc>,
}

/// 利用者が許したことだけを覚える
pub struct MemoryStore {
    pub file: PathBuf,
    lock: Mutex<()>,
}

impl Default for MemoryStore {
    fn default() -> Self {
        Self::new(paths::memory())
    }
}

impl MemoryStore {
    pub fn new(file: PathBuf) -> Self {
        MemoryStore { file, lock: Mutex::new(()) }
    }
    pub fn items(&self) -> Vec<MemoryItem> {
        let _g = self.lock.lock();
        std::fs::read(&self.file).ok().and_then(|d| serde_json::from_slice(&d).ok()).unwrap_or_default()
    }
    pub fn add(&self, text: &str) -> std::io::Result<()> {
        let t = text.trim();
        if t.is_empty() {
            return Ok(());
        }
        let mut all = self.items();
        if all.iter().any(|m| m.text == t) {
            return Ok(());
        }
        all.push(MemoryItem { id: Uuid::new_v4(), text: t.chars().take(500).collect(), created: Utc::now() });
        self.write(&all)
    }
    pub fn remove(&self, id: &Uuid) -> std::io::Result<()> {
        let all: Vec<_> = self.items().into_iter().filter(|m| &m.id != id).collect();
        self.write(&all)
    }
    pub fn remove_all(&self) -> std::io::Result<()> {
        self.write(&[])
    }
    fn write(&self, all: &[MemoryItem]) -> std::io::Result<()> {
        let d = serde_json::to_vec(all).map_err(std::io::Error::other)?;
        let _g = self.lock.lock();
        paths::write_private(&d, &self.file)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn store_lists_and_searches() {
        let dir = tempfile::tempdir().unwrap();
        let s = ConversationStore::new(dir.path().to_path_buf());
        let mut a = Conversation::default();
        a.title = "りんごの話".into();
        a.messages.push(StoredMessage::new("user", "りんごは赤い"));
        s.save(&a).unwrap();
        let mut b = Conversation::default();
        b.title = "Banana".into();
        b.updated = Utc::now() + chrono::Duration::seconds(5);
        s.save(&b).unwrap();
        let all = s.list("");
        assert_eq!(all.len(), 2);
        assert_eq!(all[0].id, b.id);
        assert_eq!(s.list("赤い").len(), 1);
        assert_eq!(s.list("banana").len(), 1);
        assert_eq!(s.load(&a.id).unwrap().messages.len(), 1);
        assert_eq!(s.find(&a.id.to_string()[..8]).unwrap().id, a.id);
        s.delete(&a.id);
        assert_eq!(s.list("").len(), 1);
    }

    #[test]
    fn memory_store() {
        let dir = tempfile::tempdir().unwrap();
        let m = MemoryStore::new(dir.path().join("memory.json"));
        m.add("  好きな色は青  ").unwrap();
        m.add("好きな色は青").unwrap();
        assert_eq!(m.items().len(), 1);
        let id = m.items()[0].id;
        m.remove(&id).unwrap();
        assert!(m.items().is_empty());
    }

    #[test]
    fn titles() {
        assert_eq!(Conversation::title_from("  hello\nworld"), "hello");
        assert_eq!(Conversation::title_from(&"あ".repeat(50)).chars().count(), 41);
    }
}

/// ファイルを会話に添える形にする
pub mod attachments {
    use super::Attachment;
    use base64::Engine as _;
    use std::path::Path;

    /// 文として添える長さの上限（文字）
    pub const MAX_TEXT: usize = 200_000;

    fn image_type(ext: &str) -> Option<&'static str> {
        match ext {
            "png" => Some("image/png"),
            "jpg" | "jpeg" => Some("image/jpeg"),
            "webp" => Some("image/webp"),
            "gif" => Some("image/gif"),
            "bmp" => Some("image/bmp"),
            _ => None,
        }
    }

    pub fn load(path: &Path) -> Result<Attachment, String> {
        let name = path.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default();
        let ext = path.extension().map(|e| e.to_string_lossy().to_lowercase()).unwrap_or_default();
        if let Some(ty) = image_type(&ext) {
            let d = std::fs::read(path).map_err(|e| e.to_string())?;
            if d.len() > crate::openai::MAX_IMAGE_BYTES {
                return Err(crate::lang::say("画像が大きすぎます（20 MB まで）。", "The image is too large (up to 20 MB)."));
            }
            return Ok(Attachment::image(&name, format!("data:{ty};base64,{}", base64::engine::general_purpose::STANDARD.encode(d))));
        }
        let mut text = crate::tools::files::access::read_text(path, 64 * 1024 * 1024).map_err(|e| e.0)?;
        if text.chars().count() > MAX_TEXT {
            text = text.chars().take(MAX_TEXT).collect::<String>() + "\n…(truncated)";
        }
        Ok(Attachment::text(&name, text))
    }
}

#[cfg(test)]
mod export_tests {
    use super::*;

    #[test]
    fn markdown_has_turns_and_tools() {
        let mut c = Conversation::new(ConversationMode::Chat, Some("gemma".into()), None);
        c.title = "Hello".into();
        c.messages.push(StoredMessage::user("hi there", vec![]));
        let mut t = StoredMessage::new("tool", "12:00");
        t.tool_use = Some(ToolUse { status: ToolStatus::Done, summary: "Check the time".into(), diff: None, images: vec![] });
        c.messages.push(t);
        let mut a = StoredMessage::new("assistant", "It is noon.");
        a.thinking = "secret".into();
        c.messages.push(a);
        let md = c.to_markdown();
        assert!(md.starts_with("# Hello\n"));
        assert!(md.contains("gemma") && md.contains("hi there") && md.contains("It is noon.") && md.contains("🔧 Check the time"));
        assert!(!md.contains("secret"));
    }
}
