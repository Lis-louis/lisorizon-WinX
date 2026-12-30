//! OpenAI 互換の受け口。この PC の中（127.0.0.1）だけで待ち受ける

use crate::engine::GenerationEvent;
use crate::embedder::Embedders;
use crate::media::{MediaMaker, Order};
use crate::pool::ModelPool;
use axum::body::{Body, Bytes};
use axum::extract::{DefaultBodyLimit, State};
use axum::http::{HeaderMap, HeaderValue, Method, StatusCode, Uri};
use axum::response::{IntoResponse, Response};
use axum::Router;
use futures::future::BoxFuture;
use futures::{FutureExt, StreamExt};
use lisorizon_core::access::{self, APIKey, Caller};
use lisorizon_core::context::TaskKind;
use lisorizon_core::error::APIError;
use lisorizon_core::governor::{uptime, Pacer};
use lisorizon_core::load_queue::{self as queue, Reason};
use lisorizon_core::model_log::UnloadReason;
use lisorizon_core::media::{self, ImageRequest, MediaEvent, MediaKind, VideoJobs, VideoRequest};
use lisorizon_core::openai::{self, out, ChatRequest, FunctionCall};
use lisorizon_core::scheduling::{Admission, AdmissionTicket};
use base64::Engine as _;
use serde_json::{json, Value};
use std::collections::HashMap;
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::oneshot;

/// API が使う、アプリの今の様子と設定
#[derive(Clone)]
pub struct ServerContext {
    pub pool: Arc<ModelPool>,
    /// 画像・動画を作るところ
    pub media: Arc<MediaMaker>,
    /// 埋め込み
    pub embedders: Arc<Embedders>,
    /// 生成の速さを決める
    pub pacer: Arc<dyn Fn() -> Arc<dyn Pacer> + Send + Sync>,
    /// 鍵の一覧・鍵が要るか・名前で読み込むか
    pub access: Arc<dyn Fn() -> (Vec<APIKey>, bool, bool) + Send + Sync>,
    /// PC の保護の様子（status で返す）
    pub protection: Arc<dyn Fn() -> Value + Send + Sync>,
    pub version: String,
    /// 保護のため止まっているなら、その理由と、何秒後に試してよいか
    pub paused: Arc<dyn Fn() -> Option<(String, u64)> + Send + Sync>,
    /// Hugging Face からモデルを取り始める
    pub pull: Arc<dyn Fn(String) -> Result<(), APIError> + Send + Sync>,
    /// 取得の様子（無ければ null）
    pub download: Arc<dyn Fn() -> Value + Send + Sync>,
    /// メモリの空きと、閉じてよい一覧に登録したもの（GET /api/v1/memory）
    pub memory: Arc<dyn Fn() -> futures::future::BoxFuture<'static, Value> + Send + Sync>,
    /// 登録したものを閉じてメモリを空ける（要る GB。None なら登録したものを全部）
    pub reclaim: Arc<dyn Fn(Option<f64>) -> futures::future::BoxFuture<'static, Value> + Send + Sync>,
    /// Web を探す・ページを読む（設定で切ってあれば断る）
    pub web: Arc<dyn Fn(access::WebRequest) -> futures::future::BoxFuture<'static, Result<Value, APIError>> + Send + Sync>,
}

struct Shared {
    ctx: ServerContext,
    videos: Arc<VideoJobs>,
    port: u16,
    /// 同時に受ける頼みの数（アプリごと・全体）
    admission: Arc<Admission>,
}

/// 画像つきの頼みのため、本文は大きめに受ける
const MAX_BODY: usize = 32 * 1024 * 1024;

pub struct APIServer {
    videos: Arc<VideoJobs>,
    stop: Option<oneshot::Sender<()>>,
    task: Option<tokio::task::JoinHandle<()>>,
    pub port: u16,
}

impl APIServer {
    pub async fn start(port: u16, ctx: ServerContext) -> Result<APIServer, APIError> {
        if port < 1024 {
            return Err(APIError::new(400, "invalid port"));
        }
        let listener = tokio::net::TcpListener::bind(("127.0.0.1", port)).await.map_err(|e| APIError::new(500, format!("could not listen on port {port}: {e}")))?;
        let shared = Arc::new(Shared { ctx, videos: VideoJobs::new(std::env::temp_dir().join(format!("lisorizon-videos-{}", uuid::Uuid::new_v4().simple())), VideoJobs::KEEP), port, admission: Admission::new(4, 16) });
        let videos = shared.videos.clone();
        let app = Router::new().fallback(handle).layer(DefaultBodyLimit::max(MAX_BODY)).with_state(shared);
        let (tx, rx) = oneshot::channel::<()>();
        let task = tokio::spawn(async move {
            let _ = axum::serve(listener, app)
                .with_graceful_shutdown(async move {
                    let _ = rx.await;
                })
                .await;
        });
        Ok(APIServer { videos, stop: Some(tx), task: Some(task), port })
    }

    pub fn stop(&mut self) {
        if let Some(s) = self.stop.take() {
            let _ = s.send(());
        }
        self.videos.clear();
        // 返事の途中の接続も切る
        if let Some(t) = self.task.take() {
            t.abort();
        }
    }
}

impl Drop for APIServer {
    fn drop(&mut self) {
        self.stop();
    }
}

fn error_response(e: &APIError) -> Response {
    let status = StatusCode::from_u16(e.status).unwrap_or(StatusCode::INTERNAL_SERVER_ERROR);
    let mut r = (status, [("content-type", "application/json")], e.json().to_string()).into_response();
    if let Some(s) = e.retry_after {
        r.headers_mut().insert("retry-after", HeaderValue::from_str(&s.to_string()).unwrap());
    }
    r
}

fn json_response(v: Value) -> Response {
    (StatusCode::OK, [("content-type", "application/json")], v.to_string()).into_response()
}

async fn handle(State(s): State<Arc<Shared>>, method: Method, uri: Uri, headers: HeaderMap, body: Bytes) -> Response {
    match route(&s, &method, uri.path(), &headers, body).await {
        Ok(r) => r,
        Err(e) => error_response(&e),
    }
}

fn header_map(h: &HeaderMap) -> HashMap<String, Vec<String>> {
    let mut m: HashMap<String, Vec<String>> = HashMap::new();
    for (k, v) in h {
        m.entry(k.as_str().to_lowercase()).or_default().push(v.to_str().unwrap_or("\u{fffd}").to_string());
    }
    m
}

async fn route(s: &Arc<Shared>, method: &Method, path: &str, headers: &HeaderMap, body: Bytes) -> Result<Response, APIError> {
    if let Some(why) = openai::request_rejection(method.as_str(), &header_map(headers), s.port) {
        return Err(APIError::new(403, why));
    }
    let (keys, required, auto_load) = (s.ctx.access)();
    let auth = headers.get("authorization").and_then(|v| v.to_str().ok());
    let caller = access::caller(auth, &keys, required)?;
    let pool = &s.ctx.pool;
    match (method.as_str(), path) {
        ("GET", "/v1/models") => {
            let loaded: Vec<String> = pool.loaded().into_iter().filter(|m| !m.loading).map(|m| m.name).collect();
            let auto = caller.auto_load.unwrap_or(auto_load);
            let mut list: Vec<(String, bool)> = if auto {
                pool.models().into_iter().map(|m| (m.name.clone(), loaded.contains(&m.name))).collect()
            } else {
                let mut l = loaded.clone();
                l.sort();
                l.into_iter().map(|n| (n, true)).collect()
            };
            if auto {
                list.extend(s.ctx.embedders.models().into_iter().map(|m| (m.name, false)));
                list.extend(s.ctx.media.installed().iter().map(|m| (m.id.to_string(), false)));
            }
            Ok(json_response(out::models(&list.into_iter().filter(|(n, _)| caller.may_use(n)).collect::<Vec<_>>())))
        }
        ("POST", "/v1/chat/completions") => {
            let mut chat = ChatRequest::from_json(&body)?;
            if let Some(m) = &chat.model {
                if !caller.may_use(m) {
                    return Err(APIError::new(403, format!("this API key cannot use the model '{m}'")));
                }
            }
            if let Some(cap) = caller.max_tokens {
                chat.max_tokens = Some(chat.max_tokens.unwrap_or(cap).min(cap));
            }
            let ticket = s.admission.enter(&caller.owner())?;
            let (stream, model, include_usage) = (chat.stream, chat.model.clone(), chat.include_usage);
            let load = caller.auto_load.unwrap_or(auto_load);
            let mut start = start_chat(s.clone(), chat, caller, load, ticket).boxed();
            if !stream {
                let mut c = start.await?;
                let (mut text, mut reasoning, mut calls) = (String::new(), String::new(), Vec::<FunctionCall>::new());
                while let Some(e) = c.events.recv().await {
                    match e? {
                        GenerationEvent::Text(t) => text += &t,
                        GenerationEvent::Reasoning(t) => reasoning += &t,
                        GenerationEvent::ToolCalls(x) => calls.extend(x),
                        GenerationEvent::Finished { reason, usage, .. } => {
                            return Ok(json_response(out::completion(&c.id, &c.model, c.created, &text, &reasoning, &reason, usage, &calls)));
                        }
                    }
                }
                return Err(APIError::new(500, "generation failed"));
            }
            // 少しずつ返す。相手が切ると、この流れが落とされて、順番待ちも生成も止まる。
            // すぐ始められない（保護で止まっている・モデルの順番待ち）ときは、先にストリームを始めて知らせを流し、接続を保つ
            let started = uptime();
            let first = match tokio::time::timeout(FIRST_KEEP_ALIVE, &mut start).await {
                Ok(c) => Phase::Talking(c?, false),
                Err(_) => Phase::Waiting(start),
            };
            let body = chat_stream(s.clone(), first, model, started, include_usage);
            let mut r = Response::new(Body::from_stream(body));
            let h = r.headers_mut();
            h.insert("content-type", HeaderValue::from_static("text/event-stream"));
            h.insert("cache-control", HeaderValue::from_static("no-cache"));
            Ok(r)
        }
        ("POST", "/v1/embeddings") => {
            let req = openai::EmbeddingRequest::from_json(&body)?;
            let m = s.ctx.embedders.pick(req.model.as_deref())?;
            if !caller.may_use(&m.name) {
                return Err(APIError::new(403, format!("this API key cannot use the model '{}'", m.name)));
            }
            if !caller.auto_load.unwrap_or(auto_load) {
                return Err(APIError::new(403, "loading models on request is turned off, so embeddings cannot be made"));
            }
            let _ticket = s.admission.enter(&caller.owner())?;
            wait_while_paused(s).await?;
            let (v, tokens) = s.ctx.embedders.embed(&m, req.input.clone(), caller.priority, &caller.owner(), (s.ctx.pacer)()).await?;
            Ok(json_response(req.reply(&m.name, v, tokens)))
        }
        ("POST", "/v1/images/generations") => {
            let req = ImageRequest::from_json(&body)?;
            let (m, order) = media_order(s, &caller, auto_load, MediaKind::Image, req.model.as_deref())?;
            let _ticket = s.admission.enter(&caller.owner())?;
            wait_while_paused(s).await?;
            let dir = TempDir(std::env::temp_dir().join(format!("lisorizon-images-{}", uuid::Uuid::new_v4().simple())));
            let made = s.ctx.media.image(m, &req, &dir.0, "image", &order).await?;
            let data = made
                .iter()
                .map(|i| std::fs::read(&i.path).map(|b| json!({"b64_json": base64::engine::general_purpose::STANDARD.encode(b)})))
                .collect::<Result<Vec<_>, _>>()
                .map_err(|e| APIError::new(500, e.to_string()))?;
            Ok(json_response(json!({"created": chrono::Utc::now().timestamp(), "data": data})))
        }
        ("POST", "/v1/videos") => {
            let req = VideoRequest::from_json(&body)?;
            let (m, mut order) = media_order(s, &caller, auto_load, MediaKind::Video, req.model.as_deref())?;
            let (s2, r2) = (Arc::downgrade(s), req.clone());
            Ok(json_response(s.videos.start(&req, m.id, &caller.owner(), move |folder, tell| async move {
                let s = s2.upgrade().ok_or_else(|| APIError::new(503, "the server stopped"))?;
                wait_while_paused(&s).await?;
                order.tell = Arc::new(move |e| {
                    if let MediaEvent::Progress { stage, done, total } = e {
                        // 描く回数で進み具合を出す。仕上げの分を残しておく
                        tell(if stage == "sampling" && total > 0 { 5 + 90 * done / total } else { 1 });
                    }
                });
                Ok(s.ctx.media.video(m, &r2, &folder, "video", &order).await?.path)
            })?))
        }
        ("GET", "/v1/videos") => Ok(json_response(s.videos.list(&caller.owner()))),
        (method, path) if path.starts_with("/v1/videos/") => {
            let owner = caller.owner();
            match (method, path["/v1/videos/".len()..].split_once('/')) {
                ("GET", None) => Ok(json_response(s.videos.get(&path["/v1/videos/".len()..], &owner)?)),
                ("DELETE", None) => Ok(json_response(s.videos.remove(&path["/v1/videos/".len()..], &owner)?)),
                ("GET", Some((id, "content"))) => {
                    let b = std::fs::read(s.videos.file(id, &owner)?).map_err(|e| APIError::new(500, e.to_string()))?;
                    Ok((StatusCode::OK, [("content-type", "video/mp4")], b).into_response())
                }
                _ => Err(APIError::new(404, "not found")),
            }
        }
        ("GET", "/api/v1/status") => Ok(json_response(status(s).await)),
        ("POST", "/api/v1/models/load") => {
            if !caller.can_manage {
                return Err(APIError::new(403, "this API key cannot load or unload models"));
            }
            let name = access::manage_model(&body)?.ok_or_else(|| APIError::new(400, "model is required"))?;
            if !caller.may_use(&name) {
                return Err(APIError::new(403, format!("this API key cannot use the model '{name}'")));
            }
            wait_while_paused(s).await?;
            pool.load(&name, true, named_owner(&caller).as_deref()).await?;
            Ok(json_response(status(s).await))
        }
        ("POST", "/api/v1/models/pull") => {
            if !caller.can_manage {
                return Err(APIError::new(403, "this API key cannot download models"));
            }
            let name = access::manage_model(&body)?.ok_or_else(|| APIError::new(400, "model is required (author/name)"))?;
            (s.ctx.pull)(name.clone())?;
            Ok(json_response(json!({"started": true, "model": name})))
        }
        ("POST", "/api/v1/models/unload") => {
            if !caller.can_manage {
                return Err(APIError::new(403, "this API key cannot load or unload models"));
            }
            match access::manage_model(&body)? {
                Some(n) => pool.unload(&n, UnloadReason::Requested, "").await,
                None => pool.unload_all().await,
            }
            Ok(json_response(status(s).await))
        }
        ("GET", "/api/v1/memory") => Ok(json_response((s.ctx.memory)().await)),
        ("POST", "/api/v1/memory/reclaim") => {
            // 閉じてよい一覧に登録したものだけ閉じる（つないだアプリが、ほかのアプリを閉じられないように）
            if !caller.can_manage {
                return Err(APIError::new(403, "this API key cannot free memory"));
            }
            let need = access::reclaim_need(&body)?;
            Ok(json_response((s.ctx.reclaim)(need).await))
        }
        ("POST", "/api/v1/web/search") | ("POST", "/api/v1/web/fetch") => {
            let req = if path.ends_with("search") { access::WebRequest::search(&body) } else { access::WebRequest::fetch(&body) }?;
            let _ticket = s.admission.enter(&caller.owner())?;
            Ok(json_response((s.ctx.web)(req).await?))
        }
        _ => Err(APIError::new(404, "not found")),
    }
}

/// 使い終わったら消すフォルダ
struct TempDir(std::path::PathBuf);
impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// 画像・動画の頼みに使うモデルと、頼み方。鍵の決まりは会話と同じ
fn media_order(s: &Arc<Shared>, caller: &access::Caller, auto_load: bool, kind: MediaKind, name: Option<&str>) -> Result<(&'static media::MediaModel, Order), APIError> {
    let refused = |n: &str| APIError::new(403, format!("this API key cannot use the model '{n}'"));
    if let Some(n) = name.filter(|n| !caller.may_use(n)) {
        return Err(refused(n));
    }
    let m = s.ctx.media.pick(kind, name)?;
    if !caller.may_use(m.id) {
        return Err(refused(m.id));
    }
    if !caller.auto_load.unwrap_or(auto_load) {
        return Err(APIError::new(403, "loading models on request is turned off, so images and videos cannot be made"));
    }
    Ok((m, Order { priority: caller.priority, owner: caller.owner(), from_app: true, pacer: (s.ctx.pacer)(), tell: Arc::new(|_| {}) }))
}

/// 順番待ちの知らせを始めるまでの時間と、その間隔
const FIRST_KEEP_ALIVE: Duration = Duration::from_secs(3);
const KEEP_ALIVE: Duration = Duration::from_secs(10);

/// 生成を始めた頼み。落とすと、モデルの借り物と受け付けの札を返す
struct Chat {
    events: crate::engine::GenerationStream,
    id: String,
    model: String,
    created: i64,
    _lease: crate::pool::Lease,
    _ticket: AdmissionTicket,
}

/// 入れ替えの決まりで、同じアプリかを見分ける名前（鍵の無い頼みは、どのアプリか分からないので None）
fn named_owner(caller: &Caller) -> Option<String> {
    caller.name.as_ref().map(|_| caller.owner())
}

/// PC の保護で止まっている間は、断らずに待つ（キュー）。待ちすぎたら断る
async fn wait_while_paused(s: &Shared) -> Result<(), APIError> {
    let started = uptime();
    let mut noted = false;
    while let Some((why, retry)) = (s.ctx.paused)() {
        if !std::mem::replace(&mut noted, true) {
            s.ctx.pool.log(&format!("wait reason=paused why={why}"));
        }
        if uptime() - started > queue::MAX_WAIT {
            return Err(APIError::new(503, why).with_code(APIError::PROTECTION_PAUSED).retry(retry));
        }
        tokio::time::sleep(Duration::from_secs(2)).await;
    }
    Ok(())
}

/// 順番を待ってモデルを借り、生成を始める
async fn start_chat(s: Arc<Shared>, mut chat: ChatRequest, caller: Caller, auto_load: bool, ticket: AdmissionTicket) -> Result<Chat, APIError> {
    wait_while_paused(&s).await?;
    let pool = &s.ctx.pool;
    let lease = pool.lease(chat.model.as_deref(), auto_load, true, named_owner(&caller).as_deref()).await?;
    // 名前を書かずに頼んだときも、使ってよいモデルか確かめる
    let model = lease.engine.name.clone();
    if !caller.may_use(&model) {
        return Err(APIError::new(403, format!("this API key cannot use the model '{model}'")));
    }
    chat.context_limit = Some(pool.context_limit(&model, chat.task));
    if chat.has_images() && !lease.engine.vision {
        return Err(APIError::new(400, format!("the model '{model}' cannot read images")));
    }
    let events = lease.engine.generate(chat, (s.ctx.pacer)(), caller.priority, &caller.owner());
    Ok(Chat { events, id: format!("chatcmpl-{}", uuid::Uuid::new_v4()), model, created: chrono::Utc::now().timestamp(), _lease: lease, _ticket: ticket })
}

enum Phase {
    /// 順番を待っている
    Waiting(BoxFuture<'static, Result<Chat, APIError>>),
    /// 返している（true：最初の出来事が来た。それより後は、順番待ちの知らせを送らない）
    Talking(Chat, bool),
    Done,
}

/// Server-Sent Events の流れ。生成が始まるまでは、順番待ちの知らせ（コメント行）を 10 秒ごとに流す。
/// 送り始めたあとの失敗は、OpenAI と同じく error の出来事として伝える
fn chat_stream(s: Arc<Shared>, first: Phase, model: Option<String>, started: f64, include_usage: bool) -> impl futures::Stream<Item = Result<Bytes, std::io::Error>> + Send {
    let hello = |c: &Chat| out::chunk(&c.id, &c.model, c.created, json!({"role": "assistant", "content": ""}), None);
    let head = match &first {
        Phase::Talking(c, _) => hello(c),
        _ => keep_alive(&s, model.as_deref(), started),
    };
    let rest = futures::stream::unfold(first, move |phase| {
        let (s, model) = (s.clone(), model.clone());
        async move {
            let (text, next) = match phase {
                Phase::Done => return None,
                Phase::Waiting(mut start) => match tokio::time::timeout(KEEP_ALIVE, &mut start).await {
                    Ok(Ok(c)) => (hello(&c), Phase::Talking(c, false)),
                    Ok(Err(e)) => (out::event(&e.json()) + out::DONE, Phase::Done),
                    Err(_) => (keep_alive(&s, model.as_deref(), started), Phase::Waiting(start)),
                },
                Phase::Talking(mut c, talking) => {
                    // 生成の順番（ほかの頼みの生成が終わるの）を待つ間も、最初の出来事までは知らせを流し続ける
                    let event = if talking {
                        c.events.recv().await
                    } else {
                        match tokio::time::timeout(KEEP_ALIVE, c.events.recv()).await {
                            Ok(e) => e,
                            Err(_) => return Some((Ok(Bytes::from(keep_alive(&s, model.as_deref(), started))), Phase::Talking(c, false))),
                        }
                    };
                    let chunk = |delta: Value| out::chunk(&c.id, &c.model, c.created, delta, None);
                    let text = match event? {
                        Ok(GenerationEvent::Text(t)) => chunk(json!({"content": t})),
                        Ok(GenerationEvent::Reasoning(t)) => chunk(json!({"reasoning_content": t})),
                        Ok(GenerationEvent::ToolCalls(x)) => chunk(out::tool_calls_delta(&x)),
                        Ok(GenerationEvent::Finished { reason, usage, tokens_per_second }) => {
                            let mut t = out::chunk(&c.id, &c.model, c.created, json!({}), Some(&reason));
                            if include_usage {
                                t += &out::usage_chunk(&c.id, &c.model, c.created, usage, Some(tokens_per_second));
                            }
                            return Some((Ok(Bytes::from(t + out::DONE)), Phase::Done));
                        }
                        Err(e) => return Some((Ok(Bytes::from(out::event(&e.json()))), Phase::Done)),
                    };
                    (text, Phase::Talking(c, true))
                }
            };
            Some((Ok(Bytes::from(text)), next))
        }
    });
    futures::stream::once(async move { Ok(Bytes::from(head)) }).chain(rest)
}

fn keep_alive(s: &Shared, model: Option<&str>, started: f64) -> String {
    let pool = &s.ctx.pool;
    let (position, reason) = if (s.ctx.paused)().is_some() {
        (1, Reason::Protection)
    } else {
        pool.queue_position(model).unwrap_or_else(|| (pool.gate.waiting_count() + 1, Reason::ModelInUse))
    };
    queue::keep_alive(reason, position, uptime() - started)
}

fn round1(v: f64) -> f64 {
    (v * 10.0).round() / 10.0
}

fn tenth(gb: f64) -> f64 {
    (gb * 10.0).round() / 10.0
}

async fn status(s: &Arc<Shared>) -> Value {
    let pool = &s.ctx.pool;
    let loaded = pool.loaded();
    let mut models: Vec<Value> = pool
        .models()
        .iter()
        .map(|m| {
            let l = loaded.iter().find(|l| l.name == m.name);
            let state = match l {
                None => "not_loaded",
                Some(l) if l.loading => "loading",
                Some(l) if l.busy => "busy",
                Some(_) => "loaded",
            };
            json!({
                "id": m.name,
                "kind": "chat",
                "size_gb": (m.gb * 10.0).round() / 10.0,
                "fits": pool.fits(m),
                "state": state,
                "vision": l.map(|l| l.vision).unwrap_or(false),
                "gpu": l.map(|l| l.gpu).unwrap_or(false),
                "context": {"chat": pool.context_limit(&m.name, TaskKind::Chat), "work": pool.context_limit(&m.name, TaskKind::Work)},
            })
        })
        .collect();
    models.extend(s.ctx.embedders.models().iter().map(|m| json!({"id": m.name, "kind": "embedding", "size_gb": tenth(m.gb), "state": "not_loaded", "vision": false})));
    models.extend(s.ctx.media.installed().iter().map(|m| {
        json!({"id": m.id, "kind": m.kind, "size_gb": tenth(m.bytes() as f64 / 1_073_741_824.0), "memory_gb": m.memory_gb, "state": "not_loaded", "vision": false})
    }));
    json!({
        "version": s.ctx.version,
        "protection": (s.ctx.protection)(),
        "models": models,
        "recent": pool.recent(),
        "waiting": pool.gate.waiting_count(),
        "queue": pool.queued().iter().map(|q| json!({
            "model": q.model, "reason": q.reason.code(), "waited_s": (uptime() - q.since) as i64, "need_gb": q.need_gb.map(round1), "free_gb": q.free_gb.map(round1),
        })).collect::<Vec<_>>(),
        "last_unload": pool.last_unload().map(|u| json!({"models": u.models, "reason": u.reason.code(), "seconds_ago": (uptime() - u.at) as i64})),
        "cooldown_s": pool.cooldown_left().ceil() as i64,
        "requests": s.admission.running(),
        "download": (s.ctx.download)(),
    })
}
