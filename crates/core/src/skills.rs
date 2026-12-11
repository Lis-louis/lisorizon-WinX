//! スキル：AI への手順書（SKILL.md）。Claude の Agent Skills と同じ形
//!
//! skills/<名前>/SKILL.md の頭に `name` と `description` を書く。
//! はじめは名前と説明だけをモデルに渡し、使うときに本文を読ませる（小さいモデルの文脈を節約する）

use crate::config::{paths, AppConfig};
use serde::Serialize;
use std::path::{Path, PathBuf};

/// 本文の長さの上限（バイト）
pub const MAX_BODY: usize = 32 * 1024;
/// 一覧に載せる説明の長さの上限（文字）
const MAX_DESCRIPTION: usize = 200;
/// はじめの指示に載せる一覧の長さの上限（文字）
const MAX_LIST: usize = 2_000;
/// 付属ファイルの一覧に出す数
const MAX_FILES: usize = 50;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum SkillSource {
    /// すべての会話で使う（%LOCALAPPDATA%\lisorizon-winX\skills）
    User,
    /// 作業フォルダの中のもの（作業モードだけ）
    Workspace,
}

#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct Skill {
    pub name: String,
    pub description: String,
    pub dir: PathBuf,
    pub source: SkillSource,
    /// スクリプト（.py・.ps1 など）が入っている
    pub has_scripts: bool,
}

/// 利用者のスキルの置き場所
pub fn user_dir() -> PathBuf {
    paths::home().join("skills")
}

/// 作業フォルダの中のスキルの置き場所（先にあるほうを優先）
pub fn workspace_dirs(w: &Path) -> Vec<PathBuf> {
    vec![w.join(".lisorizon").join("skills"), w.join(".claude").join("skills")]
}

/// 名前に使える字（英数字・-・_。日本語の名前も許す）
pub fn valid_name(n: &str) -> bool {
    !n.is_empty() && n.chars().count() <= 64 && n.chars().all(|c| c.is_alphanumeric() || c == '-' || c == '_')
}

/// SKILL.md の頭（--- で囲んだところ）と本文を分ける
fn split_front(text: &str) -> (Option<&str>, &str) {
    let t = text.trim_start_matches('\u{feff}');
    let Some(rest) = t.strip_prefix("---") else { return (None, t) };
    let rest = rest.trim_start_matches([' ', '\t']).strip_prefix("\r\n").or_else(|| rest.trim_start_matches([' ', '\t']).strip_prefix('\n'));
    let Some(rest) = rest else { return (None, t) };
    let mut pos = 0;
    for line in rest.split_inclusive('\n') {
        if line.trim_end() == "---" {
            return (Some(&rest[..pos]), &rest[pos + line.len()..]);
        }
        pos += line.len();
    }
    (None, t)
}

/// 頭から 1 つの項目を読む（YAML のうち、よく使う書き方だけ：ふつう・引用符・| と > の複数行）
fn front_value(front: &str, key: &str) -> Option<String> {
    let lines: Vec<&str> = front.lines().collect();
    for (i, line) in lines.iter().enumerate() {
        if line.starts_with([' ', '\t']) {
            continue;
        }
        let Some((k, v)) = line.split_once(':') else { continue };
        if k.trim() != key {
            continue;
        }
        let v = v.trim();
        if v.starts_with('|') || v.starts_with('>') || v.is_empty() {
            let folded = v.starts_with('>') || v.is_empty();
            let block: Vec<&str> = lines[i + 1..].iter().take_while(|l| l.trim().is_empty() || l.starts_with([' ', '\t'])).map(|l| l.trim()).collect();
            let s = if folded { block.join(" ") } else { block.join("\n") };
            return Some(s.trim().to_string()).filter(|s| !s.is_empty());
        }
        let unq = if (v.starts_with('"') && v.ends_with('"') && v.len() >= 2) || (v.starts_with('\'') && v.ends_with('\'') && v.len() >= 2) {
            let inner = &v[1..v.len() - 1];
            if v.starts_with('"') { inner.replace("\\\"", "\"").replace("\\n", "\n") } else { inner.replace("''", "'") }
        } else {
            v.to_string()
        };
        return Some(unq);
    }
    None
}

fn clip(s: &str, n: usize) -> String {
    if s.chars().count() <= n { s.to_string() } else { s.chars().take(n).collect::<String>() + "…" }
}

impl Skill {
    /// フォルダから読む（SKILL.md が無ければ None）
    pub fn load(dir: &Path, source: SkillSource) -> Option<Skill> {
        let text = std::fs::read_to_string(dir.join("SKILL.md")).ok()?;
        let folder = dir.file_name()?.to_string_lossy().to_string();
        let (front, body) = split_front(&text);
        let name = front.and_then(|f| front_value(f, "name")).filter(|n| valid_name(n)).unwrap_or(folder);
        if !valid_name(&name) {
            return None;
        }
        let description = front
            .and_then(|f| front_value(f, "description"))
            .or_else(|| body.lines().map(str::trim).find(|l| !l.is_empty() && !l.starts_with('#')).map(String::from))
            .unwrap_or_default();
        let has_scripts = scripts_in(dir);
        Some(Skill { name, description: clip(description.trim(), MAX_DESCRIPTION), dir: dir.to_path_buf(), source, has_scripts })
    }

    /// SKILL.md の本文（頭を除く）
    pub fn body(&self) -> Result<String, String> {
        let text = std::fs::read_to_string(self.dir.join("SKILL.md")).map_err(|e| e.to_string())?;
        let (_, body) = split_front(&text);
        let body = body.trim();
        Ok(if body.len() > MAX_BODY {
            let mut end = MAX_BODY;
            while !body.is_char_boundary(end) {
                end -= 1;
            }
            format!("{}\n\n[The skill was cut here because it is long.]", &body[..end])
        } else {
            body.to_string()
        })
    }

    /// 付属ファイル（SKILL.md のほか。フォルダからの道すじ、/ で区切る）
    pub fn files(&self) -> Vec<String> {
        let mut out = vec![];
        let mut stack = vec![self.dir.clone()];
        while let Some(d) = stack.pop() {
            let Ok(rd) = std::fs::read_dir(&d) else { continue };
            let mut entries: Vec<_> = rd.filter_map(|e| e.ok()).collect();
            entries.sort_by_key(|e| e.file_name());
            for e in entries {
                let p = e.path();
                let name = e.file_name().to_string_lossy().to_string();
                if name.starts_with('.') {
                    continue;
                }
                if p.is_dir() {
                    stack.push(p);
                } else if let Ok(rel) = p.strip_prefix(&self.dir) {
                    let rel = rel.to_string_lossy().replace('\\', "/");
                    if rel != "SKILL.md" {
                        out.push(rel);
                    }
                }
                if out.len() >= MAX_FILES {
                    return out;
                }
            }
        }
        out.sort();
        out
    }

    /// 付属ファイルの場所（スキルのフォルダの外は許さない）
    pub fn file_path(&self, rel: &str) -> Result<PathBuf, String> {
        let rel = rel.trim().trim_start_matches(['/', '\\']);
        if rel.is_empty() || rel.split(['/', '\\']).any(|c| c == ".." || c.contains(':')) {
            return Err("The path must be inside the skill folder.".into());
        }
        let p = self.dir.join(rel);
        let base = dunce::canonicalize(&self.dir).map_err(|e| e.to_string())?;
        let real = dunce::canonicalize(&p).map_err(|_| format!("{rel} is not in this skill."))?;
        if !real.starts_with(&base) {
            return Err("The path must be inside the skill folder.".into());
        }
        Ok(real)
    }

    /// 呼ばれたときにモデルに渡す文
    pub fn instructions(&self) -> Result<String, String> {
        let body = self.body()?;
        let files = self.files();
        let mut s = format!("# Skill: {}\n\n{}", self.name, body);
        if !files.is_empty() {
            s += &format!("\n\n---\nFiles in this skill (read them with read_skill_file if the steps need them): {}", files.join(", "));
        }
        Ok(s)
    }
}

fn scripts_in(dir: &Path) -> bool {
    const EXT: [&str; 9] = ["py", "ps1", "bat", "cmd", "sh", "js", "mjs", "ts", "exe"];
    let mut stack = vec![dir.to_path_buf()];
    let mut seen = 0;
    while let Some(d) = stack.pop() {
        let Ok(rd) = std::fs::read_dir(&d) else { continue };
        for e in rd.filter_map(|e| e.ok()) {
            seen += 1;
            if seen > 500 {
                return false;
            }
            let p = e.path();
            if p.is_dir() {
                stack.push(p);
            } else if p.extension().and_then(|x| x.to_str()).is_some_and(|x| EXT.iter().any(|e| x.eq_ignore_ascii_case(e))) {
                return true;
            }
        }
    }
    false
}

fn scan_dir(dir: &Path, source: SkillSource, out: &mut Vec<Skill>) {
    let Ok(rd) = std::fs::read_dir(dir) else { return };
    let mut dirs: Vec<PathBuf> = rd.filter_map(|e| e.ok()).map(|e| e.path()).filter(|p| p.is_dir()).collect();
    dirs.sort();
    for d in dirs {
        if let Some(s) = Skill::load(&d, source) {
            if !out.iter().any(|o| o.name == s.name) {
                out.push(s);
            }
        }
    }
}

/// アプリに入っているスキル（名前, SKILL.md）
const BUILTIN: &[(&str, &str)] = &[("build", include_str!("builtin_skills/build.md"))];

/// 入っているスキルを、利用者のスキルの置き場所に 1 回だけ置く（消されたら、もう置かない。手順書が新しくなったら置きなおす）
fn install_builtin() {
    let root = user_dir();
    for (name, text) in BUILTIN {
        let mark = root.join(format!(".builtin-{name}"));
        let version = format!("{:x}", text.len() as u64 * 31 + text.bytes().map(u64::from).sum::<u64>());
        let old = std::fs::read_to_string(&mark).ok();
        if old.as_deref() == Some(version.as_str()) {
            continue;
        }
        let dir = root.join(name);
        let file = dir.join("SKILL.md");
        // 初めてか、前に置いたものがまだあるときだけ（利用者が消したものは戻さない）
        if old.is_none() || file.exists() {
            if std::fs::create_dir_all(&dir).is_ok() {
                let _ = std::fs::write(&file, text);
            }
        }
        let _ = std::fs::write(&mark, version);
    }
}

/// 見つかるスキルすべて（作業フォルダのものを先に。同じ名前は先のものを使う）
pub fn scan(workspace: Option<&Path>) -> Vec<Skill> {
    install_builtin();
    let mut out = vec![];
    if let Some(w) = workspace {
        for d in workspace_dirs(w) {
            scan_dir(&d, SkillSource::Workspace, &mut out);
        }
    }
    scan_dir(&user_dir(), SkillSource::User, &mut out);
    out
}

/// 設定でオンになっているもの
pub fn enabled(config: &AppConfig, workspace: Option<&Path>) -> Vec<Skill> {
    scan(workspace).into_iter().filter(|s| config.agent.skills.get(&s.name).copied().unwrap_or(true)).collect()
}

/// はじめの指示に足す一覧
pub fn prompt_list(skills: &[Skill]) -> String {
    if skills.is_empty() {
        return String::new();
    }
    let mut s = String::from("\n\nSkills (step-by-step guides). When a request matches one, call use_skill with its name first, then follow the guide:");
    for k in skills {
        let line = format!("\n- {}: {}", k.name, k.description);
        if s.len() + line.len() > MAX_LIST {
            s += "\n- …";
            break;
        }
        s += &line;
    }
    s
}

/// 「/名前 頼み」なら、そのスキルと残りの文を返す
pub fn invoked<'a>(text: &'a str, skills: &'a [Skill]) -> Option<(&'a Skill, &'a str)> {
    let t = text.trim_start();
    let rest = t.strip_prefix('/')?;
    let (name, after) = match rest.find(char::is_whitespace) {
        Some(i) => (&rest[..i], rest[i..].trim_start()),
        None => (rest, ""),
    };
    skills.iter().find(|s| s.name == name).map(|s| (s, after))
}

/// 発言が「/名前」で始まっていれば、スキルの手順書を添えて、残りの文を発言にする。添えたら true
pub fn attach(m: &mut crate::conversation::StoredMessage, skills: &[Skill]) -> Result<bool, String> {
    let Some((k, rest)) = invoked(&m.text, skills) else { return Ok(false) };
    let instructions = k.instructions()?;
    let name = k.name.clone();
    m.text = rest.to_string();
    m.skill = Some(crate::conversation::SkillUse { name, instructions });
    Ok(true)
}

// MARK: 入れる・消す

/// フォルダ（SKILL.md を含む）・SKILL.md・.zip から、利用者のスキルとして入れる
pub fn import(src: &Path) -> Result<Skill, String> {
    let root = user_dir();
    std::fs::create_dir_all(&root).map_err(|e| e.to_string())?;
    let is_zip = src.extension().and_then(|e| e.to_str()).is_some_and(|e| e.eq_ignore_ascii_case("zip") || e.eq_ignore_ascii_case("skill"));
    if is_zip {
        return import_zip(src, &root);
    }
    let dir = if src.is_file() {
        if !src.file_name().is_some_and(|n| n.to_string_lossy().eq_ignore_ascii_case("SKILL.md")) {
            return Err(crate::lang::say("SKILL.md・スキルのフォルダ・.zip を選んでください。", "Choose a SKILL.md, a skill folder or a .zip."));
        }
        src.parent().ok_or("no folder")?.to_path_buf()
    } else {
        src.to_path_buf()
    };
    let skill = Skill::load(&dir, SkillSource::User).ok_or_else(|| crate::lang::say("SKILL.md が見つかりません。", "No SKILL.md found."))?;
    let target = root.join(&skill.name);
    if dunce::canonicalize(&dir).ok() == dunce::canonicalize(&target).ok() {
        return Ok(skill);
    }
    if target.exists() {
        std::fs::remove_dir_all(&target).map_err(|e| e.to_string())?;
    }
    copy_dir(&dir, &target, 0)?;
    Skill::load(&target, SkillSource::User).ok_or_else(|| "copy failed".into())
}

fn copy_dir(from: &Path, to: &Path, depth: usize) -> Result<(), String> {
    if depth > 8 {
        return Ok(());
    }
    std::fs::create_dir_all(to).map_err(|e| e.to_string())?;
    for e in std::fs::read_dir(from).map_err(|e| e.to_string())?.filter_map(|e| e.ok()) {
        let ft = e.file_type().map_err(|e| e.to_string())?;
        if ft.is_symlink() {
            continue;
        }
        let dest = to.join(e.file_name());
        if ft.is_dir() {
            copy_dir(&e.path(), &dest, depth + 1)?;
        } else {
            std::fs::copy(e.path(), &dest).map_err(|e| e.to_string())?;
        }
    }
    Ok(())
}

fn import_zip(src: &Path, root: &Path) -> Result<Skill, String> {
    let f = std::fs::File::open(src).map_err(|e| e.to_string())?;
    let mut z = zip::ZipArchive::new(f).map_err(|e| e.to_string())?;
    // SKILL.md のある場所（一番浅いもの）を根にする
    let mut prefix: Option<String> = None;
    for i in 0..z.len() {
        let name = z.by_index(i).map_err(|e| e.to_string())?.name().replace('\\', "/");
        if name == "SKILL.md" || name.ends_with("/SKILL.md") {
            let p = name[..name.len() - "SKILL.md".len()].to_string();
            if prefix.as_ref().map_or(true, |q| p.len() < q.len()) {
                prefix = Some(p);
            }
        }
    }
    let prefix = prefix.ok_or_else(|| crate::lang::say("zip の中に SKILL.md が見つかりません。", "No SKILL.md in the zip."))?;
    let tmp = root.join(format!(".import-{}", uuid::Uuid::new_v4().simple()));
    let mut total: u64 = 0;
    let result = (|| -> Result<Skill, String> {
        for i in 0..z.len() {
            let mut entry = z.by_index(i).map_err(|e| e.to_string())?;
            let name = entry.name().replace('\\', "/");
            let Some(rel) = name.strip_prefix(&prefix) else { continue };
            if rel.is_empty() || entry.is_dir() {
                continue;
            }
            if entry.enclosed_name().is_none() {
                continue;
            }
            if rel.split('/').any(|c| c == ".." || c.contains(':')) {
                continue;
            }
            total += entry.size();
            if total > 200 * 1024 * 1024 {
                return Err(crate::lang::say("zip が大きすぎます。", "The zip is too large."));
            }
            let out = tmp.join(rel);
            if let Some(d) = out.parent() {
                std::fs::create_dir_all(d).map_err(|e| e.to_string())?;
            }
            let mut w = std::fs::File::create(&out).map_err(|e| e.to_string())?;
            std::io::copy(&mut entry, &mut w).map_err(|e| e.to_string())?;
        }
        let skill = Skill::load(&tmp, SkillSource::User).ok_or_else(|| crate::lang::say("SKILL.md が読めません。", "Could not read SKILL.md."))?;
        // 名前が決まらない（フォルダ名が一時の名前）ときは zip の名前を使う
        let name = if skill.name.starts_with(".import-") || !valid_name(&skill.name) {
            src.file_stem().map(|s| s.to_string_lossy().to_string()).filter(|n| valid_name(n)).ok_or("bad name")?
        } else {
            skill.name.clone()
        };
        let target = root.join(&name);
        if target.exists() {
            std::fs::remove_dir_all(&target).map_err(|e| e.to_string())?;
        }
        std::fs::rename(&tmp, &target).map_err(|e| e.to_string())?;
        Skill::load(&target, SkillSource::User).ok_or_else(|| "import failed".into())
    })();
    if tmp.exists() {
        let _ = std::fs::remove_dir_all(&tmp);
    }
    result
}

/// 利用者のスキルを消す
pub fn delete(name: &str) -> Result<(), String> {
    if !valid_name(name) {
        return Err("bad name".into());
    }
    let s = scan(None).into_iter().find(|s| s.name == name).ok_or("not found")?;
    std::fs::remove_dir_all(&s.dir).map_err(|e| e.to_string())
}

/// 新しいスキルのひな形を作る
pub fn create(name: &str, description: &str, body: &str) -> Result<Skill, String> {
    if !valid_name(name) {
        return Err(crate::lang::say("名前には英数字・-・_ だけを使えます。", "Use only letters, digits, - and _ in the name."));
    }
    let dir = user_dir().join(name);
    if dir.exists() {
        return Err(crate::lang::say("同じ名前のスキルがあります。", "A skill with that name exists."));
    }
    std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    let desc = description.replace('\n', " ");
    let text = format!("---\nname: {name}\ndescription: {}\n---\n\n{}\n", yaml_quote(desc.trim()), body.trim());
    std::fs::write(dir.join("SKILL.md"), text).map_err(|e| e.to_string())?;
    Skill::load(&dir, SkillSource::User).ok_or_else(|| "create failed".into())
}

fn yaml_quote(s: &str) -> String {
    format!("\"{}\"", s.replace('\\', "\\\\").replace('"', "\\\""))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn write(dir: &Path, text: &str) {
        std::fs::create_dir_all(dir).unwrap();
        std::fs::write(dir.join("SKILL.md"), text).unwrap();
    }

    #[test]
    fn reads_front_matter() {
        let t = tempfile::tempdir().unwrap();
        let d = t.path().join("notes");
        write(&d, "---\nname: meeting-notes\ndescription: \"Make minutes: from notes\"\nlicense: MIT\n---\n# Steps\n1. Do it\n");
        std::fs::create_dir_all(d.join("scripts")).unwrap();
        std::fs::write(d.join("scripts/fill.py"), "print(1)").unwrap();
        std::fs::write(d.join("template.md"), "x").unwrap();
        let s = Skill::load(&d, SkillSource::User).unwrap();
        assert_eq!(s.name, "meeting-notes");
        assert_eq!(s.description, "Make minutes: from notes");
        assert!(s.has_scripts);
        assert_eq!(s.body().unwrap(), "# Steps\n1. Do it");
        assert_eq!(s.files(), vec!["scripts/fill.py".to_string(), "template.md".to_string()]);
        assert!(s.file_path("../x").is_err());
        assert!(s.file_path("template.md").is_ok());
        assert!(s.instructions().unwrap().contains("template.md"));
    }

    #[test]
    fn folded_and_missing_front() {
        let t = tempfile::tempdir().unwrap();
        let d = t.path().join("plain");
        write(&d, "---\nname: plain\ndescription: >\n  line one\n  line two\n---\nbody");
        assert_eq!(Skill::load(&d, SkillSource::User).unwrap().description, "line one line two");
        let e = t.path().join("bare");
        write(&e, "# Title\nFirst real line.\n");
        let s = Skill::load(&e, SkillSource::User).unwrap();
        assert_eq!(s.name, "bare");
        assert_eq!(s.description, "First real line.");
    }

    #[test]
    fn slash_and_list() {
        let s = Skill { name: "notes".into(), description: "d".into(), dir: PathBuf::new(), source: SkillSource::User, has_scripts: false };
        let list = vec![s];
        let (k, rest) = invoked("/notes  today's meeting", &list).unwrap();
        assert_eq!(k.name, "notes");
        assert_eq!(rest, "today's meeting");
        assert!(invoked("/other x", &list).is_none());
        assert!(invoked("notes", &list).is_none());
        assert!(prompt_list(&list).contains("- notes: d"));
        assert!(prompt_list(&[]).is_empty());
    }
}
