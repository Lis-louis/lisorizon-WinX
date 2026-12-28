//! ファイルの道具。許したフォルダの中だけを読み書きする

use super::basic::{s, schema};
use crate::agent::{tool_err, AgentTool, ToolContext, ToolError, ToolOutput, ToolRisk, ToolSpec};
use crate::conversation::ConversationMode;
use crate::lang::say;
use async_trait::async_trait;
use serde_json::Value;
use std::path::{Component, Path, PathBuf};

/// 道具がファイルに触れてよいかを決める
pub mod access {
    use super::*;

    /// 実体の道すじ（リンクをたどり、\\?\ を外す）
    pub fn canonical(p: &Path) -> PathBuf {
        dunce::canonicalize(p).unwrap_or_else(|_| normalize(p))
    }

    /// . と .. を取り除く（ファイルが無くてもよい）
    pub fn normalize(p: &Path) -> PathBuf {
        let mut out = PathBuf::new();
        for c in p.components() {
            match c {
                Component::ParentDir => {
                    out.pop();
                }
                Component::CurDir => {}
                c => out.push(c.as_os_str()),
            }
        }
        out
    }

    /// 在る親までリンクをたどり、残りをつなぐ
    pub fn real_path(p: &Path) -> PathBuf {
        let mut head = normalize(p);
        let mut tail: Vec<std::ffi::OsString> = vec![];
        while !head.exists() {
            match (head.file_name().map(|n| n.to_os_string()), head.parent().map(Path::to_path_buf)) {
                (Some(name), Some(parent)) if parent != head => {
                    tail.insert(0, name);
                    head = parent;
                }
                _ => break,
            }
        }
        let mut path = canonical(&head);
        for t in tail {
            path.push(t);
        }
        path
    }

    /// Windows の道すじは大文字と小文字を区別しない
    fn key(p: &Path) -> String {
        p.to_string_lossy().replace('/', "\\").trim_end_matches('\\').to_lowercase()
    }

    pub fn inside(p: &Path, root: &Path) -> bool {
        let (u, r) = (key(p), key(root));
        u == r || u.starts_with(&(r + "\\"))
    }

    /// 道具に渡された道すじを、許した場所の中の道すじにする。外なら失敗
    pub fn resolve(raw: Option<&str>, ctx: &ToolContext, must_exist: bool) -> Result<PathBuf, ToolError> {
        let roots: Vec<PathBuf> = ctx.roots().iter().map(|r| canonical(r)).collect();
        let Some(base) = roots.first() else {
            return tool_err(if ctx.mode == ConversationMode::Work { "No work folder is set." } else { "No folders are allowed. Ask the user to add a folder in Settings → Agent." });
        };
        let raw_text = raw.unwrap_or("").trim();
        let mut path = raw_text.to_string();
        if path.is_empty() || path == "." {
            path = base.to_string_lossy().to_string();
        }
        if let Some(rest) = path.strip_prefix('~') {
            if let Some(home) = std::env::var_os("USERPROFILE") {
                path = format!("{}{}", PathBuf::from(home).display(), rest);
            }
        }
        let p = PathBuf::from(&path);
        let joined = if p.is_absolute() || p.has_root() { p } else { base.join(p) };
        let real = real_path(&joined);
        if !roots.iter().any(|r| inside(&real, r)) {
            return tool_err(format!("{raw_text} is outside the allowed folders ({}).", roots.iter().map(|r| r.display().to_string()).collect::<Vec<_>>().join(", ")));
        }
        if must_exist && !real.exists() {
            return tool_err(format!("{raw_text} does not exist."));
        }
        Ok(real)
    }

    /// 見せるための道すじ（許した場所からの相対。区切りは /）
    pub fn show(p: &Path, ctx: &ToolContext) -> String {
        let p = real_path(p);
        for r in ctx.roots().iter().map(|r| canonical(r)) {
            if inside(&p, &r) {
                let rel = p.to_string_lossy()[r.to_string_lossy().len()..].trim_start_matches(['\\', '/']).replace('\\', "/");
                return if rel.is_empty() { ".".into() } else { rel };
            }
        }
        p.display().to_string()
    }

    /// 文として読む。PDF は文を取り出す
    pub fn read_text(p: &Path, max_bytes: u64) -> Result<String, ToolError> {
        if p.extension().and_then(|e| e.to_str()).map(|e| e.eq_ignore_ascii_case("pdf")).unwrap_or(false) {
            let bytes = std::fs::read(p).map_err(|e| ToolError(e.to_string()))?;
            return pdf_extract::extract_text_from_mem(&bytes).map_err(|_| ToolError("Could not open the PDF.".into()));
        }
        let size = std::fs::metadata(p).map(|m| m.len()).unwrap_or(0);
        if size > max_bytes {
            return tool_err(format!("The file is too large to read ({} KB).", size / 1024));
        }
        let data = std::fs::read(p).map_err(|e| ToolError(e.to_string()))?;
        if data.iter().take(8000).any(|&b| b == 0) {
            return tool_err("This looks like a binary file, not text.");
        }
        Ok(decode_text(&data))
    }

    /// UTF-8 で読めなければ Shift_JIS などの古い文字コードを疑う
    pub fn decode_text(data: &[u8]) -> String {
        let data = data.strip_prefix(&[0xEF, 0xBB, 0xBF]).unwrap_or(data);
        match std::str::from_utf8(data) {
            Ok(s) => s.replace("\r\n", "\n"),
            Err(_) => String::from_utf8_lossy(data).replace("\r\n", "\n"),
        }
    }

    pub const MAX_READ: u64 = 4 * 1024 * 1024;
}

/// 2 つの文の違い（同じ頭と終わりを除いた、真ん中の 1 かたまり）
pub fn diff(before: &str, after: &str, path: &str) -> String {
    let context = 3usize;
    let a: Vec<&str> = before.split('\n').collect();
    let b: Vec<&str> = after.split('\n').collect();
    if a == b {
        return String::new();
    }
    let mut head = 0;
    while head < a.len() && head < b.len() && a[head] == b[head] {
        head += 1;
    }
    let mut tail = 0;
    while tail < a.len() - head && tail < b.len() - head && a[a.len() - 1 - tail] == b[b.len() - 1 - tail] {
        tail += 1;
    }
    let from = head.saturating_sub(context);
    let a_end = a.len() - tail;
    let b_end = b.len() - tail;
    let mut out = vec![
        format!("--- {path}"),
        format!("+++ {path}"),
        format!("@@ -{},{} +{},{} @@", from + 1, a.len().min(a_end + context) - from, from + 1, b.len().min(b_end + context) - from),
    ];
    for l in &a[from..head] {
        out.push(format!(" {l}"));
    }
    for l in &a[head..a_end] {
        out.push(format!("-{l}"));
    }
    for l in &b[head..b_end] {
        out.push(format!("+{l}"));
    }
    for l in &a[a_end..a.len().min(a_end + context)] {
        out.push(format!(" {l}"));
    }
    let lines = out.len();
    if lines > 400 {
        out.truncate(400);
        out.push(format!("… ({} more lines)", lines - 400));
    }
    out.join("\n")
}

fn int(a: &Value, k: &str) -> Option<i64> {
    match a.get(k) {
        Some(Value::Number(n)) => n.as_i64().or_else(|| n.as_f64().map(|f| f as i64)),
        Some(Value::String(s)) => s.parse().ok(),
        _ => None,
    }
}
fn boolean(a: &Value, k: &str) -> Option<bool> {
    match a.get(k) {
        Some(Value::Bool(b)) => Some(*b),
        Some(Value::String(s)) => Some(s == "true"),
        _ => None,
    }
}

const SKIP: [&str; 6] = ["node_modules", ".build", "build", ".git", "target", ".venv"];

fn hidden(p: &Path) -> bool {
    p.file_name().and_then(|n| n.to_str()).map(|n| n.starts_with('.')).unwrap_or(false)
}

/// フォルダの中を順にたどる（隠しファイルと大きな作業用フォルダは飛ばす）
fn walk(dir: &Path, limit: usize, mut visit: impl FnMut(&Path, bool) -> bool) {
    let mut stack = vec![dir.to_path_buf()];
    let mut seen = 0usize;
    while let Some(d) = stack.pop() {
        let Ok(rd) = std::fs::read_dir(&d) else { continue };
        let mut entries: Vec<_> = rd.filter_map(|e| e.ok()).collect();
        entries.sort_by_key(|e| e.file_name());
        let mut dirs = vec![];
        for e in entries {
            let p = e.path();
            if hidden(&p) {
                continue;
            }
            seen += 1;
            if seen > limit {
                return;
            }
            let is_dir = e.file_type().map(|t| t.is_dir()).unwrap_or(false);
            if !visit(&p, is_dir) {
                return;
            }
            if is_dir && !SKIP.contains(&e.file_name().to_string_lossy().as_ref()) {
                dirs.push(p);
            }
        }
        stack.extend(dirs.into_iter().rev());
    }
}

fn human_size(n: u64) -> String {
    let n = n as f64;
    if n < 1000.0 {
        format!("{n} bytes")
    } else if n < 1e6 {
        format!("{:.0} KB", n / 1e3)
    } else if n < 1e9 {
        format!("{:.1} MB", n / 1e6)
    } else {
        format!("{:.2} GB", n / 1e9)
    }
}

pub struct ListFilesTool(ToolSpec);
impl Default for ListFilesTool {
    fn default() -> Self {
        ListFilesTool(ToolSpec {
            name: "list_files".into(),
            description: "List files and folders in a folder.".into(),
            parameters: schema(&[("path", "string", "Folder to list. Default: the main folder."), ("recursive", "boolean", "Also list subfolders (up to 500 entries).")], &[]),
            risk: ToolRisk::Read,
        })
    }
}
#[async_trait]
impl AgentTool for ListFilesTool {
    fn spec(&self) -> &ToolSpec {
        &self.0
    }
    fn summary(&self, a: &Value) -> String {
        format!("{}：{}", say("一覧を見る", "List"), s(a, "path").unwrap_or("."))
    }
    async fn run(&self, a: &Value, ctx: &ToolContext) -> Result<ToolOutput, ToolError> {
        let dir = access::resolve(s(a, "path"), ctx, true)?;
        let mut out = vec![];
        if boolean(a, "recursive") == Some(true) {
            walk(&dir, 20_000, |p, is_dir| {
                out.push(access::show(p, ctx) + if is_dir { "/" } else { "" });
                out.len() < 500
            });
        } else {
            let mut items: Vec<_> = std::fs::read_dir(&dir).map_err(|e| ToolError(e.to_string()))?.filter_map(|e| e.ok()).filter(|e| !hidden(&e.path())).collect();
            items.sort_by_key(|e| e.file_name());
            for e in items.into_iter().take(500) {
                let name = e.file_name().to_string_lossy().to_string();
                let md = e.metadata().ok();
                if md.as_ref().map(|m| m.is_dir()).unwrap_or(false) {
                    out.push(name + "/");
                } else {
                    out.push(format!("{name} ({})", human_size(md.map(|m| m.len()).unwrap_or(0))));
                }
            }
        }
        Ok(ToolOutput::new(if out.is_empty() { "(empty)".into() } else { out.join("\n") }))
    }
}

pub struct ReadFileTool(ToolSpec);
impl Default for ReadFileTool {
    fn default() -> Self {
        ReadFileTool(ToolSpec {
            name: "read_file".into(),
            description: "Read a text or PDF file. Long files can be read in parts with offset and limit (line numbers).".into(),
            parameters: schema(&[("path", "string", "File to read."), ("offset", "integer", "First line (1-based)."), ("limit", "integer", "Number of lines (default 400).")], &["path"]),
            risk: ToolRisk::Read,
        })
    }
}
#[async_trait]
impl AgentTool for ReadFileTool {
    fn spec(&self) -> &ToolSpec {
        &self.0
    }
    fn summary(&self, a: &Value) -> String {
        format!("{}：{}", say("読む", "Read"), s(a, "path").unwrap_or(""))
    }
    async fn run(&self, a: &Value, ctx: &ToolContext) -> Result<ToolOutput, ToolError> {
        let p = access::resolve(s(a, "path"), ctx, true)?;
        let text = access::read_text(&p, access::MAX_READ)?;
        let lines: Vec<&str> = text.split('\n').collect();
        let start = int(a, "offset").unwrap_or(1).max(1) as usize;
        let count = int(a, "limit").unwrap_or(400).clamp(1, 2000) as usize;
        if start > lines.len() {
            return Ok(ToolOutput::new(format!("(the file has {} lines)", lines.len())));
        }
        let end = lines.len().min(start - 1 + count);
        let mut out = (start..=end).map(|i| format!("{i}\t{}", lines[i - 1])).collect::<Vec<_>>().join("\n");
        if end < lines.len() {
            out += &format!("\n…({} more lines; use offset {})", lines.len() - end, end + 1);
        }
        Ok(ToolOutput::new(out))
    }
}

pub struct SearchFilesTool(ToolSpec);
impl Default for SearchFilesTool {
    fn default() -> Self {
        SearchFilesTool(ToolSpec {
            name: "search_files".into(),
            description: "Find files whose name contains a text, or (with content: true) whose contents contain it.".into(),
            parameters: schema(&[("query", "string", "Text to look for (case-insensitive)."), ("path", "string", "Folder to search."), ("content", "boolean", "Search inside text files instead of names.")], &["query"]),
            risk: ToolRisk::Read,
        })
    }
}
#[async_trait]
impl AgentTool for SearchFilesTool {
    fn spec(&self) -> &ToolSpec {
        &self.0
    }
    fn summary(&self, a: &Value) -> String {
        format!("{}：{}", say("探す", "Search"), s(a, "query").unwrap_or(""))
    }
    async fn run(&self, a: &Value, ctx: &ToolContext) -> Result<ToolOutput, ToolError> {
        let Some(q) = s(a, "query").filter(|q| !q.is_empty()).map(str::to_lowercase) else { return tool_err("query is required.") };
        let dir = access::resolve(s(a, "path"), ctx, true)?;
        let inside = boolean(a, "content") == Some(true);
        let ctx2 = ctx.clone();
        let hits = tokio::task::spawn_blocking(move || {
            let mut hits = vec![];
            walk(&dir, 20_000, |p, is_dir| {
                let name = p.file_name().map(|n| n.to_string_lossy().to_lowercase()).unwrap_or_default();
                if !inside {
                    if name.contains(&q) {
                        hits.push(access::show(p, &ctx2));
                    }
                    return hits.len() < 100;
                }
                if is_dir {
                    return true;
                }
                let Ok(md) = std::fs::metadata(p) else { return true };
                if md.len() >= 1_000_000 {
                    return true;
                }
                let Ok(d) = std::fs::read(p) else { return true };
                if d.iter().take(4000).any(|&b| b == 0) {
                    return true;
                }
                for (i, line) in access::decode_text(&d).split('\n').enumerate() {
                    if line.to_lowercase().contains(&q) {
                        hits.push(format!("{}:{}: {}", access::show(p, &ctx2), i + 1, line.trim().chars().take(200).collect::<String>()));
                        if hits.len() >= 100 {
                            break;
                        }
                    }
                }
                hits.len() < 100
            });
            hits
        })
        .await
        .map_err(|e| ToolError(e.to_string()))?;
        Ok(ToolOutput::new(if hits.is_empty() { "No matches.".into() } else { hits.join("\n") }))
    }
}

pub struct WriteFileTool(ToolSpec);
impl Default for WriteFileTool {
    fn default() -> Self {
        WriteFileTool(ToolSpec {
            name: "write_file".into(),
            description: "Create a file, or replace a whole file, with the given text.".into(),
            parameters: schema(&[("path", "string", "File to write."), ("content", "string", "The full new text.")], &["path", "content"]),
            risk: ToolRisk::Write,
        })
    }
}
#[async_trait]
impl AgentTool for WriteFileTool {
    fn spec(&self) -> &ToolSpec {
        &self.0
    }
    fn summary(&self, a: &Value) -> String {
        format!("{}：{}", say("書く", "Write"), s(a, "path").unwrap_or(""))
    }
    async fn preview(&self, a: &Value, ctx: &ToolContext) -> Option<String> {
        let p = access::resolve(s(a, "path"), ctx, false).ok()?;
        let before = access::read_text(&p, access::MAX_READ).unwrap_or_default();
        Some(diff(&before, s(a, "content").unwrap_or(""), &access::show(&p, ctx)))
    }
    async fn run(&self, a: &Value, ctx: &ToolContext) -> Result<ToolOutput, ToolError> {
        let p = access::resolve(s(a, "path"), ctx, false)?;
        let Some(content) = s(a, "content") else { return tool_err("content is required.") };
        let before = access::read_text(&p, access::MAX_READ).unwrap_or_default();
        if let Some(r) = &ctx.checkpoint {
            r.before_write(&p);
        }
        if let Some(dir) = p.parent() {
            std::fs::create_dir_all(dir).map_err(|e| ToolError(e.to_string()))?;
        }
        crate::config::paths::write_private(content.as_bytes(), &p).map_err(|e| ToolError(e.to_string()))?;
        let shown = access::show(&p, ctx);
        Ok(ToolOutput { text: format!("Wrote {shown} ({} lines).", content.split('\n').count()), diff: Some(diff(&before, content, &shown)), ..Default::default() })
    }
}

pub struct EditFileTool(ToolSpec);
impl Default for EditFileTool {
    fn default() -> Self {
        EditFileTool(ToolSpec {
            name: "edit_file".into(),
            description: "Change part of a file: replace old_text (must appear exactly once) with new_text.".into(),
            parameters: schema(&[("path", "string", "File to change."), ("old_text", "string", "The exact text to replace."), ("new_text", "string", "The text to put in its place.")], &["path", "old_text", "new_text"]),
            risk: ToolRisk::Write,
        })
    }
}
impl EditFileTool {
    fn apply(&self, a: &Value, ctx: &ToolContext) -> Result<(PathBuf, String, String, bool), ToolError> {
        let p = access::resolve(s(a, "path"), ctx, true)?;
        let (Some(old), Some(new)) = (s(a, "old_text").filter(|o| !o.is_empty()), s(a, "new_text")) else { return tool_err("old_text and new_text are required.") };
        let raw = std::fs::read(&p).map_err(|e| ToolError(e.to_string()))?;
        let crlf = raw.windows(2).any(|w| w == b"\r\n");
        let before = access::read_text(&p, access::MAX_READ)?;
        let old = old.replace("\r\n", "\n");
        let n = before.matches(&old).count();
        if n != 1 {
            return tool_err(if n == 0 { "old_text was not found. Read the file again and copy the text exactly.".to_string() } else { format!("old_text appears {n} times. Include more surrounding text.") });
        }
        let after = before.replacen(&old, &new.replace("\r\n", "\n"), 1);
        Ok((p, before, after, crlf))
    }
}
#[async_trait]
impl AgentTool for EditFileTool {
    fn spec(&self) -> &ToolSpec {
        &self.0
    }
    fn summary(&self, a: &Value) -> String {
        format!("{}：{}", say("書き換える", "Edit"), s(a, "path").unwrap_or(""))
    }
    async fn preview(&self, a: &Value, ctx: &ToolContext) -> Option<String> {
        let (p, b, c, _) = self.apply(a, ctx).ok()?;
        Some(diff(&b, &c, &access::show(&p, ctx)))
    }
    async fn run(&self, a: &Value, ctx: &ToolContext) -> Result<ToolOutput, ToolError> {
        let (p, before, after, crlf) = self.apply(a, ctx)?;
        // もとの改行の形（CRLF）を保つ
        let data = if crlf { after.replace('\n', "\r\n") } else { after.clone() };
        if let Some(r) = &ctx.checkpoint {
            r.before_write(&p);
        }
        crate::config::paths::write_private(data.as_bytes(), &p).map_err(|e| ToolError(e.to_string()))?;
        let shown = access::show(&p, ctx);
        Ok(ToolOutput { text: format!("Edited {shown}."), diff: Some(diff(&before, &after, &shown)), ..Default::default() })
    }
}

pub struct MoveFileTool(ToolSpec);
impl Default for MoveFileTool {
    fn default() -> Self {
        MoveFileTool(ToolSpec {
            name: "move_file".into(),
            description: "Move or rename a file or folder. Missing folders on the way are created. Never overwrites.".into(),
            parameters: schema(&[("from", "string", "What to move."), ("to", "string", "The new path.")], &["from", "to"]),
            risk: ToolRisk::Write,
        })
    }
}
#[async_trait]
impl AgentTool for MoveFileTool {
    fn spec(&self) -> &ToolSpec {
        &self.0
    }
    fn summary(&self, a: &Value) -> String {
        format!("{}：{} → {}", say("動かす", "Move"), s(a, "from").unwrap_or(""), s(a, "to").unwrap_or(""))
    }
    async fn run(&self, a: &Value, ctx: &ToolContext) -> Result<ToolOutput, ToolError> {
        let from = access::resolve(s(a, "from"), ctx, true)?;
        let to = access::resolve(s(a, "to"), ctx, false)?;
        if to.exists() {
            return tool_err(format!("{} already exists.", s(a, "to").unwrap_or("")));
        }
        if let Some(r) = &ctx.checkpoint {
            r.before_move(&from, &to);
        }
        if let Some(dir) = to.parent() {
            std::fs::create_dir_all(dir).map_err(|e| ToolError(e.to_string()))?;
        }
        std::fs::rename(&from, &to).map_err(|e| ToolError(e.to_string()))?;
        Ok(ToolOutput::new(format!("Moved {} to {}.", access::show(&from, ctx), access::show(&to, ctx))))
    }
}

pub struct MakeFolderTool(ToolSpec);
impl Default for MakeFolderTool {
    fn default() -> Self {
        MakeFolderTool(ToolSpec {
            name: "make_folder".into(),
            description: "Create a folder (and any missing parent folders).".into(),
            parameters: schema(&[("path", "string", "Folder to create.")], &["path"]),
            risk: ToolRisk::Write,
        })
    }
}
#[async_trait]
impl AgentTool for MakeFolderTool {
    fn spec(&self) -> &ToolSpec {
        &self.0
    }
    fn summary(&self, a: &Value) -> String {
        format!("{}：{}", say("フォルダを作る", "Make folder"), s(a, "path").unwrap_or(""))
    }
    async fn run(&self, a: &Value, ctx: &ToolContext) -> Result<ToolOutput, ToolError> {
        let p = access::resolve(s(a, "path"), ctx, false)?;
        if let Some(r) = &ctx.checkpoint {
            r.before_make_dir(&p);
        }
        std::fs::create_dir_all(&p).map_err(|e| ToolError(e.to_string()))?;
        Ok(ToolOutput::new(format!("Created {}.", access::show(&p, ctx))))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::AppConfig;
    use serde_json::json;

    fn ctx(dir: &Path) -> ToolContext {
        ToolContext { mode: ConversationMode::Work, workspace: Some(dir.to_path_buf()), config: AppConfig::default(), ..Default::default() }
    }

    #[tokio::test]
    async fn stays_inside_the_folder() {
        let dir = tempfile::tempdir().unwrap();
        let c = ctx(dir.path());
        std::fs::write(dir.path().join("a.txt"), "one\r\ntwo\r\nthree\r\n").unwrap();
        assert!(access::resolve(Some("a.txt"), &c, true).is_ok());
        assert!(access::resolve(Some("..\\x.txt"), &c, false).is_err());
        assert!(access::resolve(Some("C:\\Windows\\win.ini"), &c, false).is_err());
        assert!(access::resolve(Some("sub/../../x"), &c, false).is_err());
        assert_eq!(access::show(&dir.path().join("sub").join("b.txt"), &c), "sub/b.txt");

        let out = ReadFileTool::default().run(&json!({"path": "a.txt"}), &c).await.unwrap();
        assert_eq!(out.text, "1\tone\n2\ttwo\n3\tthree\n4\t");
        let e = EditFileTool::default().run(&json!({"path": "a.txt", "old_text": "two", "new_text": "2"}), &c).await.unwrap();
        assert!(e.diff.unwrap().contains("-two\n+2"));
        assert_eq!(std::fs::read_to_string(dir.path().join("a.txt")).unwrap(), "one\r\n2\r\nthree\r\n");
        WriteFileTool::default().run(&json!({"path": "deep/new.txt", "content": "hi"}), &c).await.unwrap();
        MoveFileTool::default().run(&json!({"from": "deep/new.txt", "to": "moved.txt"}), &c).await.unwrap();
        assert!(MoveFileTool::default().run(&json!({"from": "a.txt", "to": "moved.txt"}), &c).await.is_err());
        let found = SearchFilesTool::default().run(&json!({"query": "THREE", "content": true}), &c).await.unwrap();
        assert!(found.text.contains("a.txt:3: three"), "{}", found.text);
        let list = ListFilesTool::default().run(&json!({"recursive": true}), &c).await.unwrap();
        assert!(list.text.contains("deep/") && list.text.contains("moved.txt"), "{}", list.text);
    }

    #[test]
    fn diffs() {
        let d = diff("a\nb\nc\n", "a\nB\nc\n", "x");
        assert_eq!(d, "--- x\n+++ x\n@@ -1,4 +1,4 @@\n a\n-b\n+B\n c\n ");
        assert_eq!(diff("same", "same", "x"), "");
    }
}
