//! アプリの中のエージェントが、API を通さずにモデルを使う

use crate::engine::{GenerationEvent, MAX_PROMPT};
use crate::pool::ModelPool;
use async_trait::async_trait;
use lisorizon_core::agent::{CompletionBody, ModelClient, ModelEvent, ModelStream};
use lisorizon_core::context::TaskKind;
use lisorizon_core::error::Cancelled;
use lisorizon_core::governor::Pacer;
use lisorizon_core::openai::ChatRequest;
use lisorizon_core::scheduling::Priority;
use std::sync::Arc;
use tokio::sync::mpsc;

pub struct LocalModelClient {
    pub pool: Arc<ModelPool>,
    pub pacer: Arc<dyn Fn() -> Arc<dyn Pacer> + Send + Sync>,
    pub priority: Priority,
}

#[async_trait]
impl ModelClient for LocalModelClient {
    async fn context_limit(&self, model: Option<&str>, task: TaskKind) -> u32 {
        let name = model.map(String::from).or_else(|| self.pool.recent());
        match name {
            Some(n) => self.pool.context_limit(&n, task),
            None => MAX_PROMPT,
        }
    }

    fn complete(&self, body: CompletionBody) -> ModelStream {
        let (tx, rx) = mpsc::channel(64);
        let pool = self.pool.clone();
        let pacer = (self.pacer)();
        let priority = self.priority;
        tokio::spawn(async move {
            let run = async {
                let mut request = ChatRequest::from_value(&body.json(false))?;
                let lease = pool.lease(body.model.as_deref(), true, false, None).await?;
                request.context_limit = Some(pool.context_limit(&lease.engine.name, body.task));
                let name = lease.engine.name.clone();
                let mut events = lease.engine.generate(request, pacer, priority, "app");
                let mut finished = false;
                while let Some(e) = events.recv().await {
                    let e = match e? {
                        GenerationEvent::Text(t) => ModelEvent::Text(t),
                        GenerationEvent::Reasoning(t) => ModelEvent::Reasoning(t),
                        GenerationEvent::ToolCalls(c) => ModelEvent::ToolCalls(c),
                        GenerationEvent::Finished { reason, usage, tokens_per_second } => {
                            finished = true;
                            ModelEvent::Finished { model: name.clone(), reason, prompt_tokens: usage.prompt, tokens_per_second }
                        }
                    };
                    if tx.send(Ok(e)).await.is_err() {
                        return Ok(());
                    }
                }
                drop(lease);
                if !finished {
                    return Err(anyhow::Error::from(Cancelled));
                }
                anyhow::Ok(())
            };
            tokio::select! {
                r = run => if let Err(e) = r { let _ = tx.send(Err(e)).await; },
                _ = tx.closed() => {}
            }
        });
        rx
    }
}
