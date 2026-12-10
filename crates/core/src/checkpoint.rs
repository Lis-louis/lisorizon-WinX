//! ファイルの変更の控え（チェックポイント）
//!
//! 頼みごとに、AI が道具でファイルを変える前の中身を残す。
//! 「この頼みの前に戻す」で、逆の順に戻す。コマンド（run_command）による変更は追えない

use crate::config::paths;
use parking_lot::Mutex;
use serde::{Deserialize, Serialize};
use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use uuid::Uuid;

/// 控えを取るファイルの大きさの上限（これより大きいものは戻せない）
const MAX_BLOB: u64 = 200 * 1024 * 1024;

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(tag = "op", rename_all = "camelCase")]
enum Op {
    /// ファイルを書く前。blob はもとの中身の控え（None はもとは無かった）
    File { path: PathBuf, blob: Option<String>, #[serde(default)] too_large: bool },
    /// 動かした
    Moved { from: PathBuf, to: PathBuf },
    /// 新しく作ったフォルダ
    MadeDir { path: PathBuf },
}

pub fn root() -> PathBuf {
    paths::home().join("checkpoints")
}
fn conv_dir(conv: Uuid) -> PathBuf {
    root().join(conv.to_string())
}
fn turn_dir(conv: Uuid, turn: Uuid) -> PathBuf {
    conv_dir(conv).join(turn.to_string())
}

/// 1 つの頼みのあいだに、変える前の中身を残すもの
pub struct Recorder {
    dir: PathBuf,
    seen: Mutex<HashSet<PathBuf>>,
    ops: Mutex<Vec<Op>>,
}

impl Recorder {
    pub fn new(conv: Uuid, turn: Uuid) -> Arc<Recorder> {
        Self::at(turn_dir(conv, turn))
    }

    fn at(dir: PathBuf) -> Arc<Recorder> {
        let ops = read_ops(&dir);
        Arc::new(Recorder { dir, seen: Mutex::new(HashSet::new()), ops: Mutex::new(ops) })
    }

    fn push(&self, op: Op) {
        let mut ops = self.ops.lock();
        ops.push(op);
        if let Ok(d) = serde_json::to_vec_pretty(&*ops) {
            let _ = std::fs::create_dir_all(&self.dir);
            let _ = paths::write_private(&d, &self.dir.join("manifest.json"));
        }
    }

    /// まだ無いフォルダを、上から順に記す
    fn missing_dirs(&self, dir: Option<&Path>) {
        let Some(dir) = dir else { return };
        let mut missing = vec![];
        let mut d = Some(dir);
        while let Some(x) = d {
            if x.exists() || x.as_os_str().is_empty() {
                break;
            }
            missing.push(x.to_path_buf());
            d = x.parent();
        }
        for m in missing.into_iter().rev() {
            if self.seen.lock().insert(m.clone()) {
                self.push(Op::MadeDir { path: m });
            }
        }
    }

    /// ファイルを書く・書き換える前に呼ぶ
    pub fn before_write(&self, p: &Path) {
        self.missing_dirs(p.parent());
        if !self.seen.lock().insert(p.to_path_buf()) {
            return;
        }
        if p.is_file() {
            let size = std::fs::metadata(p).map(|m| m.len()).unwrap_or(0);
            if size > MAX_BLOB {
                return self.push(Op::File { path: p.to_path_buf(), blob: None, too_large: true });
            }
            let name = format!("{}.bin", self.ops.lock().len());
            let blobs = self.dir.join("blobs");
            let _ = std::fs::create_dir_all(&blobs);
            if std::fs::copy(p, blobs.join(&name)).is_ok() {
                self.push(Op::File { path: p.to_path_buf(), blob: Some(name), too_large: false });
            }
        } else if !p.exists() {
            self.push(Op::File { path: p.to_path_buf(), blob: None, too_large: false });
        }
    }

    /// 動かす前に呼ぶ
    pub fn before_move(&self, from: &Path, to: &Path) {
        self.missing_dirs(to.parent());
        self.push(Op::Moved { from: from.to_path_buf(), to: to.to_path_buf() });
    }

    /// フォルダを作る前に呼ぶ
    pub fn before_make_dir(&self, p: &Path) {
        self.missing_dirs(Some(p));
    }
}

fn read_ops(dir: &Path) -> Vec<Op> {
    std::fs::read(dir.join("manifest.json")).ok().and_then(|d| serde_json::from_slice(&d).ok()).unwrap_or_default()
}

/// 控えのある頼み（発言の id）
pub fn turns(conv: Uuid) -> Vec<Uuid> {
    let Ok(rd) = std::fs::read_dir(conv_dir(conv)) else { return vec![] };
    rd.filter_map(|e| e.ok())
        .filter(|e| !read_ops(&e.path()).is_empty())
        .filter_map(|e| Uuid::parse_str(&e.file_name().to_string_lossy()).ok())
        .collect()
}

/// 戻した結果
#[derive(Debug, Default, PartialEq)]
pub struct Restored {
    /// 戻したファイル・フォルダの数
    pub changed: usize,
    /// 戻せなかったもの
    pub failed: Vec<String>,
}

/// 頼みを新しいものから逆の順に戻し、控えを消す。turns は会話の順（古い順）
pub fn restore(conv: Uuid, turns: &[Uuid]) -> Restored {
    let mut r = Restored::default();
    for turn in turns.iter().rev() {
        let dir = turn_dir(conv, *turn);
        for op in read_ops(&dir).into_iter().rev() {
            match undo(&op, &dir) {
                Ok(true) => r.changed += 1,
                Ok(false) => {}
                Err(e) => r.failed.push(e),
            }
        }
        let _ = std::fs::remove_dir_all(&dir);
    }
    r
}

fn undo(op: &Op, dir: &Path) -> Result<bool, String> {
    let show = |p: &Path| p.display().to_string();
    match op {
        Op::File { path, blob: Some(b), .. } => {
            if let Some(parent) = path.parent() {
                std::fs::create_dir_all(parent).map_err(|e| format!("{}: {e}", show(path)))?;
            }
            std::fs::copy(dir.join("blobs").join(b), path).map_err(|e| format!("{}: {e}", show(path)))?;
            Ok(true)
        }
        Op::File { path, too_large: true, .. } => Err(format!("{}: too large to restore", show(path))),
        Op::File { path, blob: None, .. } => {
            if path.is_file() {
                std::fs::remove_file(path).map_err(|e| format!("{}: {e}", show(path)))?;
                return Ok(true);
            }
            Ok(false)
        }
        Op::Moved { from, to } => {
            if !to.exists() {
                return Ok(false);
            }
            if from.exists() {
                return Err(format!("{}: already exists", show(from)));
            }
            if let Some(parent) = from.parent() {
                let _ = std::fs::create_dir_all(parent);
            }
            std::fs::rename(to, from).map_err(|e| format!("{}: {e}", show(to)))?;
            Ok(true)
        }
        // 空のときだけ消す（あとから人が入れたものは消さない）
        Op::MadeDir { path } => Ok(std::fs::remove_dir(path).is_ok()),
    }
}

/// 控えを捨てる（戻さない）
pub fn discard(conv: Uuid, turns: &[Uuid]) {
    for t in turns {
        let _ = std::fs::remove_dir_all(turn_dir(conv, *t));
    }
}

/// 会話を消したとき
pub fn delete_all(conv: Uuid) {
    let _ = std::fs::remove_dir_all(conv_dir(conv));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn records_and_restores_in_reverse() {
        let t = tempfile::tempdir().unwrap();
        let work = t.path().join("work");
        std::fs::create_dir_all(&work).unwrap();
        let a = work.join("a.txt");
        std::fs::write(&a, "old").unwrap();
        let store = t.path().join("cp");
        // 1 つめの頼み：a を書き換え、new/b.txt を作る
        let r1 = Recorder::at(store.join("t1"));
        r1.before_write(&a);
        std::fs::write(&a, "new").unwrap();
        r1.before_write(&a); // 2 回目は控えない
        std::fs::write(&a, "newer").unwrap();
        let b = work.join("new").join("b.txt");
        r1.before_write(&b);
        std::fs::create_dir_all(b.parent().unwrap()).unwrap();
        std::fs::write(&b, "b").unwrap();
        // 2 つめの頼み：a を c に動かす
        let r2 = Recorder::at(store.join("t2"));
        let c = work.join("c.txt");
        r2.before_move(&a, &c);
        std::fs::rename(&a, &c).unwrap();

        for (dir, want) in [("t2", 1usize), ("t1", 3)] {
            let d = store.join(dir);
            let mut n = 0;
            for op in read_ops(&d).into_iter().rev() {
                if undo(&op, &d).unwrap() {
                    n += 1;
                }
            }
            assert_eq!(n, want, "{dir}");
        }
        assert_eq!(std::fs::read_to_string(&a).unwrap(), "old");
        assert!(!c.exists());
        assert!(!b.exists());
        assert!(!work.join("new").exists());
    }
}
