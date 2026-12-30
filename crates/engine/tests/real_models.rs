//! 本物のモデルで確かめる試験。ふだんは動かさない：
//!   LZ_CHAT=会話のモデル.gguf LZ_ADAPTER=adapter.gguf LZ_EMBED=埋め込みのモデル.gguf cargo test -p lisorizon-engine --test real_models -- --ignored --nocapture

use lisorizon_core::governor::NoPacer;
use lisorizon_core::openai::ChatRequest;
use lisorizon_core::scheduling::Priority;
use lisorizon_engine::embedder::Embedders;
use lisorizon_engine::{GenerationEvent, ModelInfo, ModelPool, Policy};
use std::path::PathBuf;
use std::sync::Arc;

fn file(key: &str) -> PathBuf {
    PathBuf::from(std::env::var(key).unwrap_or_else(|_| panic!("set {key}")))
}
fn info(name: &str, path: PathBuf, adapter: Option<PathBuf>) -> ModelInfo {
    let gb = std::fs::metadata(&path).unwrap().len() as f64 / 1_073_741_824.0;
    ModelInfo { name: name.into(), path, mmproj: None, gb, adapter }
}

#[tokio::test]
#[ignore]
async fn a_trained_model_answers_in_its_own_way() {
    let pool = ModelPool::new(Policy::default(), |_| {});
    pool.set_catalog(vec![info("plain", file("LZ_CHAT"), None), info("plain+trained", file("LZ_CHAT"), Some(file("LZ_ADAPTER")))]);
    let mut answers = vec![];
    for name in ["plain", "plain+trained"] {
        let lease = pool.lease(Some(name), true, false, None).await.unwrap();
        let r = ChatRequest::from_json(serde_json::json!({"messages": [{"role": "user", "content": "フランスの首都は？"}], "max_tokens": 60, "temperature": 0, "chat_template_kwargs": {"enable_thinking": false}}).to_string().as_bytes()).unwrap();
        let mut s = lease.engine.generate(r, Arc::new(NoPacer), Priority::High, "test");
        let mut text = String::new();
        while let Some(e) = s.recv().await {
            if let GenerationEvent::Text(t) = e.unwrap() {
                text += &t;
            }
        }
        println!("{name}: {text}");
        answers.push(text);
    }
    assert_ne!(answers[0], answers[1]);
    pool.unload_all().await;
}

#[tokio::test]
#[ignore]
async fn embeddings_put_similar_sentences_close() {
    let e = Embedders::new(ModelPool::new(Policy::default(), |_| {}));
    let m = info("embed", file("LZ_EMBED"), None);
    let texts = ["休暇の申請のしかた", "有給休暇は 3 日前までに申請する", "味噌汁の作り方"].map(String::from).to_vec();
    let (v, used) = e.embed(&m, texts, Priority::High, "test", Arc::new(NoPacer)).await.unwrap();
    let dot = |a: &[f32], b: &[f32]| a.iter().zip(b).map(|(x, y)| x * y).sum::<f32>();
    let (near, far) = (dot(&v[0], &v[1]), dot(&v[0], &v[2]));
    println!("{} numbers, {used} tokens, near {near:.3}, far {far:.3}", v[0].len());
    assert!((dot(&v[0], &v[0]) - 1.0).abs() < 1e-3 && near > far + 0.1);
    e.close().await;
}
