//! モデルを読み込むメモリが足りないとき、使っていないプログラムを閉じて空ける決まり。
//! OS から読んだ様子を外から渡すので、Windows に依らずにテストできる（lisorizon-MLX の MemoryReclaim.swift と同じ決まり）。
//!
//! 閉じてよいもの：
//! - 「閉じてよい一覧」に登録したもの（自動でも、API の頼みでも閉じる）
//! - しばらく前に出ていないアプリ（設定で入れたときだけ自動で閉じる。保存していない書類があれば、アプリが聞く）
//! - そのほかのアプリは、画面で利用者が選んだときだけ
//!
//! どの場合も閉じないもの：OS のもの、ほかの利用者やサービスのもの、いま前に出ているアプリ、lisorizon 自身とその子、守る一覧にあるもの

use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::Path;

/// 動いているプログラム 1 つの様子
#[derive(Clone, Debug, PartialEq, Default)]
pub struct Process {
    pub pid: u32,
    /// 親のプログラムの番号
    pub parent: u32,
    /// 名前（実行ファイルの名前）
    pub name: String,
    /// 実行ファイルの場所（読めなければ空）
    pub path: String,
    /// 起動のときの引数（読めなければ None。Windows では読まない）
    pub arguments: Option<Vec<String>>,
    /// アプリの ID（Mac の bundle ID。Windows では None）
    pub app_id: Option<String>,
    /// 画面に表示されるアプリの名前
    pub display_name: Option<String>,
    /// いまの利用者のプログラムか（サービスや管理者のものは false）
    pub owned_by_user: bool,
    /// このプログラムが使っているメモリ（GB）
    pub footprint_gb: f64,
    /// 窓を出すふつうのアプリ（タスクバーに出るもの）
    pub is_app: bool,
    /// いま前に出ている
    pub is_frontmost: bool,
    /// 最後に前に出てからの秒数（アプリだけ。分からなければ None）
    pub idle_seconds: Option<f64>,
    /// 裏で働いている（音を出している・録っている・計算している）。置きっぱなしとはみなさない
    pub is_working: bool,
}

impl Process {
    pub fn title(&self) -> &str {
        self.display_name.as_deref().unwrap_or(&self.name)
    }
}

/// 閉じてよいプログラムの見分け方（appId・process・pidFile のどれか 1 つ以上を書く。書いたものは全部合う必要がある）
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase", default)]
pub struct Rule {
    /// 画面や記録に出す名前
    pub name: String,
    /// アプリの ID（Mac の bundle ID）
    #[serde(skip_serializing_if = "Option::is_none")]
    pub app_id: Option<String>,
    /// 実行ファイルの名前、または場所
    #[serde(skip_serializing_if = "Option::is_none")]
    pub process: Option<String>,
    /// 起動のときの引数に、この文字が入っている（Windows では使えない）
    #[serde(skip_serializing_if = "Option::is_none")]
    pub arguments: Option<String>,
    /// プログラムの番号を書いたファイル（pid ファイル）
    #[serde(skip_serializing_if = "Option::is_none")]
    pub pid_file: Option<String>,
}

fn filled(v: &Option<String>) -> Option<&str> {
    v.as_deref().filter(|s| !s.is_empty())
}

impl Rule {
    /// 見分け方が 1 つも無い決まりは、何にも合わない
    pub fn is_empty(&self) -> bool {
        filled(&self.app_id).is_none() && filled(&self.process).is_none() && filled(&self.pid_file).is_none()
    }

    /// pid_files：pidFile の場所 → 書かれていた番号
    pub fn matches(&self, p: &Process, pid_files: &HashMap<String, u32>) -> bool {
        if self.is_empty() {
            return false;
        }
        if let Some(id) = filled(&self.app_id) {
            if !p.app_id.as_deref().is_some_and(|a| a.eq_ignore_ascii_case(id)) {
                return false;
            }
        }
        if let Some(want) = filled(&self.process) {
            let same = if want.contains('/') || want.contains('\\') {
                p.path.eq_ignore_ascii_case(want)
            } else {
                let file = Path::new(&p.path).file_name().and_then(|f| f.to_str()).unwrap_or("");
                p.name.eq_ignore_ascii_case(want) || file.eq_ignore_ascii_case(want)
            };
            if !same {
                return false;
            }
        }
        if let Some(want) = filled(&self.arguments) {
            match &p.arguments {
                Some(args) if args.join(" ").to_lowercase().contains(&want.to_lowercase()) => {}
                _ => return false,
            }
        }
        if let Some(file) = filled(&self.pid_file) {
            if pid_files.get(file) != Some(&p.pid) {
                return false;
            }
        }
        true
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Kind {
    /// 閉じてよい一覧に登録したもの（閉じるよう頼み、止まらなければ強制終了）
    Registered(String),
    /// しばらく前に出ていないアプリ（ふつうの終了を頼む）
    IdleApp,
    /// そのほかのアプリ（画面で選んだときだけ。ふつうの終了を頼む）
    App,
}

/// 閉じる候補 1 つ
#[derive(Clone, Debug, PartialEq)]
pub struct Candidate {
    pub pid: u32,
    pub name: String,
    /// このプログラムと、その子が使っているメモリ（GB）
    pub gb: f64,
    pub kind: Kind,
    pub idle_seconds: Option<f64>,
}

impl Candidate {
    pub fn is_registered(&self) -> bool {
        matches!(self.kind, Kind::Registered(_))
    }
}

/// OS のものが置かれる場所（ここにあるものは閉じない）
pub const SYSTEM_PATHS: [&str; 9] = [
    "/System/",
    "/usr/",
    "/bin/",
    "/sbin/",
    "/Library/",
    "/private/",
    "/Applications/Utilities/",
    "C:\\Windows\\",
    "C:\\Program Files\\WindowsApps\\",
];
/// OS のアプリの ID のはじまり
pub const SYSTEM_APP_PREFIXES: [&str; 1] = ["com.apple."];

/// OS のものの場所（Windows が C: 以外にあっても見分けられるよう、SystemRoot も足す）
pub fn system_paths() -> Vec<String> {
    let mut v: Vec<String> = SYSTEM_PATHS.iter().map(|s| s.to_string()).collect();
    for key in ["SystemRoot", "windir"] {
        if let Ok(root) = std::env::var(key) {
            if !root.is_empty() {
                v.push(format!("{}\\", root.trim_end_matches('\\')));
            }
        }
    }
    if let Ok(pf) = std::env::var("ProgramFiles") {
        if !pf.is_empty() {
            v.push(format!("{}\\WindowsApps\\", pf.trim_end_matches('\\')));
        }
    }
    v
}

/// いつも閉じないアプリ。lisorizon を使う仲間で、AI の返事を待つ間に後ろに回っても、書きかけの文書を開いている
const FAMILY: [&str; 3] = ["com.lisorizon.lisoffice", "lis-office", "lis-office.exe"];

/// どの場合も閉じないか（lis Office・OS のもの・ほかの利用者のもの・前に出ているアプリ・lisorizon 自身と子・守る一覧）
pub fn is_protected(p: &Process, self_pid: u32, protected: &[String]) -> bool {
    if p.pid <= 4 || p.pid == self_pid || p.parent == self_pid {
        return true; // 0・4 は Windows の System、1 は Mac の launchd
    }
    if !p.owned_by_user || p.is_frontmost || p.path.is_empty() {
        return true; // 場所が読めないものは、何か分からないので閉じない
    }
    let path = p.path.to_lowercase();
    if system_paths().iter().any(|s| path.starts_with(&s.to_lowercase())) {
        return true;
    }
    if let Some(id) = &p.app_id {
        if SYSTEM_APP_PREFIXES.iter().any(|pre| id.starts_with(pre)) {
            return true;
        }
    }
    protected.iter().map(String::as_str).chain(FAMILY).any(|w| {
        !w.is_empty()
            && (p.app_id.as_deref().is_some_and(|a| a.eq_ignore_ascii_case(w))
                || p.name.eq_ignore_ascii_case(w)
                || p.display_name.as_deref().is_some_and(|d| d.eq_ignore_ascii_case(w)))
    })
}

/// そのプログラムと、子・孫のメモリの合計（ブラウザなどは手伝いのプログラムに分かれている）
pub fn group_gb(pid: u32, processes: &[Process]) -> f64 {
    let mut children: BTreeMap<u32, Vec<u32>> = BTreeMap::new();
    for p in processes {
        if p.pid != p.parent {
            children.entry(p.parent).or_default().push(p.pid);
        }
    }
    let by_pid: HashMap<u32, &Process> = processes.iter().map(|p| (p.pid, p)).collect();
    let (mut total, mut seen, mut stack) = (0.0, HashSet::new(), vec![pid]);
    while let Some(id) = stack.pop() {
        if !seen.insert(id) {
            continue;
        }
        if let Some(me) = by_pid.get(&id) {
            if me.owned_by_user {
                total += me.footprint_gb;
            }
        }
        if let Some(c) = children.get(&id) {
            stack.extend(c);
        }
    }
    total
}

/// そのプログラムか、子・孫のどれかが裏で働いているか
fn group_works(pid: u32, processes: &[Process]) -> bool {
    let parents: HashMap<u32, u32> = processes.iter().map(|p| (p.pid, p.parent)).collect();
    processes.iter().filter(|p| p.is_working).any(|p| {
        let mut id = p.pid;
        for _ in 0..32 {
            if id == pid {
                return true;
            }
            match parents.get(&id) {
                Some(up) if *up != id => id = *up,
                _ => return false,
            }
        }
        false
    })
}

/// これより小さいアプリは、置きっぱなしでも先には閉じない（閉じてもほとんど空かない）
pub const SMALL_GB: f64 = 0.2;

/// 閉じてよいものの一覧。登録したもの（メモリの多い順）→ 使っていないアプリ（長く使っていない順。小さいものは最後）
/// → ほかのアプリ（メモリの多い順）
pub fn candidates(processes: &[Process], settings: &Settings, self_pid: u32, pid_files: &HashMap<String, u32>) -> Vec<Candidate> {
    let s = settings.normalized();
    let (mut registered, mut idle, mut apps) = (vec![], vec![], vec![]);
    for p in processes.iter().filter(|p| !is_protected(p, self_pid, &s.protected)) {
        let gb = group_gb(p.pid, processes);
        if let Some(rule) = s.registered.iter().find(|r| r.matches(p, pid_files)) {
            registered.push(Candidate { pid: p.pid, name: rule.name.clone(), gb, kind: Kind::Registered(rule.name.clone()), idle_seconds: p.idle_seconds });
        } else if p.is_app {
            let is_idle = p.idle_seconds.unwrap_or(0.0) >= (s.idle_minutes * 60) as f64 && !group_works(p.pid, processes);
            let c = Candidate { pid: p.pid, name: p.title().to_string(), gb, kind: if is_idle { Kind::IdleApp } else { Kind::App }, idle_seconds: p.idle_seconds };
            if is_idle {
                idle.push(c)
            } else {
                apps.push(c)
            }
        }
    }
    let by_gb = |a: &Candidate, b: &Candidate| b.gb.partial_cmp(&a.gb).unwrap_or(std::cmp::Ordering::Equal);
    registered.sort_by(by_gb);
    idle.sort_by(|a, b| {
        let small = |c: &Candidate| c.gb < SMALL_GB;
        let unused = |c: &Candidate| c.idle_seconds.unwrap_or(0.0);
        small(a).cmp(&small(b)).then(unused(b).total_cmp(&unused(a))).then(b.gb.total_cmp(&a.gb))
    });
    apps.sort_by(by_gb);
    registered.into_iter().chain(idle).chain(apps).collect()
}

/// 自動で閉じる順（need_gb だけ空くまで）。使っていないアプリは設定で入れたときだけ。
/// only_registered：API からの頼み（登録したものだけ）。skip：閉じるよう頼んだのに残っているもの
pub fn plan(candidates: &[Candidate], need_gb: Option<f64>, settings: &Settings, only_registered: bool, skip: &HashSet<u32>) -> Vec<Candidate> {
    let s = settings.normalized();
    let allowed: Vec<&Candidate> = candidates
        .iter()
        .filter(|c| !skip.contains(&c.pid) && c.gb > 0.0)
        .filter(|c| match c.kind {
            Kind::Registered(_) => true,
            Kind::IdleApp => !only_registered && s.quit_idle_apps,
            Kind::App => false,
        })
        .collect();
    let Some(need) = need_gb else {
        return allowed.into_iter().filter(|c| c.is_registered()).cloned().collect();
    };
    let (mut picked, mut freed) = (vec![], 0.0);
    for c in allowed {
        if freed >= need {
            break;
        }
        freed += c.gb;
        picked.push(c.clone());
    }
    picked
}

/// 設定（config.json の memory）
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Settings {
    /// モデルを読み込むメモリが足りないとき、自動で空ける
    pub auto_reclaim: bool,
    /// しばらく前に出ていないアプリも、自動で終了を頼む
    pub quit_idle_apps: bool,
    /// この分数、前に出ていないアプリを「使っていない」とみなす
    pub idle_minutes: i64,
    /// 閉じてよい一覧
    pub registered: Vec<Rule>,
    /// 閉じない一覧（アプリの ID・実行ファイルの名前）。端末や編集のアプリは、中で作業が動いていることが多いので初めから入れておく
    pub protected: Vec<String>,
}

impl Default for Settings {
    fn default() -> Self {
        Settings { auto_reclaim: true, quit_idle_apps: false, idle_minutes: 30, registered: vec![], protected: DEFAULT_PROTECTED.iter().map(|s| s.to_string()).collect() }
    }
}

pub const IDLE_RANGE: (i64, i64) = (5, 1440);
/// 初めから閉じない一覧に入れておくもの（Mac の bundle ID と Windows の実行ファイルの名前）
pub const DEFAULT_PROTECTED: [&str; 24] = [
    "com.googlecode.iterm2",
    "com.mitchellh.ghostty",
    "dev.warp.Warp-Stable",
    "net.kovidgoyal.kitty",
    "com.github.wez.wezterm",
    "org.alacritty",
    "com.microsoft.VSCode",
    "com.todesktop.230313mzl4w4u92",
    "dev.zed.Zed",
    "com.anthropic.claudefordesktop",
    "com.jetbrains.intellij",
    "com.google.android.studio",
    "WindowsTerminal.exe",
    "powershell.exe",
    "pwsh.exe",
    "cmd.exe",
    "Code.exe",
    "Cursor.exe",
    "Claude.exe",
    "devenv.exe",
    "idea64.exe",
    "wezterm-gui.exe",
    "alacritty.exe",
    "Zed.exe",
];

impl Settings {
    pub fn normalized(&self) -> Settings {
        let mut s = self.clone();
        s.idle_minutes = self.idle_minutes.clamp(IDLE_RANGE.0, IDLE_RANGE.1);
        s.registered.retain(|r| !r.is_empty());
        s
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const ME: u32 = 500;
    fn p(pid: u32, name: &str, path: &str, gb: f64) -> Process {
        Process { pid, parent: 1, name: name.into(), path: path.into(), owned_by_user: true, footprint_gb: gb, ..Default::default() }
    }
    fn app(pid: u32, name: &str, path: &str, gb: f64, idle: f64) -> Process {
        Process { is_app: true, idle_seconds: Some(idle), display_name: Some(name.into()), ..p(pid, name, path, gb) }
    }
    fn list() -> Vec<Process> {
        vec![
            Process { owned_by_user: false, ..p(4, "System", "", 0.1) },
            Process { owned_by_user: false, ..p(90, "svchost.exe", "C:\\Windows\\System32\\svchost.exe", 1.0) },
            app(100, "explorer.exe", "C:\\Windows\\explorer.exe", 0.3, 9999.0),
            app(ME, "lisorizon-winX.exe", "C:\\Program Files\\lisorizon-winX\\lisorizon-winX.exe", 14.0, 0.0),
            Process { parent: ME, ..p(501, "node.exe", "C:\\Users\\a\\node.exe", 0.2) },
            p(600, "python.exe", "C:\\Users\\a\\python\\python.exe", 1.9),
            app(700, "chrome.exe", "C:\\Program Files\\Google\\Chrome\\Application\\chrome.exe", 0.5, 3600.0),
            Process { parent: 700, ..p(701, "chrome.exe", "C:\\Program Files\\Google\\Chrome\\Application\\chrome.exe", 1.5) },
            app(800, "slack.exe", "C:\\Users\\a\\AppData\\Local\\slack\\slack.exe", 0.8, 60.0),
            app(950, "Code.exe", "C:\\Users\\a\\AppData\\Local\\Programs\\Microsoft VS Code\\Code.exe", 0.3, 9999.0),
            Process { is_frontmost: true, ..app(960, "Notion.exe", "C:\\Users\\a\\AppData\\Local\\Programs\\Notion\\Notion.exe", 0.6, 0.0) },
        ]
    }
    fn settings(idle: bool) -> Settings {
        Settings { quit_idle_apps: idle, registered: vec![Rule { name: "声".into(), pid_file: Some("C:\\run\\voice.pid".into()), ..Default::default() }], ..Default::default() }
    }
    fn files() -> HashMap<String, u32> {
        HashMap::from([("C:\\run\\voice.pid".to_string(), 600)])
    }

    #[test]
    fn never_touches_system_others_frontmost_or_self() {
        let found: Vec<u32> = candidates(&list(), &settings(true), ME, &files()).iter().map(|c| c.pid).collect();
        assert_eq!(found, vec![600, 700, 800]);
    }

    /// 2026-12-28：AI の返事を待つ間に lis Office が後ろに回っても、閉じない
    #[test]
    fn never_closes_lis_office() {
        let mut office = list().into_iter().find(|p| p.pid == 700).unwrap();
        office.name = "lis-office.exe".into();
        office.app_id = None;
        assert!(is_protected(&office, ME, &[]));
        office.name = "other.exe".into();
        office.display_name = None;
        assert!(!is_protected(&office, ME, &[]));
    }

    #[test]
    fn registered_first_then_idle_apps_with_helpers() {
        let c = candidates(&list(), &settings(true), ME, &files());
        assert_eq!(c[0].kind, Kind::Registered("声".into()));
        assert!((c[0].gb - 1.9).abs() < 1e-9);
        assert_eq!(c[1].kind, Kind::IdleApp);
        assert!((c[1].gb - 2.0).abs() < 1e-9, "手伝いのプログラムの分も数える");
        assert_eq!(c[2].kind, Kind::App, "1 分前に使ったアプリは自動では閉じない");
    }

    /// 開きっぱなしの可能性が高いものから順に閉じる
    #[test]
    fn longest_unused_first_and_working_apps_are_left_alone() {
        let a = |pid: u32, gb: f64, hours: f64, working: bool| Process { is_working: working, ..app(pid, &format!("a{pid}.exe"), &format!("C:\\Apps\\a{pid}.exe"), gb, hours * 3600.0) };
        let helper = Process { parent: 14, is_working: true, ..p(15, "helper.exe", "C:\\Apps\\h.exe", 0.1) };
        let list = [a(10, 3.0, 1.0, false), a(11, 0.5, 8.0, false), a(12, 0.05, 20.0, false), a(13, 2.0, 9.0, true), a(14, 1.0, 9.0, false), helper];
        let c = candidates(&list, &settings(true), ME, &HashMap::new());
        let pids = |k: Kind| c.iter().filter(|c| c.kind == k).map(|c| c.pid).collect::<Vec<_>>();
        assert_eq!(pids(Kind::IdleApp), vec![11, 10, 12], "長く使っていない順。ほとんど空かない小さいものは最後");
        assert_eq!(pids(Kind::App), vec![13, 14], "裏で働いているもの（手伝いのプログラムも見る）は自動では閉じない");
    }

    #[test]
    fn plan_stops_when_enough_is_freed() {
        let c = candidates(&list(), &settings(true), ME, &files());
        let pids = |v: Vec<Candidate>| v.iter().map(|c| c.pid).collect::<Vec<_>>();
        let none = HashSet::new();
        assert_eq!(pids(plan(&c, Some(1.0), &settings(true), false, &none)), vec![600]);
        assert_eq!(pids(plan(&c, Some(3.0), &settings(true), false, &none)), vec![600, 700]);
        assert_eq!(pids(plan(&c, Some(50.0), &settings(true), false, &none)), vec![600, 700]);
        assert_eq!(pids(plan(&c, Some(3.0), &settings(false), false, &none)), vec![600], "設定で入れていなければアプリは閉じない");
        assert_eq!(pids(plan(&c, Some(3.0), &settings(true), true, &none)), vec![600], "API は登録したものだけ");
        assert_eq!(pids(plan(&c, Some(3.0), &settings(true), false, &HashSet::from([600]))), vec![700]);
        assert_eq!(pids(plan(&c, None, &settings(true), false, &none)), vec![600], "要る量を書かなければ登録したものを全部");
    }

    #[test]
    fn rules_match_by_name_path_and_pid_file() {
        let py = &list()[5];
        let rule = |process: Option<&str>, pid_file: Option<&str>| Rule { name: "a".into(), process: process.map(Into::into), pid_file: pid_file.map(Into::into), ..Default::default() };
        assert!(rule(Some("PYTHON.EXE"), None).matches(py, &HashMap::new()));
        assert!(rule(Some("C:\\Users\\a\\python\\python.exe"), None).matches(py, &HashMap::new()));
        assert!(!rule(None, Some("C:\\x.pid")).matches(py, &HashMap::from([("C:\\x.pid".to_string(), 1)])));
        let args_only = Rule { name: "a".into(), arguments: Some("server.py".into()), ..Default::default() };
        assert!(!args_only.matches(py, &HashMap::new()), "引数だけの決まりは何にも合わない");
        let with_args = Rule { arguments: Some("server.py".into()), ..rule(Some("python.exe"), None) };
        assert!(!with_args.matches(py, &HashMap::new()), "引数が読めなければ合わない");
    }

    #[test]
    fn registered_system_things_stay_protected() {
        let mut s = settings(true);
        s.registered = vec![Rule { name: "x".into(), process: Some("explorer.exe".into()), ..Default::default() }, Rule { name: "y".into(), process: Some("svchost.exe".into()), ..Default::default() }];
        assert!(candidates(&list(), &s, ME, &HashMap::new()).iter().all(|c| !c.is_registered()));
    }

    #[test]
    fn settings_fill_missing_keys_and_clamp() {
        let s: Settings = serde_json::from_str(r#"{"idleMinutes": 1}"#).unwrap();
        assert!(s.auto_reclaim && !s.quit_idle_apps && s.protected.iter().any(|p| p == "WindowsTerminal.exe"));
        assert_eq!(s.normalized().idle_minutes, 5);
    }
}
