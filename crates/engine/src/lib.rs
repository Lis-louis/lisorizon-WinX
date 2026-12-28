//! lisorizon-winX のエンジン：llama.cpp でモデルを動かし、OpenAI 互換の API を出す

pub mod embedder;
pub mod engine;
pub mod local;
pub mod media;
pub mod models;
pub mod output;
pub mod pool;
pub mod sensors;
pub mod server;
pub mod template;

pub use engine::{Engine, GenerationEvent, LoadOptions};
pub use models::{ModelInfo, Downloader};
pub use pool::{Lease, LoadedModel, ModelPool, Policy};
