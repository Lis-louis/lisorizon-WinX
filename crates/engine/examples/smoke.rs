//! 実際のモデルで確かめる：cargo run -p lisorizon-engine --example smoke --release [-- <モデルのフォルダ>]
//! 会話・道具の呼び出し・画像を順に試す

use lisorizon_core::governor::NoPacer;
use lisorizon_core::openai::ChatRequest;
use lisorizon_core::scheduling::{Priority, PriorityGate};
use lisorizon_engine::{models, Engine, GenerationEvent, LoadOptions};
use serde_json::json;
use std::sync::atomic::AtomicBool;
use std::sync::Arc;
use std::time::Instant;

async fn ask(engine: &Engine, body: serde_json::Value) -> (String, String, Vec<lisorizon_core::openai::FunctionCall>) {
    let req = ChatRequest::from_value(&body).expect("request");
    let mut rx = engine.generate(req, Arc::new(NoPacer), Priority::Normal, "smoke");
    let (mut text, mut thought, mut calls) = (String::new(), String::new(), vec![]);
    while let Some(e) = rx.recv().await {
        match e.expect("generation") {
            GenerationEvent::Text(t) => text += &t,
            GenerationEvent::Reasoning(t) => thought += &t,
            GenerationEvent::ToolCalls(c) => calls.extend(c),
            GenerationEvent::Finished { reason, usage, tokens_per_second } => {
                println!("  [{reason}] prompt {} / output {} tokens, {tokens_per_second:.1} tok/s", usage.prompt, usage.completion)
            }
        }
    }
    (text, thought, calls)
}

#[tokio::main]
async fn main() {
    let folder = std::env::args().nth(1).map(Into::into).unwrap_or_else(lisorizon_core::config::paths::default_models);
    let found = models::scan(&folder);
    let m = found.iter().find(|m| m.name.to_lowercase().contains("gemma")).or(found.first()).expect("no model found");
    println!("model: {} ({:.2} GB) mmproj: {:?}", m.name, m.gb, m.mmproj);
    println!("gpu available: {}", lisorizon_engine::engine::gpu_available());
    let t = Instant::now();
    let opts = LoadOptions { name: m.name.clone(), path: m.path.clone(), mmproj: m.mmproj.clone(), adapter: None, gpu: true, n_ctx: 8192 };
    let engine = Engine::load(opts, PriorityGate::new(), Arc::new(AtomicBool::new(false))).await.expect("load");
    println!("loaded in {:.1}s, vision: {}", t.elapsed().as_secs_f64(), engine.vision);

    println!("\n1) chat");
    let (text, _, _) = ask(&engine, json!({"messages": [{"role": "user", "content": "日本の首都はどこですか？一言で答えてください。"}], "temperature": 0, "max_tokens": 64})).await;
    println!("  → {text:?}");

    println!("\n2) tool call");
    let tools = json!([{"type": "function", "function": {"name": "calculate", "description": "Calculate a math expression.", "parameters": {"type": "object", "properties": {"expression": {"type": "string", "description": "The expression"}}, "required": ["expression"]}}}]);
    let first = json!({"messages": [{"role": "user", "content": "What is 1234 * 5678? Use the calculate tool."}], "tools": tools, "temperature": 0, "max_tokens": 256});
    let (text, _, calls) = ask(&engine, first).await;
    println!("  → text {text:?} calls {calls:?}");
    if let Some(c) = calls.first() {
        let follow = json!({"messages": [
            {"role": "user", "content": "What is 1234 * 5678? Use the calculate tool."},
            {"role": "assistant", "content": "", "tool_calls": [c.json()]},
            {"role": "tool", "tool_call_id": c.id, "content": "7006652"}
        ], "tools": tools, "temperature": 0, "max_tokens": 128});
        let (text, _, _) = ask(&engine, follow).await;
        println!("  → after tool: {text:?}");
    }

    println!("\n3) thinking");
    let (text, thought, _) = ask(&engine, json!({"messages": [{"role": "user", "content": "Is 91 a prime number? Answer yes or no."}], "temperature": 0, "max_tokens": 1024, "chat_template_kwargs": {"enable_thinking": true}})).await;
    println!("  → thought {} chars, answer {text:?}", thought.chars().count());

    if engine.vision {
        println!("\n4) image");
        let png = std::fs::read(concat!(env!("CARGO_MANIFEST_DIR"), "/../../assets/app-icon.png")).unwrap();
        use base64::Engine as _;
        let url = format!("data:image/png;base64,{}", base64::engine::general_purpose::STANDARD.encode(png));
        let (text, _, _) = ask(&engine, json!({"messages": [{"role": "user", "content": [{"type": "text", "text": "Describe this image in one sentence."}, {"type": "image_url", "image_url": {"url": url}}]}], "temperature": 0, "max_tokens": 96})).await;
        println!("  → {text:?}");
    }
    engine.close().await;
    println!("\nclosed");
}
