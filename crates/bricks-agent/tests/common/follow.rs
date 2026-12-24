//! A scripted model follows the handles it is given. `Agent` returns the ids
//! of its sub-agents at once; a model then waits for each of them with
//! `Managent wait` (agent_id), in the order they were started. This
//! module makes that wait for a scripted run: before a request is answered
//! from the script, every started sub-agent whose end is not reported yet is
//! waited for, one `Managent wait` per request. A wait may return earlier
//! (a delivery for the model, such as another sub-agent's report): the
//! sub-agent is then waited for again, until its end is reported.
//!
//! The waits are the harness's own answers, not scripted replies: they never
//! take a reply of the script, and they are answered with the provider's
//! default usage, as any other response of the model would be.

#![allow(dead_code)]

use bricks_agent::control::scripted::{Reply, Script, ScriptedProvider};
use bricks_provider::{CompletionRequest, CompletionStream, ModelInfo, Provider};
use bricks_types::{ContentBlock, MessageContent, ToolResultContent};
use std::collections::HashMap;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

/// The waits asked so far, per sub-agent (shared by every model of one test).
#[derive(Default)]
pub struct Waited(parking_lot::Mutex<HashMap<String, u32>>);

/// The names announced by the tool results of `req` (the handles of `Agent`:
/// lines `- <name> (…)`), in the order they appear.
pub fn started_ids(req: &CompletionRequest) -> Vec<String> {
    let mut ids = Vec::new();
    for m in &req.messages {
        let MessageContent::Blocks(blocks) = &m.content else {
            continue;
        };
        for b in blocks {
            let ContentBlock::ToolResult { content, .. } = b else {
                continue;
            };
            let ToolResultContent::Text(text) = content else {
                continue;
            };
            if !text.contains("sub-agent(s) started") {
                continue;
            }
            for line in text.lines() {
                if let Some(id) = line
                    .strip_prefix("- ")
                    .and_then(|rest| rest.split(' ').next())
                    .filter(|id| !id.is_empty())
                {
                    ids.push(id.to_string());
                }
            }
        }
    }
    ids
}

/// `Managent wait` was removed in Step 4: reports now resume `main`
/// automatically instead of polling/waiting inside a turn.
pub fn next_wait(_req: &CompletionRequest, _waited: &Waited) -> Option<Reply> {
    None
}

/// A provider that waits for started sub-agents while `enabled`, and
/// otherwise answers as `inner` does. Used where the scripted model's
/// children are built by a catalog (the parent and every child).
pub struct FollowHandles {
    pub inner: Box<dyn Provider>,
    pub selection: String,
    pub waited: Arc<Waited>,
    pub enabled: Arc<AtomicBool>,
}

#[async_trait::async_trait]
impl Provider for FollowHandles {
    fn name(&self) -> &str {
        self.inner.name()
    }

    fn context_window(&self, model: &str) -> u64 {
        self.inner.context_window(model)
    }

    fn model_info(&self) -> Option<ModelInfo> {
        self.inner.model_info()
    }

    async fn complete(&self, request: CompletionRequest) -> bricks_types::Result<CompletionStream> {
        if self.enabled.load(Ordering::SeqCst)
            && let Some(reply) = next_wait(&request, &self.waited)
        {
            return ScriptedProvider::new(&self.selection, Script::new(vec![reply]))
                .complete(request)
                .await;
        }
        self.inner.complete(request).await
    }
}
