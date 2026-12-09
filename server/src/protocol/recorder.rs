//! Records protocol requests, responses, usage, and timing without blocking the live stream.
use std::{
    sync::{
        atomic::{AtomicBool, AtomicI64, AtomicU64, Ordering},
        Arc,
    },
    time::Instant,
};

use tokio::sync::{mpsc, oneshot};

use crate::{
    model::{NewLlmCall, Usage},
    store::{BufferedLlmChunk, Store},
    Result,
};

use super::{is_valid_response_event, FinishReason, ModelEvent};

pub(crate) fn recorded_headers(
    headers: &reqwest::header::HeaderMap,
    defaults: &[(&str, &str)],
) -> serde_json::Value {
    let mut output = serde_json::Map::new();
    for (name, value) in defaults {
        output.insert((*name).into(), (*value).into());
    }
    for (name, value) in headers {
        if crate::model::is_sensitive_header(name.as_str()) {
            continue;
        }
        if let Ok(value) = value.to_str() {
            output.insert(name.as_str().into(), value.into());
        }
    }
    serde_json::Value::Object(output)
}

#[derive(Clone)]
pub struct CallRecorder {
    inner: Arc<Inner>,
}

pub(crate) struct CancelOnDrop {
    recorder: CallRecorder,
}

impl Drop for CancelOnDrop {
    fn drop(&mut self) {
        if self.recorder.is_finished() {
            return;
        }
        let recorder = self.recorder.clone();
        let Ok(runtime) = tokio::runtime::Handle::try_current() else {
            tracing::warn!(
                call_id = recorder.call_id(),
                "unfinished LLM call dropped outside Tokio runtime"
            );
            return;
        };
        runtime.spawn(async move {
            if let Err(error) = recorder.cancelled().await {
                tracing::warn!(call_id = recorder.call_id(), %error, "failed to mark dropped LLM call cancelled");
            }
        });
    }
}

struct Inner {
    call_id: String,
    detailed: bool,
    started: Instant,
    next_chunk: AtomicI64,
    first_text_recorded: AtomicBool,
    first_valid_response_recorded: AtomicBool,
    /// BPE estimate of generated output so far (text + thinking + tool arguments);
    /// persisted on chunk flushes so running calls can show an estimated count.
    estimated_output_tokens: AtomicU64,
    finished: AtomicBool,
    tx: mpsc::UnboundedSender<RecorderOp>,
}

enum RecorderOp {
    Request {
        headers: serde_json::Value,
        body: serde_json::Value,
    },
    RequestBytes(i64),
    ResponseHeaders {
        elapsed_ms: i64,
        status: u16,
    },
    Chunk(BufferedLlmChunk),
    FirstValidResponse(i64),
    FirstText(i64),
    Usage(Usage),
    Finish {
        status: String,
        reason: Option<String>,
        elapsed_ms: i64,
        error_kind: Option<String>,
        error_message: Option<String>,
        done: oneshot::Sender<Result<()>>,
    },
}

const MAX_BUFFERED_CHUNKS: usize = 32;
const MAX_BUFFERED_BYTES: usize = 256 * 1024;
const MAX_BUFFER_AGE: std::time::Duration = std::time::Duration::from_millis(50);

impl CallRecorder {
    pub async fn start(store: Store, mut call: NewLlmCall) -> Result<Self> {
        call.detailed = store.detailed_logging().await?;
        store.start_llm_call(&call).await?;
        let (tx, rx) = mpsc::unbounded_channel();
        let inner = Arc::new(Inner {
            call_id: call.call_id.clone(),
            detailed: call.detailed,
            started: Instant::now(),
            next_chunk: AtomicI64::new(0),
            first_text_recorded: AtomicBool::new(false),
            first_valid_response_recorded: AtomicBool::new(false),
            estimated_output_tokens: AtomicU64::new(0),
            finished: AtomicBool::new(false),
            tx,
        });
        tokio::spawn(run_writer(store, inner.clone(), rx));
        Ok(Self { inner })
    }

    pub fn detailed(&self) -> bool {
        self.inner.detailed
    }

    pub fn is_finished(&self) -> bool {
        self.inner.finished.load(Ordering::Acquire)
    }

    pub(crate) fn cancel_on_drop(&self) -> CancelOnDrop {
        CancelOnDrop {
            recorder: self.clone(),
        }
    }

    pub async fn request(
        &self,
        headers: serde_json::Value,
        body: &serde_json::Value,
    ) -> Result<()> {
        let _ = self.inner.tx.send(RecorderOp::Request {
            headers,
            body: body.clone(),
        });
        Ok(())
    }

    pub async fn request_bytes(&self, byte_count: usize) -> Result<()> {
        let _ = self.inner.tx.send(RecorderOp::RequestBytes(
            byte_count.min(i64::MAX as usize) as i64
        ));
        Ok(())
    }

    pub async fn response_headers(&self, status: u16) -> Result<()> {
        let _ = self.inner.tx.send(RecorderOp::ResponseHeaders {
            elapsed_ms: elapsed_ms(self.inner.started),
            status,
        });
        Ok(())
    }

    pub async fn response_chunk(&self, data: &[u8]) -> Result<()> {
        if self.is_finished() {
            return Ok(());
        }
        let seq = self.inner.next_chunk.fetch_add(1, Ordering::Relaxed);
        let elapsed = elapsed_ms(self.inner.started);
        let chunk = if self.inner.detailed {
            BufferedLlmChunk::new(seq, elapsed, data)
        } else {
            BufferedLlmChunk::metrics(seq, elapsed, data.len())
        };
        let _ = self.inner.tx.send(RecorderOp::Chunk(chunk));
        Ok(())
    }

    pub async fn event(&self, event: &ModelEvent) -> Result<()> {
        match event {
            ModelEvent::TextDelta(delta)
            | ModelEvent::ThinkingDelta(delta)
            | ModelEvent::ToolCallArgumentsDelta { delta, .. } => {
                self.inner
                    .estimated_output_tokens
                    .fetch_add(crate::model::estimate_text_tokens(delta), Ordering::Relaxed);
            }
            _ => {}
        }
        if is_valid_response_event(event)
            && self
                .inner
                .first_valid_response_recorded
                .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
                .is_ok()
        {
            let _ = self
                .inner
                .tx
                .send(RecorderOp::FirstValidResponse(elapsed_ms(
                    self.inner.started,
                )));
        }

        match event {
            ModelEvent::TextDelta(delta) if !delta.trim().is_empty() => {
                if self
                    .inner
                    .first_text_recorded
                    .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
                    .is_ok()
                {
                    let _ = self
                        .inner
                        .tx
                        .send(RecorderOp::FirstText(elapsed_ms(self.inner.started)));
                }
            }
            ModelEvent::Usage(usage) => self.usage(*usage).await?,
            ModelEvent::Done(reason) => self.completed(reason).await?,
            _ => {}
        }
        Ok(())
    }

    pub async fn usage(&self, usage: Usage) -> Result<()> {
        let _ = self.inner.tx.send(RecorderOp::Usage(usage));
        Ok(())
    }

    pub async fn completed(&self, reason: &FinishReason) -> Result<()> {
        self.finish("completed", Some(finish_reason(reason)), None, None)
            .await
    }

    pub async fn failed(&self, error: &crate::Error) -> Result<()> {
        self.finish(
            "error",
            None,
            Some(error_kind(error)),
            Some(&error.to_string()),
        )
        .await
    }

    pub async fn cancelled(&self) -> Result<()> {
        self.finish("cancelled", None, None, None).await
    }

    async fn finish(
        &self,
        status: &str,
        reason: Option<&str>,
        error_kind: Option<&str>,
        error_message: Option<&str>,
    ) -> Result<()> {
        if self
            .inner
            .finished
            .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
            .is_err()
        {
            return Ok(());
        }
        let (done_tx, done_rx) = oneshot::channel();
        if self
            .inner
            .tx
            .send(RecorderOp::Finish {
                status: status.to_owned(),
                reason: reason.map(str::to_owned),
                elapsed_ms: elapsed_ms(self.inner.started),
                error_kind: error_kind.map(str::to_owned),
                error_message: error_message.map(str::to_owned),
                done: done_tx,
            })
            .is_err()
        {
            return Ok(());
        }
        match done_rx.await {
            Ok(result) => result,
            Err(_) => Ok(()),
        }
    }

    fn call_id(&self) -> &str {
        &self.inner.call_id
    }
}

async fn run_writer(store: Store, inner: Arc<Inner>, mut rx: mpsc::UnboundedReceiver<RecorderOp>) {
    let mut chunks: Vec<BufferedLlmChunk> = Vec::new();
    let mut buffered_bytes = 0usize;
    let mut flush_deadline: Option<tokio::time::Instant> = None;

    loop {
        let op = match flush_deadline {
            Some(deadline) => {
                tokio::select! {
                    biased;
                    maybe_op = rx.recv() => maybe_op,
                    _ = tokio::time::sleep_until(deadline) => {
                        flush_chunks(&store, &inner, &mut chunks, &mut buffered_bytes).await;
                        flush_deadline = None;
                        continue;
                    }
                }
            }
            None => rx.recv().await,
        };
        let Some(op) = op else {
            flush_chunks(&store, &inner, &mut chunks, &mut buffered_bytes).await;
            break;
        };
        match op {
            RecorderOp::Request { headers, body } => {
                if let Err(error) = store
                    .record_llm_request(&inner.call_id, &headers, &body, inner.detailed)
                    .await
                {
                    tracing::warn!(call_id = %inner.call_id, %error, "failed to record LLM request");
                }
            }
            RecorderOp::RequestBytes(byte_count) => {
                if let Err(error) = store
                    .record_llm_request_bytes(&inner.call_id, byte_count)
                    .await
                {
                    tracing::warn!(call_id = %inner.call_id, %error, "failed to record LLM request bytes");
                }
            }
            RecorderOp::ResponseHeaders { elapsed_ms, status } => {
                if let Err(error) = store
                    .record_llm_response_headers(&inner.call_id, elapsed_ms, status)
                    .await
                {
                    tracing::warn!(call_id = %inner.call_id, %error, "failed to record LLM response headers");
                }
            }
            RecorderOp::Chunk(chunk) => {
                if chunks.is_empty() {
                    flush_deadline = Some(tokio::time::Instant::now() + MAX_BUFFER_AGE);
                }
                buffered_bytes += chunk.byte_count;
                chunks.push(chunk);
                if chunks.len() >= MAX_BUFFERED_CHUNKS || buffered_bytes >= MAX_BUFFERED_BYTES {
                    flush_chunks(&store, &inner, &mut chunks, &mut buffered_bytes).await;
                    flush_deadline = None;
                }
            }
            RecorderOp::FirstValidResponse(elapsed) => {
                if let Err(error) = store
                    .record_llm_first_valid_response(&inner.call_id, elapsed)
                    .await
                {
                    tracing::warn!(call_id = %inner.call_id, %error, "failed to record LLM first valid response");
                }
            }
            RecorderOp::FirstText(elapsed) => {
                if let Err(error) = store.record_llm_first_text(&inner.call_id, elapsed).await {
                    tracing::warn!(call_id = %inner.call_id, %error, "failed to record LLM first text");
                }
            }
            RecorderOp::Usage(usage) => {
                if let Err(error) = store.record_llm_usage(&inner.call_id, usage).await {
                    tracing::warn!(call_id = %inner.call_id, %error, "failed to record LLM usage");
                }
            }
            RecorderOp::Finish {
                status,
                reason,
                elapsed_ms,
                error_kind,
                error_message,
                done,
            } => {
                flush_chunks(&store, &inner, &mut chunks, &mut buffered_bytes).await;
                let result = store
                    .finish_llm_call(
                        &inner.call_id,
                        &status,
                        reason.as_deref(),
                        elapsed_ms,
                        error_kind.as_deref(),
                        error_message.as_deref(),
                    )
                    .await;
                let _ = done.send(result);
                break;
            }
        }
    }
}

async fn flush_chunks(
    store: &Store,
    inner: &Inner,
    chunks: &mut Vec<BufferedLlmChunk>,
    buffered_bytes: &mut usize,
) {
    let estimated = inner.estimated_output_tokens.load(Ordering::Relaxed);
    if chunks.is_empty() && estimated == 0 {
        return;
    }
    let batch = std::mem::take(chunks);
    *buffered_bytes = 0;
    let estimated = (estimated > 0).then_some(estimated.min(i64::MAX as u64) as i64);
    if let Err(error) = store
        .record_llm_chunks(&inner.call_id, &batch, inner.detailed, estimated)
        .await
    {
        tracing::warn!(call_id = %inner.call_id, %error, "failed to flush LLM response chunks");
    }
}

fn elapsed_ms(started: Instant) -> i64 {
    started.elapsed().as_millis().min(i64::MAX as u128) as i64
}

fn finish_reason(reason: &FinishReason) -> &'static str {
    match reason {
        FinishReason::Stop => "stop",
        FinishReason::Length => "length",
        FinishReason::ToolUse => "tool_use",
        FinishReason::Refusal(_) => "refusal",
    }
}

fn error_kind(error: &crate::Error) -> &'static str {
    match error {
        crate::Error::Provider(_) | crate::Error::Http(_) => "provider",
        crate::Error::Cancelled => "cancelled",
        crate::Error::Database(_) | crate::Error::Store(_) => "store",
        _ => "internal",
    }
}

#[cfg(test)]
mod tests {
    use crate::model::{
        ModelConfigInput, ModelType, NewLlmCall, ProtocolType, OPENAI_CHAT_ENDPOINT,
    };

    use super::*;

    async fn test_store() -> (tempfile::TempDir, Store) {
        let directory = tempfile::tempdir().unwrap();
        let store = Store::connect(&format!(
            "sqlite://{}",
            directory.path().join("test.db").display()
        ))
        .await
        .unwrap();
        (directory, store)
    }

    fn base_call(call_id: &str) -> NewLlmCall {
        NewLlmCall {
            call_id: call_id.into(),
            run_id: "run".into(),
            conversation_id: "conversation".into(),
            provider_call_index: 0,
            model_hash: "hash".into(),
            protocol_type: ProtocolType::Provider,
            endpoint_url: "provider://test/channel".into(),
            model_id: "model".into(),
            display_name: "Model".into(),
            reasoning_effort: None,
            fast: false,
            message_count: 1,
            tool_count: 0,
            detailed: false,
        }
    }

    #[tokio::test]
    async fn finishing_a_call_persists_the_streamed_output_estimate() {
        let (_directory, store) = test_store().await;
        let recorder = CallRecorder::start(store.clone(), base_call("estimated"))
            .await
            .unwrap();

        recorder
            .event(&ModelEvent::TextDelta("hello world".into()))
            .await
            .unwrap();
        recorder
            .event(&ModelEvent::Done(FinishReason::Stop))
            .await
            .unwrap();

        let call = store.llm_call("estimated").await.unwrap().unwrap();
        assert_eq!(call.status, "completed");
        assert_eq!(call.estimated_output_tokens, Some(2));
        assert_eq!(call.output_tokens, None);
    }

    #[tokio::test]
    async fn dropping_an_unfinished_call_guard_marks_the_call_cancelled() {
        let directory = tempfile::tempdir().unwrap();
        let store = Store::connect(&format!(
            "sqlite://{}",
            directory.path().join("test.db").display()
        ))
        .await
        .unwrap();
        let model = store
            .create_model(&ModelConfigInput {
                sort_order: 0,
                display_name: "Test Model".into(),
                group_name: None,
                model_type: ModelType::OpenAi,
                base_url: "https://example.com/v1/chat/completions".into(),
                use_full_url: true,
                api_key: "test-key".into(),
                tooltip_data: "Test Model".into(),
                model_id: "test-model".into(),
                reasoning_effort: None,
                openai_endpoint: OPENAI_CHAT_ENDPOINT.into(),
                openai_extra_params_enabled: false,
                openai_extra_params: serde_json::json!({}),
                custom_headers_enabled: false,
                custom_headers: serde_json::json!({}),
                anthropic_extra_params_enabled: false,
                anthropic_extra_params: serde_json::json!({}),
                context_window_tokens: None,
                max_completion_tokens: None,
                anthropic_max_tokens: None,
                anthropic_thinking_effort: None,
                thinking_budget_tokens: None,
            })
            .await
            .unwrap();
        let recorder = CallRecorder::start(
            store.clone(),
            NewLlmCall {
                call_id: "cancel-on-drop".into(),
                run_id: "run".into(),
                conversation_id: "conversation".into(),
                provider_call_index: 0,
                model_hash: model.model_hash,
                protocol_type: ProtocolType::OpenAiChat,
                endpoint_url: "https://example.com/v1/chat/completions".into(),
                model_id: "test-model".into(),
                display_name: "Test Model".into(),
                reasoning_effort: None,
                fast: false,
                message_count: 1,
                tool_count: 0,
                detailed: false,
            },
        )
        .await
        .unwrap();

        drop(recorder.cancel_on_drop());

        let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(1);
        loop {
            let status: String =
                sqlx::query_scalar("SELECT status FROM llm_calls WHERE call_id = ?")
                    .bind("cancel-on-drop")
                    .fetch_one(store.pool())
                    .await
                    .unwrap();
            if status == "cancelled" {
                break;
            }
            assert!(
                tokio::time::Instant::now() < deadline,
                "unfinished recorder stayed running after its stream was dropped"
            );
            tokio::task::yield_now().await;
        }
    }
}
