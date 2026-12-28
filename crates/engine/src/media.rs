//! 画像・動画を作る。補助プログラム（lisorizon-media）を 1 回の仕事ごとに起動し、終われば閉じる（メモリが確実に戻る）

use crate::pool::ModelPool;
use futures::StreamExt;
use lisorizon_core::config::paths;
use lisorizon_core::error::APIError;
use lisorizon_core::governor::Pacer;
use lisorizon_core::media::{ImageRequest, MediaEvent, MediaFile, MediaKind, MediaModel, Style, VideoRequest};
use lisorizon_core::scheduling::Priority;
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};

pub type Tell = Arc<dyn Fn(MediaEvent) + Send + Sync>;

/// これだけの間、知らせが 1 つも来なければ、固まったとみなして終わらせる
const STALL: Duration = Duration::from_secs(900);
/// PC の空きがこれより減ったら、作るのをやめる（GB）
const FLOOR_GB: f64 = 0.7;

fn fail(m: impl Into<String>) -> APIError {
    APIError::new(500, m)
}

/// アプリの隣に入れてある補助プログラム
pub fn bundled_helper() -> Option<PathBuf> {
    let dir = std::env::current_exe().ok()?.parent()?.to_path_buf();
    let name = if cfg!(windows) { "lisorizon-media.exe" } else { "lisorizon-media" };
    [dir.join("media").join(name), dir.join(name)].into_iter().find(|p| p.is_file())
}

#[derive(Clone, Debug, PartialEq)]
pub struct Made {
    pub path: PathBuf,
    pub seed: i64,
}

/// 手放されたら（取り消し・失敗）、休んでいる途中でもすぐ戻るようにする
struct Stop(Arc<AtomicBool>);
impl Drop for Stop {
    fn drop(&mut self) {
        self.0.store(true, Ordering::SeqCst);
    }
}

/// 補助プログラムを 1 回動かす。この仕事を手放す（取り消す）と、すぐに終了させる
pub async fn run(helper: &Path, job: &Value, limit_gb: f64, available: Arc<dyn Fn() -> Option<f64> + Send + Sync>, pacer: Arc<dyn Pacer>, tell: Tell) -> Result<Vec<Made>, APIError> {
    let mut cmd = tokio::process::Command::new(helper);
    cmd.stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped()).kill_on_drop(true);
    #[cfg(windows)]
    cmd.creation_flags(0x0800_0000); // 黒い窓を出さない（CREATE_NO_WINDOW）
    let mut child = cmd.spawn().map_err(|e| fail(format!("could not start the helper: {e}")))?;
    let pid = child.id().unwrap_or(0);
    let mut stdin = child.stdin.take().unwrap();
    let mut lines = BufReader::new(child.stdout.take().unwrap()).lines();
    // 記録は読み捨てる（溜まると相手が止まるので）。失敗の手がかりに最後だけ残す
    let mut err = child.stderr.take().unwrap();
    let log = tokio::spawn(async move {
        let (mut tail, mut buf) = (Vec::new(), [0u8; 4096]);
        while let Ok(n @ 1..) = err.read(&mut buf).await {
            tail.extend_from_slice(&buf[..n]);
            let extra = tail.len().saturating_sub(2000);
            tail.drain(..extra);
        }
        String::from_utf8_lossy(&tail).into_owned()
    });
    stdin.write_all(format!("{job}\n").as_bytes()).await.map_err(|e| fail(e.to_string()))?;

    let cancelled = Arc::new(AtomicBool::new(false));
    let _stop = Stop(cancelled.clone());
    let (mut made, mut done, mut worked, mut heard) = (vec![], false, Instant::now(), Instant::now());
    // 1 回の計算の途中で増えることもあるので、いつも見張る
    let mut watch = tokio::time::interval(Duration::from_millis(300));
    let failure = loop {
        tokio::select! {
            line = lines.next_line() => {
                let Ok(Some(line)) = line else { break None };
                heard = Instant::now();
                match MediaEvent::parse(&line) {
                    Some(MediaEvent::Wait) => {
                        let (p, c, w) = (pacer.clone(), cancelled.clone(), worked.elapsed().as_secs_f64());
                        let _ = tokio::task::spawn_blocking(move || p.rest(w, &|| c.load(Ordering::SeqCst))).await;
                        (worked, heard) = (Instant::now(), Instant::now());
                        if stdin.write_all(b"go\n").await.is_err() {
                            break None;
                        }
                    }
                    Some(MediaEvent::Saved { path, seed }) => made.push(Made { path, seed }),
                    Some(MediaEvent::Done) => {
                        done = true;
                        break None;
                    }
                    Some(MediaEvent::Failed(m)) => break Some(fail(m)),
                    Some(e) => tell(e),
                    None => {}
                }
            }
            _ = watch.tick() => {
                if lisorizon_procs::committed_gb(pid).is_some_and(|g| g > limit_gb) || available().is_some_and(|g| g < FLOOR_GB) {
                    break Some(APIError::new(503, "stopped to protect this PC: it needed more memory than expected").with_code(APIError::MEMORY_LOW));
                }
                if heard.elapsed() > STALL {
                    break Some(fail("the helper stopped responding"));
                }
            }
        }
    };
    if done {
        // ふつうは自分で終わる。終わらなければ閉じる
        let _ = tokio::time::timeout(Duration::from_secs(5), child.wait()).await;
    }
    let _ = child.kill().await;
    if done && !made.is_empty() {
        return Ok(made);
    }
    for m in &made {
        let _ = std::fs::remove_file(&m.path);
    }
    let tail = tokio::time::timeout(Duration::from_secs(1), log).await.ok().and_then(Result::ok).unwrap_or_default();
    Err(failure.unwrap_or_else(|| {
        let last = tail.lines().rev().find(|l| !l.trim().is_empty()).unwrap_or("").to_string();
        fail(format!("the helper ended unexpectedly {last}").trim_end().to_string())
    }))
}

/// 会話の学習（lisorizon-train）を 1 回動かす。やり取り・見張り・順番待ちは、画像・動画と同じ
pub async fn train(pool: &Arc<ModelPool>, helper: &Path, job: &Value, need_gb: f64, o: &Order) -> Result<(), APIError> {
    let _lease = pool.lease_media(need_gb, o.from_app, o.priority, &o.owner).await?;
    run(helper, job, need_gb * 1.3 + 1.0, pool.policy().available, o.pacer.clone(), o.tell.clone()).await.map(|_| ())
}

/// 画像・動画を作るところ。画面・API・会話の道具が、同じものを使う
pub struct MediaMaker {
    pub pool: Arc<ModelPool>,
    pub helper: Option<PathBuf>,
    /// モデルのフォルダ
    pub models: Arc<dyn Fn() -> PathBuf + Send + Sync>,
}

/// どのように頼まれたか
#[derive(Clone)]
pub struct Order {
    pub priority: Priority,
    pub owner: String,
    pub from_app: bool,
    pub pacer: Arc<dyn Pacer>,
    pub tell: Tell,
}

/// 元の画像を、作る間だけ置くファイル
struct Source(PathBuf);
impl Source {
    fn keep(data: &Option<Vec<u8>>) -> Result<Option<Self>, APIError> {
        let Some(d) = data else { return Ok(None) };
        let p = std::env::temp_dir().join(format!("lisorizon-source-{}", uuid::Uuid::new_v4().simple()));
        paths::write_private(d, &p).map_err(|e| fail(e.to_string()))?;
        Ok(Some(Source(p)))
    }
}
impl Drop for Source {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
    }
}

/// できあがるまでに手放されたら、途中のファイルを消す
struct Partial(Vec<PathBuf>);
impl Drop for Partial {
    fn drop(&mut self) {
        for p in &self.0 {
            let _ = std::fs::remove_file(p);
        }
    }
}

impl MediaMaker {
    /// 使えるモデル（部品がそろっているもの）
    pub fn installed(&self) -> Vec<&'static MediaModel> {
        let d = (self.models)();
        lisorizon_core::media::MODELS.iter().filter(|m| self.helper.is_some() && m.is_installed(&d)).collect()
    }
    pub fn pick(&self, kind: MediaKind, name: Option<&str>) -> Result<&'static MediaModel, APIError> {
        let what = if kind == MediaKind::Image { "image" } else { "video" };
        match name {
            None => self.installed().into_iter().find(|m| m.kind == kind).ok_or_else(|| APIError::new(404, format!("no {what} model is on this PC"))),
            Some(n) => {
                let m = self.installed().into_iter().find(|m| m.id == n);
                let m = match m {
                    Some(m) => m,
                    None if self.pool.models().iter().any(|m| m.name == n) => return Err(APIError::new(400, format!("the model '{n}' does not make {what}s"))),
                    None => return Err(APIError::new(404, format!("model '{n}' was not found"))),
                };
                if m.kind == kind { Ok(m) } else { Err(APIError::new(400, format!("the model '{n}' does not make {what}s"))) }
            }
        }
    }

    async fn work(&self, m: &MediaModel, job: Value, o: &Order) -> Result<Vec<Made>, APIError> {
        let helper = self.helper.as_ref().ok_or_else(|| fail("the image helper is missing from this app"))?;
        let _lease = self.pool.lease_media(m.memory_gb, o.from_app, o.priority, &o.owner).await?;
        run(helper, &job, m.limit_gb(), self.pool.policy().available, o.pacer.clone(), o.tell.clone()).await
    }
    fn seed(s: Option<i64>) -> i64 {
        s.unwrap_or_else(|| rand::random::<u32>() as i64 & i32::MAX as i64)
    }

    pub async fn image(&self, m: &MediaModel, r: &ImageRequest, folder: &Path, name: &str, o: &Order) -> Result<Vec<Made>, APIError> {
        std::fs::create_dir_all(folder).map_err(|e| fail(e.to_string()))?;
        let source = Source::keep(&r.source)?;
        let style = match &r.style {
            None => None,
            Some(n) => Some(Style::all(&paths::styles()).into_iter().find(|s| s.name == *n && s.model == m.id).ok_or_else(|| APIError::new(404, format!("style '{n}' was not found")))?),
        };
        let mut partial = Partial(if r.count > 1 { (1..=r.count).map(|i| folder.join(format!("{name}-{i}.png"))).collect() } else { vec![folder.join(format!("{name}.png"))] });
        let made = self.work(m, m.image_job(&(self.models)(), r, Self::seed(r.seed), folder, name, source.as_ref().map(|s| s.0.as_path()), style.as_ref()), o).await?;
        partial.0.clear();
        Ok(made)
    }

    pub async fn video(&self, m: &MediaModel, r: &VideoRequest, folder: &Path, name: &str, o: &Order) -> Result<Made, APIError> {
        std::fs::create_dir_all(folder).map_err(|e| fail(e.to_string()))?;
        let source = Source::keep(&r.source)?;
        let (raw, out) = (folder.join(format!("{name}.rgb")), folder.join(format!("{name}.mp4")));
        let _raw = Partial(vec![raw.clone()]);
        let mut partial = Partial(vec![out.clone()]);
        let made = self.work(m, m.video_job(&(self.models)(), r, Self::seed(r.seed), folder, name, source.as_ref().map(|s| s.0.as_path())), o).await?;
        let (w, h, to) = (r.width as usize, r.height as usize, out.clone());
        tokio::task::spawn_blocking(move || movie::write(&raw, w, h, VideoRequest::FPS, &to)).await.map_err(|e| fail(e.to_string()))?.map_err(|e| fail(format!("could not save the video: {e}")))?;
        partial.0.clear();
        Ok(Made { path: out, seed: made[0].seed })
    }
}

// MARK: 部品を取る

/// 部品を取る。止まっても続きから取り、最後に中身を照合してから使える名前にする
pub async fn fetch(client: &reqwest::Client, m: &MediaModel, models: &Path, cancel: &AtomicBool, progress: &(dyn Fn(f64) + Send + Sync)) -> Result<(), String> {
    let dir = m.directory(models);
    tokio::fs::create_dir_all(&dir).await.map_err(|e| e.to_string())?;
    let mut before = 0;
    for f in m.files {
        let to = dir.join(f.name());
        if std::fs::metadata(&to).map(|x| x.len() == f.bytes).unwrap_or(false) {
            before += f.bytes;
            continue;
        }
        let part = dir.join(format!("{}.part", f.name()));
        let mut tries = 0;
        loop {
            let had = std::fs::metadata(&part).map(|x| x.len()).unwrap_or(0);
            match fetch_part(client, f, &part, cancel, &|got| progress((before + got) as f64 / m.bytes() as f64)).await {
                Ok(()) => break,
                Err(_) if cancel.load(Ordering::SeqCst) => return Err("cancelled".into()),
                Err(e) => {
                    // 少しでも進んでいれば数え直す（長いダウンロードで、たまに切れるのは普通のこと）
                    let now = std::fs::metadata(&part).map(|x| x.len()).unwrap_or(0);
                    tries = if now > had { 1 } else { tries + 1 };
                    if tries >= 5 {
                        return Err(e);
                    }
                    tokio::time::sleep(Duration::from_secs(tries * 2)).await;
                }
            }
        }
        let p = part.clone();
        let sum = tokio::task::spawn_blocking(move || digest(&p)).await.map_err(|e| e.to_string())?.map_err(|e| e.to_string())?;
        if sum != f.sha256 {
            let _ = std::fs::remove_file(&part);
            return Err(format!("the downloaded file {} did not match its checksum", f.name()));
        }
        let _ = std::fs::remove_file(&to);
        std::fs::rename(&part, &to).map_err(|e| e.to_string())?;
        before += f.bytes;
    }
    Ok(())
}

async fn fetch_part(client: &reqwest::Client, f: &MediaFile, part: &Path, cancel: &AtomicBool, progress: &(dyn Fn(u64) + Send + Sync)) -> Result<(), String> {
    let mut have = std::fs::metadata(part).map(|x| x.len()).unwrap_or(0);
    if have > f.bytes {
        std::fs::remove_file(part).map_err(|e| e.to_string())?;
        have = 0;
    }
    if have == f.bytes {
        return Ok(());
    }
    let mut req = client.get(f.url);
    if have > 0 {
        req = req.header("Range", format!("bytes={have}-"));
    }
    let resp = req.send().await.map_err(|e| e.to_string())?;
    match resp.status().as_u16() {
        206 => {}
        200 => have = 0, // 続きから取れない：はじめから
        s => return Err(format!("the download server answered {s}")),
    }
    let mut file = tokio::fs::OpenOptions::new().create(true).write(true).append(have > 0).truncate(have == 0).open(part).await.map_err(|e| e.to_string())?;
    let mut stream = resp.bytes_stream();
    while have < f.bytes {
        let chunk = tokio::time::timeout(Duration::from_secs(60), stream.next()).await.map_err(|_| "the download stalled".to_string())?;
        let Some(chunk) = chunk else { break };
        if cancel.load(Ordering::SeqCst) {
            return Err("cancelled".into());
        }
        let chunk = chunk.map_err(|e| e.to_string())?;
        have += chunk.len() as u64;
        if have > f.bytes {
            return Err("the downloaded file is larger than expected".into());
        }
        file.write_all(&chunk).await.map_err(|e| e.to_string())?;
        progress(have);
    }
    file.flush().await.map_err(|e| e.to_string())?;
    if have == f.bytes { Ok(()) } else { Err("the download was cut off".into()) }
}

fn digest(p: &Path) -> std::io::Result<String> {
    let (mut f, mut h) = (std::fs::File::open(p)?, Sha256::new());
    std::io::copy(&mut f, &mut h)?;
    Ok(h.finalize().iter().map(|b| format!("{b:02x}")).collect())
}

// MARK: MP4 にする

pub mod movie {
    use std::io::{Read, Write};
    use std::path::Path;

    /// RGB のコマを NV12（BT.709・16〜235）にする。H.264 の部品が、そのまま受け取れる形
    pub fn nv12(rgb: &[u8], w: usize, h: usize) -> Vec<u8> {
        let mut out = vec![0u8; w * h * 3 / 2];
        let (luma, chroma) = out.split_at_mut(w * h);
        let at = |x: usize, y: usize| {
            let i = (y * w + x) * 3;
            (rgb[i] as f32, rgb[i + 1] as f32, rgb[i + 2] as f32)
        };
        for y in 0..h {
            for x in 0..w {
                let (r, g, b) = at(x, y);
                luma[y * w + x] = (16.0 + (0.2126 * r + 0.7152 * g + 0.0722 * b) * 219.0 / 255.0).round() as u8;
            }
        }
        for y in (0..h).step_by(2) {
            for x in (0..w).step_by(2) {
                let (mut r, mut g, mut b) = (0.0, 0.0, 0.0);
                for (dx, dy) in [(0, 0), (1, 0), (0, 1), (1, 1)] {
                    let p = at(x + dx, y + dy);
                    (r, g, b) = (r + p.0 / 4.0, g + p.1 / 4.0, b + p.2 / 4.0);
                }
                let l = 0.2126 * r + 0.7152 * g + 0.0722 * b;
                let i = y / 2 * w + x;
                chroma[i] = (128.0 + (b - l) / 1.8556 * 224.0 / 255.0).round() as u8;
                chroma[i + 1] = (128.0 + (r - l) / 1.5748 * 224.0 / 255.0).round() as u8;
            }
        }
        out
    }

    /// 「AI で作った」印（XMP の DigitalSourceType）。MP4 の終わりに足す箱
    pub fn mark() -> Vec<u8> {
        let xmp = "<x:xmpmeta xmlns:x=\"adobe:ns:meta/\"><rdf:RDF xmlns:rdf=\"http://www.w3.org/1999/02/22-rdf-syntax-ns#\">\
                   <rdf:Description rdf:about=\"\" xmlns:Iptc4xmpExt=\"http://iptc.org/std/Iptc4xmpExt/2008-02-29/\" \
                   Iptc4xmpExt:DigitalSourceType=\"http://cv.iptc.org/newscodes/digitalsourcetype/trainedAlgorithmicMedia\"/>\
                   </rdf:RDF></x:xmpmeta>";
        let mut b = ((24 + xmp.len()) as u32).to_be_bytes().to_vec();
        b.extend_from_slice(b"uuid");
        b.extend_from_slice(&[0xBE, 0x7A, 0xCF, 0xCB, 0x97, 0xA9, 0x42, 0xE8, 0x9C, 0x71, 0x99, 0x94, 0x91, 0xE3, 0xAF, 0xAC]);
        b.extend_from_slice(xmp.as_bytes());
        b
    }

    /// 並んだ RGB のコマを MP4（H.264）にする
    pub fn write(raw: &Path, w: usize, h: usize, fps: u32, to: &Path) -> anyhow::Result<()> {
        let mut f = std::fs::File::open(raw)?;
        let size = w * h * 3;
        let total = f.metadata()?.len() as usize;
        anyhow::ensure!(total > 0 && total % size == 0, "unexpected size of the frames");
        let mut buf = vec![0u8; size];
        encode(w as u32, h as u32, fps, total / size, to, &mut || {
            f.read_exact(&mut buf)?;
            Ok(nv12(&buf, w, h))
        })?;
        std::fs::OpenOptions::new().append(true).open(to)?.write_all(&mark())?;
        Ok(())
    }

    #[cfg(not(windows))]
    fn encode(_w: u32, _h: u32, _fps: u32, _count: usize, _to: &Path, _next: &mut dyn FnMut() -> anyhow::Result<Vec<u8>>) -> anyhow::Result<()> {
        anyhow::bail!("videos can be saved only on Windows")
    }

    /// Windows に入っている部品（Media Foundation）で書く
    #[cfg(windows)]
    fn encode(w: u32, h: u32, fps: u32, count: usize, to: &Path, next: &mut dyn FnMut() -> anyhow::Result<Vec<u8>>) -> anyhow::Result<()> {
        use windows::core::HSTRING;
        use windows::Win32::Media::MediaFoundation::*;
        use windows::Win32::System::Com::{CoInitializeEx, CoUninitialize, COINIT_MULTITHREADED};
        struct Session(bool);
        impl Drop for Session {
            fn drop(&mut self) {
                unsafe {
                    let _ = MFShutdown();
                    if self.0 {
                        CoUninitialize();
                    }
                }
            }
        }
        let pair = |a: u32, b: u32| (a as u64) << 32 | b as u64;
        unsafe {
            let com = CoInitializeEx(None, COINIT_MULTITHREADED).is_ok();
            if let Err(e) = MFStartup(MF_VERSION, MFSTARTUP_FULL) {
                if com {
                    CoUninitialize();
                }
                return Err(e.into());
            }
            let _session = Session(com);
            let kind = |sub: &windows::core::GUID| -> windows::core::Result<IMFMediaType> {
                let t = MFCreateMediaType()?;
                t.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Video)?;
                t.SetGUID(&MF_MT_SUBTYPE, sub)?;
                t.SetUINT32(&MF_MT_INTERLACE_MODE, MFVideoInterlace_Progressive.0 as u32)?;
                t.SetUINT64(&MF_MT_FRAME_SIZE, pair(w, h))?;
                t.SetUINT64(&MF_MT_FRAME_RATE, pair(fps, 1))?;
                t.SetUINT64(&MF_MT_PIXEL_ASPECT_RATIO, pair(1, 1))?;
                t.SetUINT32(&MF_MT_YUV_MATRIX, MFVideoTransferMatrix_BT709.0 as u32)?;
                t.SetUINT32(&MF_MT_VIDEO_PRIMARIES, MFVideoPrimaries_BT709.0 as u32)?;
                t.SetUINT32(&MF_MT_TRANSFER_FUNCTION, MFVideoTransFunc_709.0 as u32)?;
                t.SetUINT32(&MF_MT_VIDEO_NOMINAL_RANGE, MFNominalRange_16_235.0 as u32)?;
                Ok(t)
            };
            let writer = MFCreateSinkWriterFromURL(&HSTRING::from(to.as_os_str()), None, None)?;
            let out = kind(&MFVideoFormat_H264)?;
            out.SetUINT32(&MF_MT_AVG_BITRATE, w * h * fps / 5)?;
            let stream = writer.AddStream(&out)?;
            writer.SetInputMediaType(stream, &kind(&MFVideoFormat_NV12)?, None)?;
            writer.BeginWriting()?;
            let ticks = |i: usize| i as i64 * 10_000_000 / fps as i64;
            for i in 0..count {
                let frame = next()?;
                let buffer = MFCreateMemoryBuffer(frame.len() as u32)?;
                let mut p = std::ptr::null_mut();
                buffer.Lock(&mut p, None, None)?;
                std::ptr::copy_nonoverlapping(frame.as_ptr(), p, frame.len());
                buffer.Unlock()?;
                buffer.SetCurrentLength(frame.len() as u32)?;
                let sample = MFCreateSample()?;
                sample.AddBuffer(&buffer)?;
                sample.SetSampleTime(ticks(i))?;
                sample.SetSampleDuration(ticks(i + 1) - ticks(i))?;
                writer.WriteSample(stream, &sample)?;
            }
            writer.Finalize()?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use lisorizon_core::governor::NoPacer;

    #[test]
    fn colors_become_nv12() {
        let px = |c: [u8; 3]| movie::nv12(&c.repeat(4), 2, 2);
        assert_eq!(px([0, 0, 0]), vec![16, 16, 16, 16, 128, 128]);
        assert_eq!(px([255, 255, 255]), vec![235, 235, 235, 235, 128, 128]);
        let red = px([255, 0, 0]);
        assert!(red[5] == 240 && red[4] < 128, "{red:?}");
        assert_eq!(px([0, 0, 255])[4], 240);
        let m = movie::mark();
        assert_eq!(u32::from_be_bytes(m[..4].try_into().unwrap()) as usize, m.len());
    }

    #[cfg(windows)]
    #[test]
    fn writes_an_mp4() {
        let d = tempfile::tempdir().unwrap();
        let (raw, to) = (d.path().join("a.rgb"), d.path().join("動画.mp4"));
        std::fs::write(&raw, vec![90u8; 832 * 480 * 3 * 25]).unwrap();
        movie::write(&raw, 832, 480, 24, &to).unwrap();
        let b = std::fs::read(&to).unwrap();
        assert!(b.len() > 1000 && &b[4..8] == b"ftyp" && b.ends_with(b"</x:xmpmeta>"));
    }

    #[cfg(unix)]
    fn fake(dir: &Path, script: &str) -> PathBuf {
        use std::os::unix::fs::PermissionsExt;
        let p = dir.join("helper.sh");
        std::fs::write(&p, format!("#!/bin/sh\nread job\n{script}\n")).unwrap();
        std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o755)).unwrap();
        p
    }
    #[cfg(unix)]
    async fn go(helper: &Path) -> Result<Vec<Made>, APIError> {
        run(helper, &serde_json::json!({"a": 1}), 8.0, Arc::new(|| None), Arc::new(NoPacer), Arc::new(|_| {})).await
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn talks_to_the_helper() {
        let d = tempfile::tempdir().unwrap();
        let png = d.path().join("a.png");
        let ok = fake(d.path(), &format!(r#"echo '{{"event":"wait"}}'; read g; [ "$g" = go ] || exit 1; echo x > '{0}'; echo '{{"event":"saved","path":"{0}","seed":7}}'; echo '{{"event":"done"}}'"#, png.display()));
        assert_eq!(go(&ok).await.unwrap(), vec![Made { path: png.clone(), seed: 7 }]);
        // 途中で終わったら、できた分も消して失敗にする
        let cut = fake(d.path(), &format!(r#"echo '{{"event":"saved","path":"{}","seed":7}}'; echo boom >&2; exit 1"#, png.display()));
        assert!(go(&cut).await.unwrap_err().message.contains("boom"));
        assert!(!png.exists());
        let bad = fake(d.path(), r#"echo '{"event":"error","message":"no model"}'; sleep 30"#);
        assert_eq!(go(&bad).await.unwrap_err().message, "no model");
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn dropping_the_work_stops_the_helper() {
        let d = tempfile::tempdir().unwrap();
        let beat = d.path().join("beat");
        let h = fake(d.path(), &format!("while true; do echo x >> '{}'; sleep 0.05; done", beat.display()));
        assert!(tokio::time::timeout(Duration::from_millis(500), go(&h)).await.is_err());
        tokio::time::sleep(Duration::from_millis(200)).await;
        let a = std::fs::metadata(&beat).unwrap().len();
        tokio::time::sleep(Duration::from_millis(300)).await;
        assert_eq!(a, std::fs::metadata(&beat).unwrap().len());
    }
}
