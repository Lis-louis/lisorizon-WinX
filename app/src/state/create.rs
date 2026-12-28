//! 画像・動画をつくる：画面「つくる」と、会話の道具（作る仕組みは lisorizon-engine の media）

use super::App;
use async_trait::async_trait;
use lisorizon_core::agent::{tool_err, AgentTool, ToolContext, ToolError, ToolOutput, ToolRisk, ToolSpec};
use lisorizon_core::config::paths;
use lisorizon_core::error::APIError;
use lisorizon_core::governor::GovernorPacer;
use lisorizon_core::lang::say;
use lisorizon_core::media::{self, ImageRequest, MediaEvent, MediaKind, Style, VideoRequest, MAX_PROMPT};
use lisorizon_core::scheduling::Priority;
use lisorizon_engine::media::{Made, Order};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use tokio::sync::Notify;

/// 元の画像の大きさの上限（API と同じ）
const MAX_SOURCE: u64 = 20 * 1024 * 1024;

/// 作った画像か動画 1 つと、作ったときの頼み。同じ名前の .json で隣に残す
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Item {
    pub file: String,
    pub prompt: String,
    pub model: String,
    pub width: u32,
    pub height: u32,
    pub seed: i64,
    /// 作った時刻（ミリ秒）
    pub date: i64,
    /// 動画の長さ（秒）。画像なら無い
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub seconds: Option<u32>,
    /// 使った絵柄
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub style: Option<String>,
}

/// いま作っているものの進み具合
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct Making {
    pub stage: &'static str,
    pub done: u32,
    pub total: u32,
}

#[derive(Clone)]
pub enum Wanted {
    Image(ImageRequest),
    Video(VideoRequest),
}

/// 画面からの頼み
#[derive(Deserialize)]
pub struct Form {
    pub video: bool,
    pub prompt: String,
    pub width: u32,
    pub height: u32,
    #[serde(default)]
    pub count: u32,
    #[serde(default)]
    pub seconds: u32,
    pub seed: Option<i64>,
    pub source: Option<String>,
    #[serde(default)]
    pub style: Option<String>,
    #[serde(default = "one")]
    pub strength: f64,
}

fn one() -> f64 {
    1.0
}

impl Form {
    fn read(self) -> Result<Wanted, String> {
        let prompt = self.prompt.trim().to_string();
        if prompt.is_empty() || prompt.chars().count() > MAX_PROMPT {
            return Err(say("作りたいものを文で書いてください。", "Describe what you want to create."));
        }
        if self.seed.is_some_and(|s| !(0..=i32::MAX as i64).contains(&s)) {
            return Err(say("種は 0 から 2147483647 までの数です。", "The seed must be a number from 0 to 2147483647."));
        }
        let source = match &self.source {
            None => None,
            Some(p) => {
                let ok = std::fs::metadata(p).map(|m| m.is_file() && m.len() <= MAX_SOURCE).unwrap_or(false);
                let data = if ok { std::fs::read(p).ok() } else { None };
                Some(data.ok_or_else(|| say("元の画像を読めません（20 MB まで）。", "The source image could not be read (20 MB or less)."))?)
            }
        };
        let bad = || say("この大きさでは作れません。", "This size is not supported.");
        if self.video {
            if !VideoRequest::SIZES.contains(&(self.width, self.height)) || !VideoRequest::SECONDS.contains(&self.seconds) {
                return Err(bad());
            }
            let mut r = VideoRequest::new(&prompt);
            (r.width, r.height, r.seconds, r.seed, r.source) = (self.width, self.height, self.seconds, self.seed, source);
            Ok(Wanted::Video(r))
        } else {
            if !ImageRequest::valid_size(self.width, self.height) || !(1..=ImageRequest::MAX_COUNT).contains(&self.count) {
                return Err(bad());
            }
            let mut r = ImageRequest::new(&prompt, self.width, self.height);
            (r.count, r.seed, r.source) = (self.count, self.seed, source);
            (r.style, r.style_strength) = (self.style, self.strength.clamp(0.0, 2.0));
            Ok(Wanted::Image(r))
        }
    }
}

/// 作ったものの場所。名前だけを受け取り、このフォルダの外は指せない
pub fn media_path(file: &str) -> Option<PathBuf> {
    let plain = !file.is_empty() && file.chars().all(|c| c.is_ascii_alphanumeric() || "-_.".contains(c)) && !file.contains("..") && !file.starts_with('.');
    (plain && (file.ends_with(".png") || file.ends_with(".mp4"))).then(|| paths::media().join(file))
}

pub fn list_items(dir: &Path) -> Vec<Item> {
    let mut out: Vec<Item> = std::fs::read_dir(dir)
        .into_iter()
        .flatten()
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.extension().is_some_and(|x| x == "json"))
        .filter_map(|p| serde_json::from_slice::<Item>(&std::fs::read(p).ok()?).ok())
        .filter(|i| media_path(&i.file).is_some() && dir.join(&i.file).is_file())
        .collect();
    out.sort_by_key(|i| -i.date);
    out
}

/// 終わったら（失敗・中止でも）、進み具合の表示を消す
struct Working(Arc<App>);
impl Drop for Working {
    fn drop(&mut self) {
        self.0.ui.lock().making = None;
        self.0.emit_state();
    }
}

impl App {
    pub(super) fn create_json(&self) -> Value {
        json!({
            "helper": self.media.helper.is_some(),
            "styles": Style::all(&paths::styles()).iter().map(|s| &s.name).collect::<Vec<_>>(),
            "installed": self.media.installed().iter().map(|m| m.id).collect::<Vec<_>>(),
            "models": media::MODELS.iter().map(|m| json!({"id": m.id, "kind": m.kind, "gb": m.bytes() as f64 / 1e9, "license": m.license})).collect::<Vec<_>>(),
        })
    }

    /// 作って保存する。保護・メモリの上限・順番待ちは、会話と同じところ（ModelPool）で効く
    pub async fn make(self: &Arc<Self>, w: Wanted) -> Result<Vec<Item>, APIError> {
        {
            let mut ui = self.ui.lock();
            if ui.closing {
                return Err(APIError::new(503, say("アプリを閉じています。", "The app is closing.")));
            }
            if ui.making.is_some() {
                return Err(APIError::new(409, say("ほかの画像か動画を作っています。", "Another image or video is being made.")));
            }
            ui.making = Some(Making { stage: "waiting", done: 0, total: 0 });
        }
        let _working = Working(self.clone());
        self.emit_state();
        let weak = Arc::downgrade(self);
        let order = Order {
            priority: Priority::High,
            owner: "app".into(),
            from_app: false,
            pacer: Arc::new(GovernorPacer(self.governor.clone())),
            tell: Arc::new(move |e| {
                let (Some(app), MediaEvent::Progress { stage, done, total }) = (weak.upgrade(), e) else { return };
                {
                    let mut ui = app.ui.lock();
                    let Some(m) = ui.making.as_mut() else { return };
                    let next = match stage.as_str() {
                        "sampling" if total > 0 && done < total => Making { stage: "drawing", done, total },
                        "sampling" if total > 0 => Making { stage: "finishing", done, total },
                        _ if m.stage == "waiting" => Making { stage: "preparing", done: 0, total: 0 },
                        _ => return,
                    };
                    if *m == next {
                        return;
                    }
                    *m = next;
                }
                app.emit_state();
            }),
        };
        let (folder, name) = (paths::media(), chrono::Local::now().format("%Y%m%d-%H%M%S-%3f").to_string());
        let date = chrono::Utc::now().timestamp_millis();
        let item = |m: &Made, model: &str, prompt: &str, (width, height): (u32, u32), seconds, style| Item {
            file: m.path.file_name().unwrap_or_default().to_string_lossy().into_owned(),
            prompt: prompt.into(),
            model: model.into(),
            width,
            height,
            seed: m.seed,
            date,
            seconds,
            style,
        };
        let made: Vec<Item> = match &w {
            Wanted::Image(r) => {
                let m = self.media.pick(MediaKind::Image, r.model.as_deref())?;
                self.media.image(m, r, &folder, &name, &order).await?.iter().map(|x| item(x, m.id, &r.prompt, (r.width, r.height), None, r.style.clone())).collect()
            }
            Wanted::Video(r) => {
                let m = self.media.pick(MediaKind::Video, r.model.as_deref())?;
                vec![item(&self.media.video(m, r, &folder, &name, &order).await?, m.id, &r.prompt, (r.width, r.height), Some(r.seconds), None)]
            }
        };
        for i in &made {
            if let Ok(d) = serde_json::to_vec(i) {
                let _ = paths::write_private(&d, &folder.join(&i.file).with_extension("json"));
            }
        }
        self.ui.lock().items.splice(0..0, made.iter().cloned());
        Ok(made)
    }

    /// 画面の「つくる」
    pub fn create(self: &Arc<Self>, f: Form) -> Result<(), String> {
        let w = f.read()?;
        let stop = Arc::new(Notify::new());
        {
            let mut slot = self.make_stop.lock();
            if slot.is_some() || self.ui.lock().making.is_some() {
                return Err(say("ほかの画像か動画を作っています。", "Another image or video is being made."));
            }
            *slot = Some(stop.clone());
        }
        self.ui.lock().create_error = None;
        let app = self.clone();
        tauri::async_runtime::spawn(async move {
            let r = tokio::select! {
                r = app.make(w) => Some(r),
                _ = stop.notified() => None,
            };
            *app.make_stop.lock() = None;
            if let Some(Err(e)) = r {
                app.ui.lock().create_error = Some(e.message);
            }
            app.emit_state();
        });
        Ok(())
    }

    /// 覚えさせた絵柄（Mac 版で作ったフォルダ）を取り込む
    pub fn add_style(&self, from: &Path) -> Result<(), String> {
        let s = Style::read(from).ok_or_else(|| say("絵柄のフォルダではありません（style.json と style.safetensors が入ったフォルダを選んでください）。", "This is not a style folder. Choose the folder that contains style.json and style.safetensors."))?;
        if Style::all(&paths::styles()).iter().any(|x| x.name == s.name) {
            return Err(say("同じ名前の絵柄があります。", "A style with this name already exists."));
        }
        let to = paths::styles().join(uuid::Uuid::new_v4().simple().to_string());
        let copy = || -> std::io::Result<()> {
            std::fs::create_dir_all(&to)?;
            // 説明を後に置く（途中で止まったものは一覧に出ない）
            std::fs::copy(&s.file, to.join(Style::WEIGHTS))?;
            std::fs::copy(from.join(Style::INFO), to.join(Style::INFO)).map(|_| ())
        };
        let r = copy().map_err(|e| {
            let _ = std::fs::remove_dir_all(&to);
            e.to_string()
        });
        self.emit_state();
        r
    }
    pub fn delete_style(&self, name: &str) {
        for s in Style::all(&paths::styles()).iter().filter(|s| s.name == name) {
            if let Some(d) = s.file.parent() {
                recycle(d);
            }
        }
        self.emit_state();
    }

    pub fn stop_create(&self) {
        if let Some(s) = self.make_stop.lock().as_ref() {
            s.notify_one();
        }
    }

    /// ごみ箱に入れる（戻せるように）
    pub fn delete_media(&self, file: &str) {
        let Some(p) = media_path(file) else { return };
        if p.exists() && !recycle(&p) {
            self.ui.lock().create_error = Some(say("ごみ箱に入れられませんでした。", "Could not move it to the Recycle Bin."));
        } else {
            let _ = std::fs::remove_file(p.with_extension("json"));
            self.ui.lock().items.retain(|i| i.file != file);
        }
        self.emit_state();
    }

    /// アプリが足す会話の道具：画像・動画・資料（使える用意のあるものだけ）
    pub(super) fn own_tools(self: &Arc<Self>) -> Vec<Arc<dyn AgentTool>> {
        self.media.installed().iter().map(|m| Arc::new(MakeTool::new(self.clone(), m.kind)) as Arc<dyn AgentTool>).chain(self.library_tool()).collect()
    }
}

pub(super) fn recycle(p: &Path) -> bool {
    use std::os::windows::ffi::OsStrExt;
    use windows::core::PCWSTR;
    use windows::Win32::UI::Shell::{SHFileOperationW, FOF_ALLOWUNDO, FOF_NOCONFIRMATION, FOF_NOERRORUI, FOF_SILENT, FO_DELETE, SHFILEOPSTRUCTW};
    // 名前の並びの終わりは、0 が 2 つ
    let from: Vec<u16> = p.as_os_str().encode_wide().chain([0, 0]).collect();
    let mut op = SHFILEOPSTRUCTW { wFunc: FO_DELETE, pFrom: PCWSTR(from.as_ptr()), fFlags: (FOF_ALLOWUNDO | FOF_NOCONFIRMATION | FOF_NOERRORUI | FOF_SILENT).0 as u16, ..Default::default() };
    unsafe { SHFileOperationW(&mut op) == 0 && !op.fAnyOperationsAborted.as_bool() }
}

/// 会話の中で画像・動画を作る道具
struct MakeTool {
    app: Arc<App>,
    kind: MediaKind,
    spec: ToolSpec,
}

impl MakeTool {
    fn new(app: Arc<App>, kind: MediaKind) -> Self {
        let (name, description, what, shape) = match kind {
            MediaKind::Image => (
                "generate_image",
                "Make a new picture from a text description and show it to the user in this chat. Use it only when the user asks for a picture. It takes a while.",
                "A detailed description of the picture, in English: subject, style, light, composition.",
                "square (default), landscape or portrait.",
            ),
            MediaKind::Video => (
                "generate_video",
                "Make a short silent video clip from a text description and show it to the user in this chat. Use it only when the user asks for a video. It takes several minutes.",
                "A detailed description of the clip, in English: subject, movement, place, light, style.",
                "landscape (default) or portrait.",
            ),
        };
        let mut parameters = json!({"type": "object", "properties": {"prompt": {"type": "string", "description": what}, "shape": {"type": "string", "description": shape}}, "required": ["prompt"]});
        let styles: Vec<String> = if kind == MediaKind::Image { Style::all(&paths::styles()).into_iter().take(20).map(|s| s.name).collect() } else { vec![] };
        if !styles.is_empty() {
            parameters["properties"]["style"] = json!({"type": "string", "description": format!("A style the user trained. Use it only when the user asks for it by name. One of: {}", styles.join(", "))});
        }
        // 自分のフォルダに新しく足すだけで、利用者のファイルは変えないので、許可はたずねない
        MakeTool { app, kind, spec: ToolSpec { name: name.into(), description: description.into(), parameters, risk: ToolRisk::Read } }
    }
}

#[async_trait]
impl AgentTool for MakeTool {
    fn spec(&self) -> &ToolSpec {
        &self.spec
    }
    fn summary(&self, a: &Value) -> String {
        let what = if self.kind == MediaKind::Image { say("画像をつくる", "Make an image") } else { say("動画をつくる", "Make a video") };
        format!("{what}：{}", a["prompt"].as_str().unwrap_or(""))
    }
    async fn run(&self, a: &Value, _ctx: &ToolContext) -> Result<ToolOutput, ToolError> {
        let p = a["prompt"].as_str().unwrap_or("").trim();
        if p.is_empty() || p.chars().count() > MAX_PROMPT {
            return tool_err("prompt is required.");
        }
        let shape = a["shape"].as_str().unwrap_or("");
        let (w, what) = match self.kind {
            MediaKind::Image => {
                let (w, h) = match shape {
                    "landscape" => (1152, 896),
                    "portrait" => (896, 1152),
                    _ => (1024, 1024),
                };
                let mut r = ImageRequest::new(p, w, h);
                r.style = a["style"].as_str().filter(|s| !s.is_empty()).map(Into::into);
                (Wanted::Image(r), "picture")
            }
            MediaKind::Video => {
                let mut r = VideoRequest::new(p);
                if shape == "portrait" {
                    (r.width, r.height) = (480, 832);
                }
                (Wanted::Video(r), "video")
            }
        };
        let made = self.app.make(w).await.map_err(|e| ToolError(e.message))?;
        Ok(ToolOutput {
            images: made.into_iter().map(|i| i.file).collect(),
            ..ToolOutput::new(format!("The {what} was made and is already shown to the user. You cannot see it, so do not describe details you are not sure of."))
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_names_inside_the_folder() {
        assert!(media_path("20261228-101500-123.png").is_some());
        for bad in ["", "../config.json", "..\\a.png", "a/b.png", "C:a.png", "config.json", ".png", "a..png"] {
            assert!(media_path(bad).is_none(), "{bad}");
        }
    }

    #[test]
    fn forms() {
        let f = |v: Value| serde_json::from_value::<Form>(v).unwrap().read();
        assert!(matches!(f(json!({"video": false, "prompt": " cat ", "width": 1024, "height": 1024, "count": 2, "seed": null, "source": null})), Ok(Wanted::Image(r)) if r.prompt == "cat" && r.count == 2));
        assert!(matches!(f(json!({"video": true, "prompt": "cat", "width": 480, "height": 832, "seconds": 3, "seed": 5, "source": null})), Ok(Wanted::Video(r)) if r.seconds == 3 && r.seed == Some(5)));
        assert!(f(json!({"video": false, "prompt": " ", "width": 1024, "height": 1024, "count": 1, "seed": null, "source": null})).is_err());
        assert!(f(json!({"video": true, "prompt": "cat", "width": 1024, "height": 1024, "seconds": 3, "seed": null, "source": null})).is_err());
        assert!(f(json!({"video": false, "prompt": "cat", "width": 1024, "height": 1024, "count": 1, "seed": -1, "source": null})).is_err());
        assert!(f(json!({"video": false, "prompt": "cat", "width": 1024, "height": 1024, "count": 1, "seed": null, "source": "C:\\nope.png"})).is_err());
    }

    #[test]
    fn lists_what_is_there() {
        let d = tempfile::tempdir().unwrap();
        let item = |file: &str, date| Item { file: file.into(), prompt: "p".into(), model: "m".into(), width: 1, height: 1, seed: 1, date, seconds: None, style: None };
        for (i, exists) in [(item("a.png", 1), true), (item("b.png", 2), true), (item("gone.png", 3), false)] {
            if exists {
                std::fs::write(d.path().join(&i.file), b"x").unwrap();
            }
            std::fs::write(d.path().join(&i.file).with_extension("json"), serde_json::to_vec(&i).unwrap()).unwrap();
        }
        assert_eq!(list_items(d.path()).iter().map(|i| i.file.as_str()).collect::<Vec<_>>(), ["b.png", "a.png"]);
    }
}
