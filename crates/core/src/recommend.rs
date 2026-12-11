//! おすすめのモデル：PC のメモリと GPU から、ちょうどよい 3 つを選ぶ。
//! 選ぶのは、このアプリの llama.cpp で動き、道具呼び出しの形を読めるもの（Gemma 4・Qwen3）だけ

use serde::Serialize;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum GpuKind {
    /// 専用のメモリを持つ GPU（NVIDIA・AMD など）
    Discrete,
    /// CPU と同じメモリを分けて使う GPU（Intel Arc・Iris など）
    Integrated,
}

#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Gpu {
    pub name: String,
    pub kind: GpuKind,
    /// GPU が使えるメモリ（内蔵なら分けて使える量）
    pub memory_gb: f64,
}

#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Hardware {
    pub memory_gb: f64,
    pub gpu: Option<Gpu>,
    /// 「モデルに使うメモリ」（%）
    pub memory_percent: f64,
}

pub struct Candidate {
    /// ダウンロードの名前（作者/名前:量子化）
    pub repo: &'static str,
    pub title: &'static str,
    /// モデルのファイルの大きさ（GiB。モデルの一覧と同じはかり方）
    pub size_gb: f64,
    /// 画像を読む部品（mmproj）の大きさ
    pub mmproj_gb: f64,
    /// 16k 字句の会話を覚えておくのに要るメモリ（GGUF の層の形から計った）
    pub kv16k_gb: f64,
    pub vision: bool,
    pub thinking: bool,
    /// 一度に動かす部分が小さい（大きさのわりに速い）
    pub moe: bool,
    pub ja: &'static str,
    pub en: &'static str,
}

/// 大きさは Hugging Face のファイルの大きさ（GiB）
pub const CATALOG: &[Candidate] = &[
    Candidate { repo: "Qwen/Qwen3-4B-GGUF:Q4_K_M", title: "Qwen3 4B", size_gb: 2.33, kv16k_gb: 2.25, mmproj_gb: 0.0, vision: false, thinking: true, moe: false,
        ja: "小さくて速い。考えてから答える。", en: "Small and fast. Thinks before answering." },
    Candidate { repo: "ggml-org/gemma-4-E2B-it-GGUF:Q4_0", title: "Gemma 4 E2B", size_gb: 2.64, kv16k_gb: 0.28, mmproj_gb: 0.52, vision: true, thinking: true, moe: false,
        ja: "軽くて速い。ふだんの会話と、画像を読むのに。", en: "Light and fast. For everyday chat and reading images." },
    Candidate { repo: "ggml-org/gemma-4-E4B-it-GGUF:Q4_0", title: "Gemma 4 E4B", size_gb: 4.27, kv16k_gb: 0.88, mmproj_gb: 0.52, vision: true, thinking: true, moe: false,
        ja: "E2B より賢く、まだ軽い。画像も読める。", en: "Smarter than E2B and still light. Reads images too." },
    Candidate { repo: "ggml-org/gemma-4-12B-it-GGUF:Q4_0", title: "Gemma 4 12B", size_gb: 6.72, kv16k_gb: 5.25, mmproj_gb: 0.15, vision: true, thinking: true, moe: false,
        ja: "賢さと速さのつり合いがよい。作業モードにも。", en: "A good balance of smarts and speed. Good for work mode." },
    Candidate { repo: "Qwen/Qwen3-14B-GGUF:Q4_K_M", title: "Qwen3 14B", size_gb: 8.38, kv16k_gb: 2.5, mmproj_gb: 0.0, vision: false, thinking: true, moe: false,
        ja: "考えることが得意。計算やコードに。", en: "Strong at reasoning. For math and code." },
    Candidate { repo: "ggml-org/gemma-4-26B-A4B-it-GGUF:Q4_0", title: "Gemma 4 26B A4B", size_gb: 13.62, kv16k_gb: 3.44, mmproj_gb: 0.75, vision: true, thinking: true, moe: true,
        ja: "とても賢い。一度に動かす部分が小さいので、大きさのわりに速い。", en: "Very capable, and fast for its size because only part of it runs at a time." },
    Candidate { repo: "Qwen/Qwen3-30B-A3B-GGUF:Q4_K_M", title: "Qwen3 30B A3B", size_gb: 17.29, kv16k_gb: 1.5, mmproj_gb: 0.0, vision: false, thinking: true, moe: true,
        ja: "とても賢く、大きさのわりに速い。考えることが得意。", en: "Very capable and fast for its size. Strong at reasoning." },
    Candidate { repo: "ggml-org/gemma-4-31B-it-GGUF:Q4_0", title: "Gemma 4 31B", size_gb: 16.75, kv16k_gb: 13.75, mmproj_gb: 0.75, vision: true, thinking: true, moe: false,
        ja: "いちばん賢い。速く動かすには大きな GPU がいる。", en: "The most capable. Needs a big GPU to run fast." },
];

/// 計算の作業に使う分
const WORK_GB: f64 = 0.5;
/// GPU がないか内蔵のときは、動かす部分の大きいモデルは遅すぎる（1 秒に数字句しか出ない）
const DENSE_LIMIT_SLOW_GB: f64 = 9.5;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Tier {
    Light,
    Balanced,
    Best,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Recommendation {
    pub tier: Tier,
    pub repo: String,
    /// 一覧に出る名前（ダウンロードしたフォルダの名前）
    pub name: String,
    pub title: String,
    pub size_gb: f64,
    pub vision: bool,
    pub thinking: bool,
    pub moe: bool,
    pub ja: String,
    pub en: String,
}

/// モデルに使えるメモリ（GiB）
pub fn budget(hw: &Hardware) -> f64 {
    let limit = hw.memory_gb * hw.memory_percent / 100.0;
    let b = match &hw.gpu {
        // 専用の GPU：GPU のメモリに収まるものだけ（はみ出すと読めないか、とても遅い）
        Some(g) if g.kind == GpuKind::Discrete && g.memory_gb >= 3.0 => g.memory_gb.min(limit),
        // 内蔵の GPU：分けて使えるメモリまで
        Some(g) if g.kind == GpuKind::Integrated => limit.min(g.memory_gb),
        _ => limit,
    };
    b.max(0.0)
}

/// 動かすのに要るメモリ：モデル・画像の部品・16k 字句の会話の記憶・計算の作業
fn total(c: &Candidate) -> f64 {
    c.size_gb + c.mmproj_gb + c.kv16k_gb + WORK_GB
}

fn fast_gpu(hw: &Hardware) -> bool {
    matches!(&hw.gpu, Some(g) if g.kind == GpuKind::Discrete && g.memory_gb >= 3.0)
}

/// 軽い・ちょうどいい・高性能の 3 つ（収まるものが少なければ、それだけ）
pub fn recommend(hw: &Hardware) -> Vec<Recommendation> {
    let b = budget(hw);
    let fits: Vec<&Candidate> = CATALOG
        .iter()
        .filter(|c| total(c) <= b)
        .filter(|c| fast_gpu(hw) || c.moe || c.size_gb <= DENSE_LIMIT_SLOW_GB)
        .collect();
    let Some(best) = fits.iter().copied().max_by(|a, b| total(a).total_cmp(&total(b))) else { return vec![] };
    // 軽いもの：画像も読める Gemma 4 E2B。収まらなければ、いちばん小さいもの
    let light = fits.iter().copied().find(|c| c.repo.contains("gemma-4-E2B")).unwrap_or_else(|| fits[0]);
    let mut chosen: Vec<&Candidate> = vec![best];
    if !std::ptr::eq(light, best) {
        chosen.push(light);
    }
    // ちょうどいいもの：大きさが、軽いものと高性能のもののあいだ（掛けて平方根）にいちばん近いもの
    let middle = (total(light) * total(best)).sqrt();
    if let Some(m) = fits
        .iter()
        .copied()
        .filter(|c| !chosen.iter().any(|x| std::ptr::eq(*x, *c)))
        .min_by(|a, b| (total(a) / middle).ln().abs().total_cmp(&(total(b) / middle).ln().abs()))
    {
        chosen.push(m);
    }
    chosen.sort_by(|a, b| total(a).total_cmp(&total(b)));
    let tiers: &[Tier] = match chosen.len() {
        1 => &[Tier::Best],
        2 => &[Tier::Light, Tier::Best],
        _ => &[Tier::Light, Tier::Balanced, Tier::Best],
    };
    chosen
        .into_iter()
        .zip(tiers)
        .map(|(c, t)| Recommendation {
            tier: *t,
            repo: c.repo.into(),
            name: name_of(c.repo),
            title: c.title.into(),
            size_gb: c.size_gb,
            vision: c.vision,
            thinking: c.thinking,
            moe: c.moe,
            ja: c.ja.into(),
            en: c.en.into(),
        })
        .collect()
}

/// "作者/名前:量子化" から、一覧に出る名前（名前）
pub fn name_of(repo: &str) -> String {
    let r = repo.split(':').next().unwrap_or(repo);
    r.rsplit('/').next().unwrap_or(r).to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn hw(mem: f64, gpu: Option<(GpuKind, f64)>) -> Hardware {
        Hardware { memory_gb: mem, gpu: gpu.map(|(k, m)| Gpu { name: "gpu".into(), kind: k, memory_gb: m }), memory_percent: 70.0 }
    }
    fn titles(h: &Hardware) -> Vec<String> {
        recommend(h).into_iter().map(|r| r.title).collect()
    }

    #[test]
    fn integrated_gpu_with_32_gb() {
        // この PC：Intel Arc（内蔵、17.9 GiB を分けて使う）、メモリ 31.4 GiB。
        // 26B A4B は会話の記憶まで入れると 18 GiB を超えるので出さない
        let h = hw(31.4, Some((GpuKind::Integrated, 17.9)));
        assert_eq!(titles(&h), ["Gemma 4 E2B", "Gemma 4 E4B", "Gemma 4 12B"]);
        let r = recommend(&h);
        assert_eq!(r.iter().map(|x| x.tier).collect::<Vec<_>>(), [Tier::Light, Tier::Balanced, Tier::Best]);
        assert_eq!(r[0].name, "gemma-4-E2B-it-GGUF");
    }

    #[test]
    fn discrete_gpu_limits_to_its_memory() {
        // 8 GB の GPU：GPU に収まるものだけ
        assert_eq!(titles(&hw(32.0, Some((GpuKind::Discrete, 8.0)))), ["Gemma 4 E2B", "Qwen3 4B", "Gemma 4 E4B"]);
        // 24 GB の GPU：31B は会話の記憶が大きすぎて収まらない
        assert_eq!(titles(&hw(64.0, Some((GpuKind::Discrete, 24.0)))), ["Gemma 4 E2B", "Qwen3 14B", "Qwen3 30B A3B"]);
        // 48 GB の GPU なら 31B も
        assert!(titles(&hw(128.0, Some((GpuKind::Discrete, 48.0)))).contains(&"Gemma 4 31B".to_string()));
    }

    #[test]
    fn small_pcs_get_small_models() {
        // GPU なし・メモリ 8 GB
        assert_eq!(titles(&hw(8.0, None)), ["Gemma 4 E2B", "Qwen3 4B"]);
        // 収まるものがなければ、出さない
        assert!(recommend(&hw(4.0, None)).is_empty());
        // GPU なし・メモリ 64 GB：遅すぎる大きな密なモデルは出さない
        assert!(titles(&hw(64.0, None)).iter().all(|t| t != "Gemma 4 31B"));
    }

    #[test]
    fn names_match_downloaded_folders() {
        assert_eq!(name_of("Qwen/Qwen3-14B-GGUF:Q4_K_M"), "Qwen3-14B-GGUF");
        for c in CATALOG {
            assert!(c.repo.contains('/') && c.repo.contains(':'), "{}", c.repo);
        }
    }
}

// MARK: 頼みに合うモデル

/// 入っているモデル（アプリの /api/v1/status の models から）
#[derive(Clone, Debug, PartialEq)]
pub struct Installed {
    pub id: String,
    pub size_gb: f64,
    /// 会話・作業モードで使える文脈の長さ（字句）
    pub chat_ctx: u64,
    pub work_ctx: u64,
    /// この PC で動かせる
    pub fits: bool,
}

impl Installed {
    /// status の models の 1 つから読む
    pub fn from_status(m: &serde_json::Value) -> Option<Installed> {
        Some(Installed {
            id: m["id"].as_str()?.to_string(),
            size_gb: m["size_gb"].as_f64().unwrap_or(0.0),
            chat_ctx: m["context"]["chat"].as_u64().unwrap_or(0),
            work_ctx: m["context"]["work"].as_u64().unwrap_or(0),
            fits: m["fits"].as_bool().unwrap_or(true),
        })
    }

    /// 画像を読める（Gemma 4 はすべて読める）
    pub fn vision(&self) -> bool {
        self.id.to_lowercase().contains("gemma-4")
    }
}

/// 頼みが求めるもの
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Need {
    /// 作る・直す・コード（賢さと長い文脈）
    Build,
    /// 考える・調べる・長い文を読む（賢さ）
    Think,
    /// 画像を読む
    Vision,
    /// 短いあいさつや雑談（速さ）
    Quick,
}

/// 頼みの文から、求めるものを見る（はっきりしないときは None）
pub fn need(text: &str, work: bool, has_image: bool) -> Option<Need> {
    if has_image {
        return Some(Need::Vision);
    }
    let t = text.to_lowercase();
    let has = |words: &[&str]| words.iter().any(|w| t.contains(w));
    const BUILD: &[&str] = &["作って", "作成", "作る", "プログラム", "コード", "実装", "直して", "修正", "バグ", "ゲーム", "アプリ", "スクリプト", "関数", "python", "javascript", "rust", "html", "build", "create", "implement", "fix", "code", "script", "program", "refactor", "debug"];
    const THINK: &[&str] = &["計算", "証明", "分析", "比較", "詳しく", "理由", "考えて", "要約", "まとめて", "翻訳", "計画", "設計", "explain", "analy", "compare", "prove", "summar", "translate", "plan", "why"];
    if has(BUILD) {
        return Some(Need::Build);
    }
    if work {
        return Some(Need::Build);
    }
    if has(THINK) || text.chars().count() > 600 {
        return Some(Need::Think);
    }
    if text.chars().count() <= 30 {
        return Some(Need::Quick);
    }
    None
}

/// 求めるものに合う、入っているモデル（いまのモデルのほうがよい・同じなら None）。(名前, 理由)
pub fn suggest(need: Need, work: bool, current: &str, models: &[Installed]) -> Option<(String, String)> {
    use crate::lang::say;
    let usable: Vec<&Installed> = models.iter().filter(|m| m.fits && m.size_gb > 0.0).collect();
    let cur = usable.iter().find(|m| m.id == current).copied();
    // 道具の説明と指示だけで数千字句を使うので、作業には長い文脈が要る
    let ctx_ok = |m: &Installed, need_ctx: u64| (if work { m.work_ctx } else { m.chat_ctx }) >= need_ctx;
    let biggest = |min_ctx: u64| usable.iter().filter(|m| ctx_ok(m, min_ctx)).max_by(|a, b| a.size_gb.total_cmp(&b.size_gb)).copied();
    let (pick, reason) = match need {
        Need::Build => (
            biggest(16 * 1024)?,
            say("ファイル作りやコードは、より賢いモデルのほうが最後までうまく進みます。", "Bigger models do better at building and coding tasks."),
        ),
        Need::Think => (biggest(8 * 1024)?, say("考える頼みは、より賢いモデルのほうが正確です。", "Bigger models are more accurate at reasoning.")),
        Need::Vision => {
            if cur.is_some_and(|c| c.vision()) {
                return None;
            }
            (
                usable.iter().filter(|m| m.vision()).min_by(|a, b| a.size_gb.total_cmp(&b.size_gb)).copied()?,
                say("このモデルは画像を読めます。", "This model can read images."),
            )
        }
        Need::Quick => (
            usable.iter().filter(|m| ctx_ok(m, 8 * 1024)).min_by(|a, b| a.size_gb.total_cmp(&b.size_gb)).copied()?,
            say("短い会話なら、軽いモデルのほうが速く答えます。", "A lighter model answers short chats faster."),
        ),
    };
    if pick.id == current {
        return None;
    }
    // 少しの差ではすすめない（何度も聞かれるとうるさいので）
    if let Some(c) = cur {
        match need {
            Need::Build | Need::Think if pick.size_gb < c.size_gb * 1.3 => return None,
            Need::Quick if c.size_gb < pick.size_gb * 1.8 => return None,
            _ => {}
        }
    }
    Some((pick.id.clone(), reason))
}

#[cfg(test)]
mod suggest_tests {
    use super::*;

    fn m(id: &str, size: f64, chat: u64, work: u64) -> Installed {
        Installed { id: id.into(), size_gb: size, chat_ctx: chat * 1024, work_ctx: work * 1024, fits: true }
    }

    fn pc() -> Vec<Installed> {
        // この PC と同じ並び：12B は文脈が 4k しか取れない
        vec![m("gemma-4-12B", 6.7, 4, 4), m("gemma-4-E2B", 2.6, 32, 127), m("gemma-4-E4B", 4.3, 32, 40)]
    }

    #[test]
    fn reads_the_request() {
        assert_eq!(need("じゃんけんを作って", false, false), Some(Need::Build));
        assert_eq!(need("こんにちは", false, false), Some(Need::Quick));
        assert_eq!(need("こんにちは", true, false), Some(Need::Build));
        assert_eq!(need("この 2 つを比較して、どちらがよいか理由も書いて", false, false), Some(Need::Think));
        assert_eq!(need("x", false, true), Some(Need::Vision));
    }

    #[test]
    fn picks_a_model_that_fits_the_task() {
        // 作る：12B は文脈が足りないので、E4B
        assert_eq!(suggest(Need::Build, true, "gemma-4-E2B", &pc()).unwrap().0, "gemma-4-E4B");
        // もう E4B なら、すすめない
        assert!(suggest(Need::Build, true, "gemma-4-E4B", &pc()).is_none());
        // 短い会話：E4B から E2B へは差が小さいのですすめない。12B からは E2B
        assert!(suggest(Need::Quick, false, "gemma-4-E4B", &pc()).is_none());
        assert_eq!(suggest(Need::Quick, false, "gemma-4-12B", &pc()).unwrap().0, "gemma-4-E2B");
        // 文脈が十分あれば、いちばん賢いもの
        let big = vec![m("gemma-4-12B", 6.7, 32, 32), m("gemma-4-E2B", 2.6, 32, 127)];
        assert_eq!(suggest(Need::Build, true, "gemma-4-E2B", &big).unwrap().0, "gemma-4-12B");
        // 大きすぎて動かないものはすすめない
        let mut no = big.clone();
        no[0].fits = false;
        assert!(suggest(Need::Build, true, "gemma-4-E2B", &no).is_none());
    }
}
