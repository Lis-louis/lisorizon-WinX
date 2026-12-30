//! lisorizon-winX の中心：PC の保護・API の決まり・設定・会話・エージェント

pub mod access;
pub mod agent;
pub mod checkpoint;
pub mod client;
pub mod config;
pub mod context;
pub mod conversation;
pub mod error;
pub mod gguf;
pub mod hooks;
pub mod governor;
pub mod lang;
pub mod library;
pub mod load_queue;
pub mod media;
pub mod memory_guard;
pub mod memory_reclaim;
pub mod model_log;
pub mod openai;
pub mod project;
pub mod protection;
pub mod recommend;
pub mod sandbox;
pub mod schedule;
pub mod scheduling;
pub mod skills;
pub mod textcalls;
pub mod tools;
pub mod training;
pub mod updates;

pub const VERSION: &str = env!("CARGO_PKG_VERSION");
