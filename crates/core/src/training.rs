//! 会話の話し方・答え方の学習（LoRA）：材料の読み取りと点検、設定、できたもの。計算は lisorizon-train（train/）

use regex::Regex;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::collections::HashSet;
use std::io::Read;
use std::path::{Path, PathBuf};

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct Turn {
    pub role: String,
    pub content: String,
}
impl Turn {
    pub fn new(role: &str, content: &str) -> Self {
        Turn { role: role.into(), content: content.into() }
    }
}

/// 会話の例 1 つ。最後は AI の答え
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct Example {
    /// 答えの前までのやり取り
    pub context: Vec<Turn>,
    /// 覚えさせる答え
    pub answer: String,
}

impl Example {
    /// 1 つの会話から、AI の答えごとに 1 つの例を作る
    pub fn from_turns(turns: &[Turn]) -> Vec<Example> {
        (1..turns.len())
            .filter(|&i| turns[i].role == "assistant" && turns[..i].iter().any(|t| t.role == "user"))
            .filter_map(|i| {
                let a = turns[i].content.trim();
                (!a.is_empty()).then(|| Example { context: turns[..i].to_vec(), answer: a.into() })
            })
            .collect()
    }
    fn line(&self) -> String {
        let m: Vec<Value> = self.context.iter().map(|t| (t.role.as_str(), t.content.as_str())).chain([("assistant", self.answer.as_str())]).map(|(r, c)| json!({"role": r, "content": c})).collect();
        json!({ "messages": m }).to_string()
    }
    fn text(&self) -> String {
        self.context.iter().map(|t| t.content.as_str()).chain([self.answer.as_str()]).collect::<Vec<_>>().join("\n")
    }
}

/// 学習の材料
#[derive(Clone, Debug, Default)]
pub struct TrainingSet {
    pub examples: Vec<Example>,
    /// 同じ例が重なっていたので外した数
    pub duplicates: usize,
}

impl TrainingSet {
    /// これより少ないと、覚えずに崩れやすい
    pub const MIN: usize = 10;
    pub const MAX: usize = 5_000;

    pub fn add(&mut self, more: Vec<Example>) {
        let mut seen: HashSet<Example> = self.examples.iter().cloned().collect();
        for e in more {
            if seen.insert(e.clone()) {
                self.examples.push(e);
            } else {
                self.duplicates += 1;
            }
        }
    }

    /// JSONL を読む。1 行に 1 つ：{"messages":[…]}・{"prompt","completion"}・{"instruction","input","output"}。
    /// 読めなかった行の番号（1 から）も返す
    pub fn read(text: &str) -> (Vec<Example>, Vec<usize>) {
        let (mut out, mut bad) = (vec![], vec![]);
        for (i, line) in text.trim_start_matches('\u{feff}').lines().enumerate() {
            if line.trim().is_empty() {
                continue;
            }
            match serde_json::from_str::<Value>(line).ok().and_then(|j| Self::one(&j)).filter(|e| !e.is_empty()) {
                Some(e) => out.extend(e),
                None => bad.push(i + 1),
            }
        }
        (out, bad)
    }

    fn one(j: &Value) -> Option<Vec<Example>> {
        let s = |k: &str| j[k].as_str().filter(|t| !t.trim().is_empty());
        let pair = |p: &str, a: &str| Some(Example::from_turns(&[Turn::new("user", p), Turn::new("assistant", a)]));
        if let Some(list) = j["messages"].as_array() {
            let turns: Option<Vec<Turn>> = list
                .iter()
                .map(|m| {
                    let r = m["role"].as_str().filter(|r| ["system", "user", "assistant"].contains(r))?;
                    Some(Turn::new(r, m["content"].as_str()?))
                })
                .collect();
            return Some(Example::from_turns(&turns?));
        }
        if let (Some(p), Some(a)) = (s("prompt"), s("completion").or_else(|| s("response"))) {
            return pair(p, a);
        }
        if let (Some(p), Some(a)) = (s("instruction"), s("output")) {
            return pair(&s("input").map(|i| format!("{p}\n\n{i}")).unwrap_or_else(|| p.into()), a);
        }
        None
    }

    /// 個人の情報（メール・電話番号・カード番号らしい並び）が入っていそうな例の数
    pub fn personal(&self) -> usize {
        let re = Regex::new(r"[A-Za-z0-9._%+\-]+@[A-Za-z0-9.\-]+\.[A-Za-z]{2,}|(^|[^0-9])0[0-9]{1,3}[-\s][0-9]{2,4}[-\s][0-9]{3,4}([^0-9]|$)|([0-9]{4}[-\s]){3}[0-9]{4}").unwrap();
        self.examples.iter().filter(|e| re.is_match(&e.text())).count()
    }

    /// 学ぶ分と、覚えすぎを見つけるための分（1 割。学習には使わない）に分ける。同じ材料なら、いつも同じ分け方になる
    pub fn split(&self) -> (Vec<Example>, Vec<Example>) {
        let mut v = self.examples.clone();
        v.sort_by_cached_key(|e| hex(&Sha256::digest(e.line().as_bytes())));
        let n = if v.len() < Self::MIN { 0 } else { (v.len() / 10).clamp(2, 50) };
        let train = v.split_off(n);
        (train, v)
    }

    pub fn jsonl(e: &[Example]) -> Vec<u8> {
        e.iter().map(|x| x.line() + "\n").collect::<String>().into_bytes()
    }
}

fn hex(d: &[u8]) -> String {
    d.iter().map(|b| format!("{b:02x}")).collect()
}

/// 覚えさせる強さ
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Strength {
    Light,
    Normal,
    Strong,
}

impl Strength {
    pub fn rate(self) -> f64 {
        match self {
            Strength::Light => 5e-5,
            Strength::Normal => 1e-4,
            Strength::Strong => 2e-4,
        }
    }
    /// 材料を何回くり返して、何回学ぶか（途中で覚えすぎになったら、そこで止まる）
    pub fn steps(self, examples: usize) -> usize {
        let rounds = match self {
            Strength::Light => 2,
            Strength::Normal => 4,
            Strength::Strong => 6,
        };
        (examples * rounds).clamp(40, 2_000)
    }
}

pub const TOKEN_CHOICES: [u32; 4] = [256, 512, 1024, 2048];
pub const RANK: u32 = 8;

/// 補助プログラム（lisorizon-train）に渡す 1 回の仕事
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TrainingJob {
    pub model: PathBuf,
    pub train: PathBuf,
    pub check: PathBuf,
    /// できたものと途中の控えを置くフォルダ。同じ仕事をもう一度渡すと、続きから始まる
    pub output: PathBuf,
    pub steps: usize,
    pub rank: u32,
    pub max_tokens: u32,
    pub rate: f64,
    pub seed: u32,
    /// 前と後の答えを見くらべる質問
    pub questions: Vec<String>,
}

/// できた追加分（LoRA）の説明。元のモデルが変わっていたら使わない
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AdapterInfo {
    pub name: String,
    /// 元のモデルの名前と、中身の印
    pub base: String,
    pub fingerprint: String,
    pub examples: usize,
    pub steps: usize,
    /// 作った時刻（ミリ秒）
    pub created: i64,
    /// 学習に使っていない例での外れ具合（小さいほど良い）。前 → 後
    pub before: Option<f64>,
    pub after: Option<f64>,
}

impl AdapterInfo {
    pub const FILE: &'static str = "lisorizon.json";
    pub const WEIGHTS: &'static str = "adapter.gguf";

    /// モデルの一覧での名前
    pub fn model(&self) -> String {
        format!("{}+{}", self.base, self.name)
    }
    pub fn valid_name(s: &str) -> bool {
        s.chars().count() <= 40 && Regex::new(r"^[\p{L}\p{N}][\p{L}\p{N} _\-]*$").unwrap().is_match(s)
    }
    /// 元のモデルの印：大きさと、設定の入っている頭の部分
    pub fn fingerprint(model: &Path) -> Option<String> {
        let f = std::fs::File::open(model).ok()?;
        let mut h = Sha256::new();
        h.update(f.metadata().ok()?.len().to_le_bytes());
        let mut head = vec![];
        f.take(1 << 20).read_to_end(&mut head).ok()?;
        h.update(&head);
        Some(hex(&h.finalize()))
    }
    /// folder の中の、使えるもの（新しい順）
    pub fn all(folder: &Path) -> Vec<(AdapterInfo, PathBuf)> {
        let mut v: Vec<_> = std::fs::read_dir(folder)
            .into_iter()
            .flatten()
            .flatten()
            .map(|e| e.path())
            .filter(|d| d.join(Self::WEIGHTS).is_file())
            .filter_map(|d| Some((serde_json::from_slice::<AdapterInfo>(&std::fs::read(d.join(Self::FILE)).ok()?).ok()?, d)))
            .collect();
        v.sort_by_key(|(i, _)| -i.created);
        v
    }
}

/// 学習に要るメモリの見込み（GB）
pub fn memory_gb(model_gb: f64, hidden: u64, vocabulary: u64, layers: u64, tokens: u32) -> f64 {
    model_gb + 0.5 + tokens as f64 * (vocabulary as f64 * 16.0 + layers as f64 * hidden as f64 * 85.0) / 1e9
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_the_three_shapes_and_reports_bad_lines() {
        let text = "\u{feff}{\"prompt\":\"a\",\"completion\":\"b\"}\n\nnot json\n{\"instruction\":\"i\",\"input\":\"x\",\"output\":\"o\"}\n{\"messages\":[{\"role\":\"system\",\"content\":\"s\"},{\"role\":\"user\",\"content\":\"u\"},{\"role\":\"assistant\",\"content\":\"1\"},{\"role\":\"user\",\"content\":\"v\"},{\"role\":\"assistant\",\"content\":\"2\"}]}\n{\"messages\":[{\"role\":\"tool\",\"content\":\"x\"}]}\n{\"prompt\":\" \",\"completion\":\"b\"}";
        let (e, bad) = TrainingSet::read(text);
        assert_eq!(bad, vec![3, 6, 7]);
        assert_eq!(e.len(), 4);
        assert_eq!(e[1].context, vec![Turn::new("user", "i\n\nx")]);
        assert_eq!((e[3].context.len(), e[3].answer.as_str()), (4, "2"));
    }

    fn set(n: usize) -> TrainingSet {
        let mut s = TrainingSet::default();
        s.add((0..n).flat_map(|i| Example::from_turns(&[Turn::new("user", &format!("q{i}")), Turn::new("assistant", "a")])).collect());
        s
    }

    #[test]
    fn splits_the_same_way_every_time_and_drops_duplicates() {
        let mut s = set(30);
        s.add(set(30).examples);
        assert_eq!((s.examples.len(), s.duplicates), (30, 30));
        let (a, b) = s.split();
        assert_eq!((a.len(), b.len()), (27, 3));
        s.examples.reverse();
        assert_eq!(s.split(), (a.clone(), b.clone()));
        assert!(b.iter().all(|x| !a.contains(x)));
        assert_eq!(set(5).split().1.len(), 0);
        let (again, bad) = TrainingSet::read(&String::from_utf8(TrainingSet::jsonl(&a)).unwrap());
        assert_eq!((again, bad), (a, vec![]));
    }

    #[test]
    fn notices_personal_information() {
        let mut s = TrainingSet::default();
        for t in ["mail me at a.b@example.com", "電話は 090-1234-5678 です", "2026-12-29 に会う", "ふつうの文"] {
            s.add(Example::from_turns(&[Turn::new("user", t), Turn::new("assistant", "ok")]));
        }
        assert_eq!(s.personal(), 2);
    }

    #[test]
    fn plans_names_and_finished_work() {
        assert_eq!((Strength::Normal.steps(5), Strength::Normal.steps(100), Strength::Strong.steps(5000)), (40, 400, 2000));
        assert!(AdapterInfo::valid_name("武士の口調 2"));
        assert!(!AdapterInfo::valid_name("../x") && !AdapterInfo::valid_name("") && !AdapterInfo::valid_name("a+b"));
        let d = tempfile::tempdir().unwrap();
        let base = d.path().join("m.gguf");
        std::fs::write(&base, "one").unwrap();
        let f = AdapterInfo::fingerprint(&base).unwrap();
        let i = AdapterInfo { name: "x".into(), base: "m".into(), fingerprint: f.clone(), examples: 10, steps: 40, created: 1, before: None, after: Some(1.0) };
        let one = d.path().join("one");
        std::fs::create_dir(&one).unwrap();
        std::fs::write(one.join(AdapterInfo::FILE), serde_json::to_vec(&i).unwrap()).unwrap();
        assert!(AdapterInfo::all(d.path()).is_empty()); // 学習の途中のものは出さない
        std::fs::write(one.join(AdapterInfo::WEIGHTS), "w").unwrap();
        assert_eq!(AdapterInfo::all(d.path())[0].0.model(), "m+x");
        std::fs::write(&base, "two").unwrap();
        assert_ne!(AdapterInfo::fingerprint(&base).unwrap(), f);
    }
}
