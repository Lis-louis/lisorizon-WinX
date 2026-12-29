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
use futures::{FutureExt, StreamExt};
use lisorizon_core::access::{self, APIKey};
use lisorizon_core::context::TaskKind;
use lisorizon_core::error::APIError;
use lisorizon_core::governor::Pacer;
use lisorizon_core::media::{self, ImageRequest, MediaEvent, MediaKind, VideoJobs, VideoRequest};
use lisorizon_core::openai::{self, out, ChatRequest, FunctionCall};
use lisorizon_core::scheduling::queue::{self, Reason};
use lisorizon_core::scheduling::{Admission, AdmissionTicket};
use base64::Engine as _;
use serde_json::{json, Value};
use std::collections::HashMap;
use std::sync::Arc;
use std::time::{Duration, Instant};
use tokio::sync::{mpsc, oneshot};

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
            // キュー：保護で止まっている間・モデルの順番待ちの間も、断らずに待つ
            let mut waiting = {
                let (s, pool, model) = (s.clone(), pool.clone(), chat.model.clone());
                let auto = caller.auto_load.unwrap_or(auto_load);
                let owner = caller.name.as_ref().map(|_| caller.owner());
                async move {
                    wait_while_paused(&s).await?;
                    pool.lease(model.as_deref(), auto, true, owner.as_deref()).await
                }
                .boxed()
            };
            if !chat.stream {
                let lease = waiting.await?;
                let mut p = prepare(s, &caller, chat, lease)?;
                let (mut text, mut reasoning, mut calls) = (String::new(), String::new(), Vec::<FunctionCall>::new());
                while let Some(e) = p.events.recv().await {
                    match e? {
                        GenerationEvent::Text(t) => text += &t,
                        GenerationEvent::Reasoning(t) => reasoning += &t,
                        GenerationEvent::ToolCalls(c) => calls.extend(c),
                        GenerationEvent::Finished { reason, usage, .. } => {
                            drop(ticket);
                            drop(p.lease);
                            return Ok(json_response(out::completion(&p.id, &p.model, p.created, &text, &reasoning, &reason, usage, &calls)));
                        }
                    }
                }
                return Err(APIError::new(500, "generation failed"));
            }
            // 3 秒で借りられれば、断るものはふつうの返事（HTTP の失敗）で断る。それより待つなら、先にストリームを始めて知らせを流す
            let ready = match tokio::time::timeout(Duration::from_secs(3), &mut waiting).await {
                Ok(lease) => Some(prepare(s, &caller, chat.clone(), lease?)?),
                Err(_) => None,
            };
            let (tx, rx) = mpsc::channel::<Result<Bytes, std::io::Error>>(16);
            let (s, caller) = (s.clone(), caller.clone());
            tokio::spawn(queued_stream(s, caller, chat, ticket, waiting, ready, tx));
            let body = futures::stream::unfold(rx, |mut rx| async move { rx.recv().await.map(|b| (b, rx)) });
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
            pool.load(&name, true, caller.name.as_ref().map(|_| caller.owner()).as_deref()).await?;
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
                Some(n) => pool.unload(&n, lisorizon_core::model_log::UnloadReason::Requested, "").await,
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

/// 返事を作り始めたもの
struct Prepared {
    id: String,
    model: String,
    created: i64,
    include_usage: bool,
    events: crate::engine::GenerationStream,
    lease: crate::pool::Lease,
}

/// 借りたモデルで生成を始める。名前を書かずに頼んだときも、使ってよいモデルか確かめる
fn prepare(s: &Arc<Shared>, caller: &access::Caller, mut chat: ChatRequest, lease: crate::pool::Lease) -> Result<Prepared, APIError> {
    if !caller.may_use(&lease.engine.name) {
        return Err(APIError::new(403, format!("this API key cannot use the model '{}'", lease.engine.name)));
    }
    chat.context_limit = Some(s.ctx.pool.context_limit(&lease.engine.name, chat.task));
    if chat.has_images() && !lease.engine.vision {
        return Err(APIError::new(400, format!("the model '{}' cannot read images", lease.engine.name)));
    }
    let include_usage = chat.include_usage;
    let events = lease.engine.generate(chat, (s.ctx.pacer)(), caller.priority, &caller.owner());
    Ok(Prepared {
        id: format!("chatcmpl-{}", uuid::Uuid::new_v4()),
        model: lease.engine.name.clone(),
        created: chrono::Utc::now().timestamp(),
        include_usage,
        events,
        lease,
    })
}

/// GB を 0.1 までにする
fn tenth(g: f64) -> f64 {
    (g * 10.0).round() / 10.0
}

/// PC の保護で止まっている間は、断らずに待つ（キュー）。待ちすぎたら断る
async fn wait_while_paused(s: &Arc<Shared>) -> Result<(), APIError> {
    let started = Instant::now();
    if let Some((why, _)) = (s.ctx.paused)() {
        s.ctx.pool.log(&format!("wait reason=paused why={why}"));
    }
    while let Some((why, retry)) = (s.ctx.paused)() {
        if started.elapsed().as_secs_f64() > queue::MAX_WAIT {
            return Err(APIError::new(503, why).with_code(APIError::PROTECTION_PAUSED).retry(retry));
        }
        tokio::time::sleep(Duration::from_secs(2)).await;
    }
    Ok(())
}

/// 順番待ちの知らせ（位置と理由）
fn queue_note(s: &Arc<Shared>, model: Option<&str>, started: Instant) -> Bytes {
    let (position, reason) = if (s.ctx.paused)().is_some() {
        (1, Reason::Protection)
    } else {
        s.ctx.pool.queue_position(model).unwrap_or((s.ctx.pool.gate.waiting_count() + 1, Reason::ModelInUse))
    };
    Bytes::from(queue::keep_alive(reason, position, started.elapsed().as_secs_f64()))
}

/// ストリームの頼み：順番を待つ間と、最初の言葉が出るまでの間、10 秒ごとに知らせ（SSE のコメント行）を流して接続を保つ。
/// 相手が切ったら（送れなくなったら）待つのも生成もやめる
async fn queued_stream(
    s: Arc<Shared>,
    caller: access::Caller,
    chat: ChatRequest,
    ticket: AdmissionTicket,
    mut waiting: futures::future::BoxFuture<'static, Result<crate::pool::Lease, APIError>>,
    ready: Option<Prepared>,
    tx: mpsc::Sender<Result<Bytes, std::io::Error>>,
) {
    let _ticket = ticket;
    let started = Instant::now();
    let mut tick = tokio::time::interval(Duration::from_secs(10));
    tick.tick().await;
    let model = chat.model.clone();
    let prepared = match ready {
        Some(p) => Ok(p),
        None => {
            if tx.send(Ok(queue_note(&s, model.as_deref(), started))).await.is_err() {
                return;
            }
            let lease = loop {
                tokio::select! {
                    r = &mut waiting => break r,
                    _ = tick.tick() => {
                        if tx.send(Ok(queue_note(&s, model.as_deref(), started))).await.is_err() {
                            return;
                        }
                    }
                }
            };
            lease.and_then(|l| prepare(&s, &caller, chat, l))
        }
    };
    let p = match prepared {
        Ok(p) => p,
        // 送り始めたあとの失敗は、OpenAI と同じく error の出来事として伝える
        Err(e) => {
            let _ = tx.send(Ok(Bytes::from(out::event(&e.json())))).await;
            let _ = tx.send(Ok(Bytes::from(out::DONE))).await;
            return;
        }
    };
    let first = out::chunk(&p.id, &p.model, p.created, json!({"role": "assistant", "content": ""}), None);
    let mut body = Box::pin(async_stream(first, p.events, p.id, p.model, p.created, p.include_usage, p.lease));
    // 1 つ目（role）はすぐ。2 つ目（最初の言葉）は生成の順番を待つことがあるので、それまで知らせを流す
    let mut sent = 0;
    loop {
        let next = if sent < 2 {
            tokio::select! {
                b = body.next() => b,
                _ = tick.tick() => {
                    if tx.send(Ok(queue_note(&s, None, started))).await.is_err() {
                        return;
                    }
                    continue;
                }
            }
        } else {
            body.next().await
        };
        let Some(b) = next else { return };
        sent += 1;
        if tx.send(b).await.is_err() {
            return;
        }
    }
}

/// Server-Sent Events の流れ。`keep` は終わるまで持っておくもの（順番の札・モデルの借り物）
fn async_stream<K: Send + 'static>(
    first: String,
    events: crate::engine::GenerationStream,
    id: String,
    model: String,
    created: i64,
    include_usage: bool,
    keep: K,
) -> impl futures::Stream<Item = Result<Bytes, std::io::Error>> + Send {
    struct St<K> {
        events: crate::engine::GenerationStream,
        first: Option<String>,
        done: bool,
        _keep: K,
    }
    let st = St { events, first: Some(first), done: false, _keep: keep };
    futures::stream::unfold(st, move |mut st| {
        let (id, model) = (id.clone(), model.clone());
        async move {
            if let Some(f) = st.first.take() {
                return Some((Ok(Bytes::from(f)), st));
            }
            if st.done {
                return None;
            }
            match st.events.recv().await {
                Some(Ok(e)) => {
                    let chunk = match e {
                        GenerationEvent::Text(t) => out::chunk(&id, &model, created, json!({"content": t}), None),
                        GenerationEvent::Reasoning(t) => out::chunk(&id, &model, created, json!({"reasoning_content": t}), None),
                        GenerationEvent::ToolCalls(c) => out::chunk(&id, &model, created, out::tool_calls_delta(&c), None),
                        GenerationEvent::Finished { reason, usage, tokens_per_second } => {
                            let mut s = out::chunk(&id, &model, created, json!({}), Some(&reason));
                            if include_usage {
                                s += &out::usage_chunk(&id, &model, created, usage, Some(tokens_per_second));
                            }
                            s += out::DONE;
                            st.done = true;
                            s
                        }
                    };
                    Some((Ok(Bytes::from(chunk)), st))
                }
                // 送り始めたあとの失敗は、OpenAI と同じく error の出来事として伝える
                Some(Err(e)) => {
                    st.done = true;
                    Some((Ok(Bytes::from(out::event(&e.json()))), st))
                }
                None => None,
            }
        }
    })
    .boxed()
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
        "queue": pool.queued().into_iter().map(|(q, waited)| json!({
            "model": q.model, "reason": q.reason.as_str(), "waited_s": waited as u64, "need_gb": q.need_gb.map(tenth), "free_gb": q.free_gb.map(tenth),
        })).collect::<Vec<_>>(),
        "last_unload": pool.last_unload().map(|u| json!({"models": u.models, "reason": u.reason.as_str(), "seconds_ago": (lisorizon_core::governor::uptime() - u.at) as u64})),
        "cooldown_s": pool.cooldown_left().ceil() as u64,
        "requests": s.admission.running(),
        "download": (s.ctx.download)(),
    })
}
