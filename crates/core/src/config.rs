//! 設定。アプリと CLI が同じファイル（config.json）を読む。
//! 書かれていない項目はおすすめの値になる（古いファイルや手で書いたファイルも読める）。

use crate::context::{ContextMode, CEILING, FLOOR};
use crate::protection::ProtectionSettings;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

/// 保護の強さ
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "lowercase")]
pub enum ProtectionLevel {
    Gentle,
    #[default]
    Balanced,
    Loosest,
}

impl ProtectionLevel {
    pub const ALL: [ProtectionLevel; 3] = [ProtectionLevel::Gentle, ProtectionLevel::Balanced, ProtectionLevel::Loosest];
    pub fn settings(&self) -> ProtectionSettings {
        match self {
            ProtectionLevel::Gentle => ProtectionSettings::GENTLE,
            ProtectionLevel::Balanced => ProtectionSettings::BALANCED,
            ProtectionLevel::Loosest => ProtectionSettings::LOOSEST,
        }
    }
}

/// 道具を使う前に、どこまで許すか
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, Default)]
pub enum ApprovalMode {
    /// 読む以外は毎回たずねる（おすすめ）
    #[default]
    #[serde(rename = "ask")]
    Ask,
    /// ファイルの書き換えは自動、コマンドはたずねる
    #[serde(rename = "auto-edit")]
    AutoEdit,
    /// 囲いの中ならすべて自動
    #[serde(rename = "full-auto")]
    FullAuto,
}

impl ApprovalMode {
    pub const ALL: [ApprovalMode; 3] = [ApprovalMode::Ask, ApprovalMode::AutoEdit, ApprovalMode::FullAuto];
    pub fn as_str(&self) -> &'static str {
        match self {
            ApprovalMode::Ask => "ask",
            ApprovalMode::AutoEdit => "auto-edit",
            ApprovalMode::FullAuto => "full-auto",
        }
    }
    pub fn parse(s: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|m| m.as_str() == s)
    }
}

/// Web で調べるときに使うところ
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "lowercase")]
pub enum SearchProvider {
    #[default]
    Duckduckgo,
    Brave,
    Searxng,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct General {
    /// 窓を閉じても通知領域（タスクトレイ）で動き続ける
    pub keep_running: bool,
    /// 新しい版が出たら知らせる（1 日に 1 回、GitHub に問い合わせる）
    pub check_updates: bool,
    /// 新しい版を自動で取ってきて、次に終了したときに入れる
    pub auto_update: bool,
    /// サインインしたら、窓を出さずに API を始める（初めからオン。2026-12-14）
    pub open_at_login: bool,
}
impl Default for General {
    fn default() -> Self {
        General { keep_running: false, check_updates: true, auto_update: true, open_at_login: true }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase", default)]
pub struct Protection {
    #[serde(deserialize_with = "lenient")]
    pub level: ProtectionLevel,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Models {
    /// モデルを置くフォルダ（None ならアプリの標準の場所）
    #[serde(skip_serializing_if = "Option::is_none")]
    pub folder: Option<String>,
    /// モデルに使ってよいメモリの割合（%）
    pub memory_percent: i64,
    /// 使わないまま、この分数がたったらモデルをメモリから降ろす
    pub unload_after_minutes: i64,
    /// モデルごとの読み込み方（auto・text・vision）
    pub vision: BTreeMap<String, String>,
    /// GPU を使う（Vulkan）。使えないときは CPU で動く
    pub gpu: bool,
}
impl Default for Models {
    fn default() -> Self {
        Models { folder: None, memory_percent: 70, unload_after_minutes: 10, vision: BTreeMap::new(), gpu: true }
    }
}
impl Models {
    pub const MEMORY_RANGE: (i64, i64) = (50, 85);
    pub const UNLOAD_RANGE: (i64, i64) = (1, 240);
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Chat {
    #[serde(deserialize_with = "lenient")]
    pub context_mode: ContextMode,
    /// 手動のときの上限（字句数）
    pub context_tokens: i64,
    /// 手動のときも、作業ではメモリの上限まで大きくする
    pub grow_for_work: bool,
    /// 返事の長さの上限（字句数）
    pub max_output_tokens: i64,
    pub temperature: f64,
    /// 自分への指示（いつも AI に渡す）
    pub instructions: String,
    /// 覚えておくことを使う
    pub memory: bool,
    /// 上限に近づいたら、それまでの会話を要約して縮める
    pub auto_compact: bool,
    /// 会話を保存する
    pub save_history: bool,
    /// 前に使ったモデル（画面と CLI で、指定が無いときに使う）
    #[serde(skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
}
impl Default for Chat {
    fn default() -> Self {
        Chat {
            context_mode: ContextMode::Auto,
            context_tokens: 16_384,
            grow_for_work: true,
            max_output_tokens: 4_096,
            temperature: 0.7,
            instructions: String::new(),
            memory: true,
            auto_compact: true,
            save_history: true,
            model: None,
        }
    }
}
impl Chat {
    pub const OUTPUT_RANGE: (i64, i64) = (256, 8_192);
}

/// 会話で答えに使う資料
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, Default)]
#[serde(default)]
pub struct LibrarySettings {
    /// 資料のフォルダ
    pub folders: Vec<String>,
}

/// MCP の道具をくれるもの。command なら標準入出力で、url なら HTTP（Streamable HTTP）でつなぐ
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct MCPServer {
    pub name: String,
    #[serde(default)]
    pub command: String,
    #[serde(default)]
    pub args: Vec<String>,
    #[serde(default)]
    pub env: BTreeMap<String, String>,
    /// HTTP でつなぐときの住所
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub url: Option<String>,
    /// HTTP でつなぐときに添える見出し（Authorization など）
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub headers: BTreeMap<String, String>,
    #[serde(default = "yes")]
    pub enabled: bool,
}

impl MCPServer {
    pub fn http_url(&self) -> Option<&str> {
        self.url.as_deref().map(str::trim).filter(|u| !u.is_empty())
    }
}
fn yes() -> bool {
    true
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Agent {
    /// 会話で道具を使う
    pub tools: bool,
    #[serde(deserialize_with = "lenient")]
    pub approval: ApprovalMode,
    /// 道具ごとのオン・オフ（書かれていない道具はおすすめの値）
    pub enabled: BTreeMap<String, bool>,
    /// ふだんの会話で、ファイルを読んだり整理したりしてよいフォルダ
    pub folders: Vec<String>,
    /// 作業モードのコマンドに、ネットを使わせる
    pub command_network: bool,
    /// コマンドの時間の上限（秒）
    pub command_timeout: i64,
    /// 1 回の頼みで道具を使ってよい回数
    pub max_steps: i64,
    /// MCP（外の道具）
    pub mcp: Vec<MCPServer>,
    /// スキルごとのオン・オフ（書かれていないスキルはオン）
    pub skills: BTreeMap<String, bool>,
    /// フック（道具の前・後、返事のあとに動かすコマンド）
    pub hooks: Vec<crate::hooks::Hook>,
}
impl Default for Agent {
    fn default() -> Self {
        Agent { tools: true, approval: ApprovalMode::Ask, enabled: BTreeMap::new(), folders: vec![], command_network: false, command_timeout: 120, max_steps: 20, mcp: vec![], skills: BTreeMap::new(), hooks: vec![] }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase", default)]
pub struct Web {
    /// Web で調べる（PC の外のネットにつながる。初めは切ってある）
    pub enabled: bool,
    #[serde(deserialize_with = "lenient")]
    pub provider: SearchProvider,
    pub brave_key: String,
    #[serde(rename = "searxngURL")]
    pub searxng_url: String,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Api {
    pub port: i64,
    /// 次に開いたときも API を始める
    pub enabled: bool,
    /// 頼みに書かれた名前でモデルを読み込む
    pub auto_load: bool,
    pub require_key: bool,
}
impl Default for Api {
    fn default() -> Self {
        Api { port: 8081, enabled: false, auto_load: true, require_key: false }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Cli {
    /// 端末の lisorizon コマンドを入れておく（初めからオン。「外す」でオフになる。2026-12-14）
    pub install: bool,
    /// 動いていなければ、アプリを窓なしで起こす
    pub launch_app: bool,
    /// 端末で考えた過程を見せる
    pub show_thinking: bool,
    /// 端末の言葉："auto"（Windows に合わせる）・"ja"・"en"
    pub language: String,
    /// 頼みに合うモデルがほかにあれば、送る前に切り替えるか聞く
    pub suggest_model: bool,
}
impl Default for Cli {
    fn default() -> Self {
        Cli { install: true, launch_app: true, show_thinking: false, language: "auto".into(), suggest_model: true }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase", default)]
pub struct Profile {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub temperature: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub approval: Option<ApprovalMode>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub instructions: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tools: Option<bool>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, Default)]
#[serde(default)]
pub struct AppConfig {
    pub general: General,
    pub protection: Protection,
    pub models: Models,
    pub chat: Chat,
    pub agent: Agent,
    pub web: Web,
    pub api: Api,
    pub cli: Cli,
    /// モデルを読み込むメモリが足りないとき、使っていないプログラムを閉じて空ける
    pub memory: crate::memory_reclaim::Settings,
    /// 名前で切り替える設定のまとまり（CLI の --profile）
    pub profiles: BTreeMap<String, Profile>,
    /// プロジェクト（会話のまとまり）
    pub projects: Vec<crate::project::Project>,
    /// 会話で答えに使う資料
    pub library: LibrarySettings,
    /// 決まった時刻に AI に頼むこと
    pub schedules: Vec<crate::schedule::Schedule>,
}

/// 選べる値の外（approval に "whatever" など）は、読めなくても標準に戻す
fn lenient<'de, D, T>(d: D) -> Result<T, D::Error>
where
    D: serde::Deserializer<'de>,
    T: Deserialize<'de> + Default,
{
    let v = Value::deserialize(d)?;
    Ok(T::deserialize(v).unwrap_or_default())
}

impl AppConfig {
    pub const SECTIONS: [&'static str; 9] = ["general", "protection", "models", "chat", "agent", "web", "api", "cli", "memory"];

    /// 安全な範囲に直した値
    pub fn normalized(&self) -> AppConfig {
        let mut c = self.clone();
        c.models.memory_percent = self.models.memory_percent.clamp(Models::MEMORY_RANGE.0, Models::MEMORY_RANGE.1);
        c.models.unload_after_minutes = self.models.unload_after_minutes.clamp(Models::UNLOAD_RANGE.0, Models::UNLOAD_RANGE.1);
        c.chat.context_tokens = self.chat.context_tokens.clamp(FLOOR as i64, CEILING as i64);
        c.chat.max_output_tokens = self.chat.max_output_tokens.clamp(Chat::OUTPUT_RANGE.0, Chat::OUTPUT_RANGE.1);
        c.chat.temperature = if self.chat.temperature.is_finite() { self.chat.temperature.clamp(0.0, 2.0) } else { 0.7 };
        c.agent.command_timeout = self.agent.command_timeout.clamp(5, 3600);
        c.agent.max_steps = self.agent.max_steps.clamp(1, 100);
        if !(1024..=65535).contains(&self.api.port) {
            c.api.port = 8081;
        }
        c.memory = self.memory.normalized();
        c
    }

    /// 項目ごとのおすすめに戻す
    pub fn reset(&mut self, section: &str) {
        let d = AppConfig::default();
        match section {
            "general" => self.general = d.general,
            "skills" => self.agent.skills.clear(),
            "protection" => self.protection = d.protection,
            "models" => {
                let folder = self.models.folder.take();
                self.models = d.models;
                self.models.folder = folder;
            }
            "chat" => {
                let model = self.chat.model.take();
                self.chat = d.chat;
                self.chat.model = model;
            }
            "agent" => {
                let mcp = std::mem::take(&mut self.agent.mcp);
                let folders = std::mem::take(&mut self.agent.folders);
                let hooks = std::mem::take(&mut self.agent.hooks);
                self.agent = d.agent;
                self.agent.mcp = mcp;
                self.agent.folders = folders;
                self.agent.hooks = hooks;
            }
            "web" => {
                let key = std::mem::take(&mut self.web.brave_key);
                let url = std::mem::take(&mut self.web.searxng_url);
                self.web = d.web;
                self.web.brave_key = key;
                self.web.searxng_url = url;
            }
            "api" => self.api = d.api,
            "cli" => self.cli = d.cli,
            "memory" => {
                let registered = std::mem::take(&mut self.memory.registered);
                self.memory = d.memory;
                self.memory.registered = registered;
            }
            _ => {}
        }
    }

    pub fn port(&self) -> u16 {
        self.normalized().api.port as u16
    }
}

/// アプリと CLI が使う場所
pub mod paths {
    use super::*;

    /// %LOCALAPPDATA%\lisorizon-winX（試験などで LISORIZON_HOME に替えられる）
    pub fn home() -> PathBuf {
        if let Ok(h) = std::env::var("LISORIZON_HOME") {
            if !h.is_empty() {
                return PathBuf::from(h);
            }
        }
        let base = std::env::var_os("LOCALAPPDATA").map(PathBuf::from).unwrap_or_else(|| std::env::temp_dir());
        base.join("lisorizon-winX")
    }
    pub fn config() -> PathBuf {
        home().join("config.json")
    }
    pub fn keys() -> PathBuf {
        home().join("keys.json")
    }
    /// CLI がアプリの API を使うための鍵（この利用者だけが読める場所）
    pub fn cli_token() -> PathBuf {
        home().join("cli-token")
    }
    /// 動いているアプリの口（CLI が見つけるため）
    pub fn running() -> PathBuf {
        home().join("running.json")
    }
    pub fn conversations() -> PathBuf {
        home().join("conversations")
    }
    pub fn memory() -> PathBuf {
        home().join("memory.json")
    }
    pub fn default_models() -> PathBuf {
        home().join("models")
    }
    /// 資料の索引
    pub fn library() -> PathBuf {
        home().join("library")
    }
    /// つくった画像と動画
    pub fn media() -> PathBuf {
        home().join("media")
    }
    /// 画像の絵柄（Mac 版で覚えさせたもの）
    pub fn styles() -> PathBuf {
        home().join("styles")
    }
    pub fn logs() -> PathBuf {
        home().join("logs")
    }
    /// モデルの読み込み・待ち・降ろしの記録
    pub fn model_log() -> PathBuf {
        logs().join("models.log")
    }
    /// 試験など、ふだんと別の場所で動かしているか（サインイン時の起動・PATH など、PC 全体のものに触らない）
    pub fn is_custom_home() -> bool {
        std::env::var("LISORIZON_HOME").is_ok_and(|h| !h.is_empty())
    }

    /// 書きかけを見せないよう、別の名前で書いてから置きかえる。
    /// %LOCALAPPDATA% の中は、はじめからこの利用者だけが読み書きできる
    pub fn write_private(data: &[u8], to: &Path) -> std::io::Result<()> {
        if let Some(dir) = to.parent() {
            std::fs::create_dir_all(dir)?;
        }
        let tmp = to.with_extension(format!("tmp-{}", uuid::Uuid::new_v4().simple()));
        std::fs::write(&tmp, data)?;
        match std::fs::rename(&tmp, to) {
            Ok(()) => Ok(()),
            Err(e) => {
                let _ = std::fs::remove_file(&tmp);
                Err(e)
            }
        }
    }
}

#[derive(Debug, thiserror::Error, PartialEq)]
pub enum ConfigError {
    #[error("unknown setting: {0}")]
    UnknownKey(String),
    #[error("invalid value for {0}: {1}")]
    BadValue(String, String),
}

/// 設定ファイルを読み書きする
pub mod file {
    use super::*;

    pub fn load_from(path: &Path) -> Option<AppConfig> {
        let d = std::fs::read(path).ok()?;
        serde_json::from_slice::<AppConfig>(&d).ok().map(|c| c.normalized())
    }
    pub fn load() -> Option<AppConfig> {
        load_from(&paths::config())
    }
    pub fn save_to(config: &AppConfig, path: &Path) -> std::io::Result<()> {
        let v = serde_json::to_value(config.normalized()).unwrap_or(Value::Null);
        let text = serde_json::to_string_pretty(&sorted(v)).unwrap_or_default();
        paths::write_private(text.as_bytes(), path)
    }
    pub fn save(config: &AppConfig) -> std::io::Result<()> {
        save_to(config, &paths::config())
    }

    /// 名前の順に並べる（手で読みやすく、差分が小さくなる）
    fn sorted(v: Value) -> Value {
        match v {
            Value::Object(o) => {
                let mut keys: Vec<_> = o.into_iter().collect();
                keys.sort_by(|a, b| a.0.cmp(&b.0));
                Value::Object(keys.into_iter().map(|(k, v)| (k, sorted(v))).collect())
            }
            Value::Array(a) => Value::Array(a.into_iter().map(sorted).collect()),
            v => v,
        }
    }

    /// 値が無いと JSON に出ない項目（まだ決めていないもの）
    const OPTIONAL_KEYS: [&str; 2] = ["models.folder", "chat.model"];

    /// 「chat.temperature」のような名前で値を読む
    pub fn get(config: &AppConfig, path: &str) -> Result<Value, ConfigError> {
        let mut node = serde_json::to_value(config).unwrap_or(Value::Null);
        for key in path.split('.').filter(|k| !k.is_empty()) {
            match node.get(key) {
                Some(next) => node = next.clone(),
                None => {
                    if OPTIONAL_KEYS.contains(&path) {
                        return Ok(Value::Null);
                    }
                    return Err(ConfigError::UnknownKey(path.into()));
                }
            }
        }
        Ok(node)
    }

    /// 「chat.temperature」のような名前で値を変える。値は JSON として読み、読めなければ文字として扱う
    pub fn set(config: &AppConfig, path: &str, raw: &str) -> Result<AppConfig, ConfigError> {
        let keys: Vec<&str> = path.split('.').collect();
        if keys.is_empty() || keys.iter().any(|k| k.is_empty()) {
            return Err(ConfigError::UnknownKey(path.into()));
        }
        let value: Value = serde_json::from_str(raw).unwrap_or_else(|_| Value::String(raw.into()));
        let root = serde_json::to_value(config).unwrap_or(Value::Null);
        // 項目のまとまりの中身は自由（profiles・vision・enabled）。それ以外は、もとからある名前だけ
        const OPEN: [&str; 4] = ["profiles", "models.vision", "agent.enabled", "agent.skills"];
        fn put(node: Value, rest: &[&str], prefix: &str, path: &str, value: &Value) -> Result<Value, ConfigError> {
            let Some(key) = rest.first() else { return Ok(value.clone()) };
            let Value::Object(mut o) = node else { return Err(ConfigError::UnknownKey(path.into())) };
            let here = if prefix.is_empty() { key.to_string() } else { format!("{prefix}.{key}") };
            let open = OPEN.iter().any(|p| prefix == *p || prefix.starts_with(&format!("{p}.")));
            if !o.contains_key(*key) && !open && !OPTIONAL_KEYS.contains(&here.as_str()) {
                return Err(ConfigError::UnknownKey(path.into()));
            }
            let child = o.remove(*key).unwrap_or_else(|| Value::Object(Map::new()));
            o.insert(key.to_string(), put(child, &rest[1..], &here, path, value)?);
            Ok(Value::Object(o))
        }
        let changed = put(root, &keys, "", path, &value)?;
        let result: AppConfig = serde_json::from_value(changed).map_err(|_| ConfigError::BadValue(path.into(), raw.into()))?;
        let result = result.normalized();
        // 選べる値の外は、読めても標準に戻るので断る
        if let Value::String(wanted) = &value {
            if get(&result, path).ok() != Some(Value::String(wanted.clone())) {
                return Err(ConfigError::BadValue(path.into(), raw.into()));
            }
        }
        Ok(result)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn missing_keys_use_recommended_values() {
        let c: AppConfig = serde_json::from_str(r#"{"chat":{"temperature":0.3},"agent":{"approval":"whatever"}}"#).unwrap();
        assert_eq!(c.chat.temperature, 0.3);
        assert_eq!(c.chat.max_output_tokens, 4096);
        assert_eq!(c.agent.approval, ApprovalMode::Ask);
        assert_eq!(c.api.port, 8081);
        assert!(c.general.check_updates);
    }

    /// 2026-12-14 Louis：サインイン時の起動と CLI は初めからオン。前の版の設定（項目が無い）でもオンになり、切ったら切ったまま
    #[test]
    fn login_and_cli_are_on_by_default() {
        let old: AppConfig = serde_json::from_str(r#"{"general":{"keepRunning":true},"cli":{"launchApp":true}}"#).unwrap();
        assert!(old.general.open_at_login && old.cli.install && old.general.keep_running);
        let c = file::set(&old, "general.openAtLogin", "false").unwrap();
        let c = file::set(&c, "cli.install", "false").unwrap();
        let back: AppConfig = serde_json::from_str(&serde_json::to_string(&c).unwrap()).unwrap();
        assert!(!back.general.open_at_login && !back.cli.install);
    }

    #[test]
    fn normalizes_and_resets() {
        let mut c = AppConfig::default();
        c.models.memory_percent = 99;
        c.api.port = 80;
        c.chat.temperature = f64::NAN;
        let n = c.normalized();
        assert_eq!(n.models.memory_percent, 85);
        assert_eq!(n.api.port, 8081);
        assert_eq!(n.chat.temperature, 0.7);
        let mut c = AppConfig::default();
        c.chat.model = Some("m".into());
        c.chat.temperature = 1.5;
        c.reset("chat");
        assert_eq!(c.chat.temperature, 0.7);
        assert_eq!(c.chat.model.as_deref(), Some("m"));
    }

    #[test]
    fn get_and_set_by_path() {
        let c = AppConfig::default();
        assert_eq!(file::get(&c, "chat.temperature").unwrap(), serde_json::json!(0.7));
        assert_eq!(file::get(&c, "chat.model").unwrap(), Value::Null);
        assert!(file::get(&c, "chat.nope").is_err());
        let c = file::set(&c, "chat.temperature", "0.5").unwrap();
        assert_eq!(c.chat.temperature, 0.5);
        let c = file::set(&c, "agent.approval", "full-auto").unwrap();
        assert_eq!(c.agent.approval, ApprovalMode::FullAuto);
        assert!(file::set(&c, "agent.approval", "whatever").is_err());
        let c = file::set(&c, "profiles.fast.temperature", "0.1").unwrap();
        assert_eq!(c.profiles["fast"].temperature, Some(0.1));
        let c = file::set(&c, "chat.model", "gemma").unwrap();
        assert_eq!(c.chat.model.as_deref(), Some("gemma"));
        assert!(file::set(&c, "nope.x", "1").is_err());
    }
}
