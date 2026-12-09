//! Defines model call and usage observability records.
use super::ProtocolType;

mod usage {
    use std::ops::AddAssign;

    use serde::{Deserialize, Serialize};

    #[derive(Clone, Copy, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
    pub struct Usage {
        /// Input tokens that were neither read from nor written to the prompt cache.
        pub input_tokens: Option<u64>,
        /// Full prompt size: `input_tokens` plus cache read plus cache write.
        pub context_input_tokens: Option<u64>,
        pub output_tokens: Option<u64>,
        pub total_tokens: Option<u64>,
        pub cache_read_tokens: Option<u64>,
        pub cache_write_tokens: Option<u64>,
        pub reasoning_tokens: Option<u64>,
    }

    impl AddAssign for Usage {
        fn add_assign(&mut self, rhs: Self) {
            self.input_tokens = sum(self.input_tokens, rhs.input_tokens);
            self.context_input_tokens = sum(self.context_input_tokens, rhs.context_input_tokens);
            self.output_tokens = sum(self.output_tokens, rhs.output_tokens);
            self.total_tokens = sum(self.total_tokens, rhs.total_tokens);
            self.cache_read_tokens = sum(self.cache_read_tokens, rhs.cache_read_tokens);
            self.cache_write_tokens = sum(self.cache_write_tokens, rhs.cache_write_tokens);
            self.reasoning_tokens = sum(self.reasoning_tokens, rhs.reasoning_tokens);
        }
    }

    /// Adds two optional counts, treating an unreported count as zero.
    /// The result is only unknown when neither side reported the field.
    fn sum(left: Option<u64>, right: Option<u64>) -> Option<u64> {
        if left.is_none() && right.is_none() {
            return None;
        }
        Some(
            left.unwrap_or_default()
                .saturating_add(right.unwrap_or_default()),
        )
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        #[test]
        fn a_record_without_cache_details_keeps_the_counts_already_accumulated() {
            let mut total = Usage {
                input_tokens: Some(1_000),
                output_tokens: Some(20),
                total_tokens: Some(1_020),
                cache_read_tokens: Some(900),
                ..Default::default()
            };
            // A second provider call that omits `prompt_tokens_details`.
            total += Usage {
                input_tokens: Some(1_200),
                output_tokens: Some(30),
                total_tokens: Some(1_230),
                ..Default::default()
            };
            assert_eq!(total.input_tokens, Some(2_200));
            assert_eq!(total.output_tokens, Some(50));
            assert_eq!(total.total_tokens, Some(2_250));
            assert_eq!(total.cache_read_tokens, Some(900));
        }

        #[test]
        fn a_late_reported_count_is_not_discarded() {
            let mut total = Usage {
                input_tokens: Some(1_000),
                ..Default::default()
            };
            total += Usage {
                input_tokens: Some(1_200),
                cache_read_tokens: Some(900),
                reasoning_tokens: Some(64),
                ..Default::default()
            };
            assert_eq!(total.cache_read_tokens, Some(900));
            assert_eq!(total.reasoning_tokens, Some(64));
        }

        #[test]
        fn a_field_no_call_reported_stays_unknown() {
            let mut total = Usage {
                input_tokens: Some(1_000),
                ..Default::default()
            };
            total += Usage {
                input_tokens: Some(1_200),
                ..Default::default()
            };
            assert_eq!(total.cache_write_tokens, None);
        }
    }
}
pub use usage::*;

mod llm_call {
    use serde::Serialize;

    use super::ProtocolType;

    #[derive(Clone, Debug)]
    pub struct NewLlmCall {
        pub call_id: String,
        pub run_id: String,
        pub conversation_id: String,
        pub provider_call_index: i64,
        pub model_hash: String,
        pub protocol_type: ProtocolType,
        pub endpoint_url: String,
        pub model_id: String,
        pub display_name: String,
        pub reasoning_effort: Option<String>,
        pub fast: bool,
        pub message_count: usize,
        pub tool_count: usize,
        pub detailed: bool,
    }

    #[derive(Clone, Debug, Serialize)]
    pub struct LlmCallSummary {
        pub call_id: String,
        pub run_id: String,
        pub conversation_id: String,
        pub provider_call_index: i64,
        pub model_hash: Option<String>,
        pub protocol_type: String,
        pub endpoint_url: String,
        pub model_id: String,
        pub display_name: String,
        pub reasoning_effort: Option<String>,
        pub fast: Option<bool>,
        pub status: String,
        pub finish_reason: Option<String>,
        pub created_at_ms: i64,
        pub request_started_at_ms: Option<i64>,
        pub response_headers_at_ms: Option<i64>,
        pub first_event_at_ms: Option<i64>,
        pub first_text_at_ms: Option<i64>,
        pub first_valid_response_at_ms: Option<i64>,
        pub finished_at_ms: Option<i64>,
        pub queue_ms: Option<i64>,
        pub ttfb_ms: Option<i64>,
        pub ttft_ms: Option<i64>,
        pub ttfr_ms: Option<i64>,
        pub duration_ms: Option<i64>,
        pub input_tokens: Option<i64>,
        pub output_tokens: Option<i64>,
        pub total_tokens: Option<i64>,
        pub cache_read_tokens: Option<i64>,
        pub cache_write_tokens: Option<i64>,
        pub reasoning_tokens: Option<i64>,
        /// Live estimate of generated output tokens accumulated from streamed
        /// deltas while the call runs; superseded by `output_tokens` once the
        /// provider reports real usage.
        pub estimated_output_tokens: Option<i64>,
        pub usage: Option<serde_json::Value>,
        pub message_count: i64,
        pub tool_count: i64,
        pub request_bytes: Option<i64>,
        pub response_bytes: i64,
        pub stream_event_count: i64,
        pub http_status: Option<i64>,
        pub error_kind: Option<String>,
        pub error_message: Option<String>,
        pub detailed: bool,
    }

    #[derive(Clone, Debug, Serialize)]
    pub struct LlmCallRequest {
        pub headers: serde_json::Value,
        pub body: serde_json::Value,
        pub byte_count: i64,
    }

    #[derive(Clone, Debug, Serialize)]
    pub struct LlmCallResponseChunk {
        pub seq: i64,
        pub received_offset_ms: i64,
        pub data: String,
        pub byte_count: i64,
    }

    /// Effective output token count for speed calculations: reported
    /// `output_tokens` when present and positive, otherwise `estimated_output_tokens`.
    /// Historical Gemini rows recorded `candidatesTokenCount` without `thoughtsTokenCount`
    /// (`total_tokens == prompt + output + reasoning`); add `reasoning_tokens` for those rows
    /// so generation TPS includes all generated tokens.
    pub fn effective_output_tokens(call: &LlmCallSummary) -> Option<u64> {
        let base = call.output_tokens.or(call.estimated_output_tokens)?;
        let reasoning_excluded = call
            .output_tokens
            .zip(call.reasoning_tokens.filter(|&r| r > 0))
            .zip(call.total_tokens)
            .is_some_and(|((output, reasoning), total)| {
                let prompt = call.input_tokens.unwrap_or(0)
                    + call.cache_read_tokens.unwrap_or(0)
                    + call.cache_write_tokens.unwrap_or(0);
                total == prompt + output + reasoning
            });
        let total_output = if reasoning_excluded {
            base.saturating_add(call.reasoning_tokens.unwrap_or(0))
        } else {
            base
        };
        (total_output > 0).then_some(total_output as u64)
    }

    /// Generation duration in milliseconds: `duration_ms` minus first-response
    /// latency (`ttfr_ms`, falling back to `ttft_ms`), or `duration_ms` when
    /// neither latency is available or strictly smaller than `duration_ms`.
    pub fn generation_duration_ms(
        duration_ms: i64,
        ttfr_ms: Option<i64>,
        ttft_ms: Option<i64>,
    ) -> Option<i64> {
        if duration_ms <= 0 {
            return None;
        }
        let first_ms = ttfr_ms
            .or(ttft_ms)
            .filter(|&ms| ms >= 0 && ms < duration_ms);
        let generation_ms = match first_ms {
            Some(first) => duration_ms - first,
            None => duration_ms,
        };
        (generation_ms > 0).then_some(generation_ms)
    }

    /// Generation speed in output tokens per second from token count and
    /// generation window in milliseconds.
    pub fn compute_tokens_per_second(output_tokens: u64, generation_ms: i64) -> Option<f64> {
        if output_tokens == 0 || generation_ms <= 0 {
            return None;
        }
        Some(output_tokens as f64 / (generation_ms as f64 / 1000.0))
    }

    /// Generation speed for a finished `LlmCallSummary`.
    pub fn call_tokens_per_second(call: &LlmCallSummary) -> Option<f64> {
        let duration_ms = call.duration_ms?;
        let output_tokens = effective_output_tokens(call)?;
        let generation_ms = generation_duration_ms(duration_ms, call.ttfr_ms, call.ttft_ms)?;
        compute_tokens_per_second(output_tokens, generation_ms)
    }
}
pub use llm_call::*;

mod cursor_trace {
    use serde::Serialize;

    #[derive(Clone, Debug, Serialize)]
    pub struct CursorRunTraceSummary {
        pub request_id: String,
        pub conversation_id: Option<String>,
        pub route: String,
        pub model_id: Option<String>,
        pub status: String,
        pub request_bytes: i64,
        pub response_bytes: i64,
        pub response_event_count: i64,
        pub http_status: Option<i64>,
        pub received_at_ms: i64,
        pub first_response_at_ms: Option<i64>,
        pub finished_at_ms: Option<i64>,
        pub error_message: Option<String>,
    }

    #[derive(Clone, Debug)]
    pub struct CursorRunTraceArtifact {
        pub seq: i64,
        pub artifact_type: String,
        pub source: String,
        pub metadata: serde_json::Value,
        pub created_at_ms: i64,
        pub data: Vec<u8>,
    }
}
pub use cursor_trace::*;

mod overview {
    //! Read-only usage aggregates rendered by the desktop overview page.

    use serde::Serialize;

    #[derive(Clone, Debug, Default, PartialEq, Serialize)]
    pub struct OverviewMetrics {
        pub llm_calls: i64,
        pub successful_calls: i64,
        pub failed_calls: i64,
        pub token_usage: i64,
        pub prompt_tokens: i64,
        pub input_tokens: i64,
        pub cache_read_tokens: i64,
        pub cache_write_tokens: i64,
        pub output_tokens: i64,
        /// Estimated cost in USD over the filtered range using configured token
        /// pricing (per-model price when the model has one).
        pub cost: f64,
        /// Token-weighted average generation speed (output tokens per second)
        /// across finished calls with output in the filtered range.
        pub tokens_per_second: Option<f64>,
    }

    #[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize)]
    #[serde(rename_all = "snake_case")]
    pub enum TokenUsageGranularity {
        Minute,
        Hour,
        #[default]
        Day,
    }

    #[derive(Clone, Debug, Default, PartialEq, Eq, Serialize)]
    pub struct TokenUsageBucket {
        pub bucket_start_ms: i64,
        pub input_tokens: i64,
        pub cache_read_tokens: i64,
        pub cache_write_tokens: i64,
        pub output_tokens: i64,
    }

    impl TokenUsageBucket {
        pub fn total_tokens(&self) -> i64 {
            self.input_tokens
                .saturating_add(self.cache_read_tokens)
                .saturating_add(self.cache_write_tokens)
                .saturating_add(self.output_tokens)
        }
    }

    /// Token, call, and cost aggregates for one upstream model ID over the
    /// overview's filtered range. `display_name` is the most recent name
    /// recorded for the model; `cost` follows the same pricing rules as
    /// `OverviewMetrics::cost`.
    #[derive(Clone, Debug, Default, PartialEq, Serialize)]
    pub struct OverviewModelUsage {
        pub model_id: String,
        pub display_name: String,
        /// Finished calls (everything except `running`), matching `llm_calls` in metrics.
        pub calls: i64,
        pub input_tokens: i64,
        pub cache_read_tokens: i64,
        pub cache_write_tokens: i64,
        pub output_tokens: i64,
        pub cost: f64,
        /// Token-weighted average generation speed (output tokens per second)
        /// for this model over the filtered range.
        pub tokens_per_second: Option<f64>,
    }

    #[derive(Clone, Debug, Default, PartialEq, Serialize)]
    pub struct Overview {
        pub metrics: OverviewMetrics,
        pub token_usage_granularity: TokenUsageGranularity,
        pub token_usage_series: Vec<TokenUsageBucket>,
        /// Per-model breakdown over the same filters as the headline metrics.
        pub by_model: Vec<OverviewModelUsage>,
    }
}
pub use overview::*;

#[cfg(test)]
mod tps_tests {
    use super::*;

    fn summary(
        duration_ms: Option<i64>,
        ttfr_ms: Option<i64>,
        ttft_ms: Option<i64>,
        output_tokens: Option<i64>,
        estimated_output_tokens: Option<i64>,
    ) -> LlmCallSummary {
        LlmCallSummary {
            call_id: "c1".into(),
            run_id: "r1".into(),
            conversation_id: "conv".into(),
            provider_call_index: 0,
            model_hash: None,
            protocol_type: "openai-chat".into(),
            endpoint_url: "https://example.test".into(),
            model_id: "m".into(),
            display_name: "M".into(),
            reasoning_effort: None,
            fast: None,
            status: "completed".into(),
            finish_reason: Some("stop".into()),
            created_at_ms: 1_000,
            request_started_at_ms: Some(1_000),
            response_headers_at_ms: None,
            first_event_at_ms: None,
            first_text_at_ms: None,
            first_valid_response_at_ms: None,
            finished_at_ms: None,
            queue_ms: None,
            ttfb_ms: None,
            ttft_ms,
            ttfr_ms,
            duration_ms,
            input_tokens: None,
            output_tokens,
            total_tokens: None,
            cache_read_tokens: None,
            cache_write_tokens: None,
            reasoning_tokens: None,
            estimated_output_tokens,
            usage: None,
            message_count: 1,
            tool_count: 0,
            request_bytes: None,
            response_bytes: 0,
            stream_event_count: 0,
            http_status: Some(200),
            error_kind: None,
            error_message: None,
            detailed: false,
        }
    }

    #[test]
    fn generation_tps_subtracts_ttfr_then_ttft_and_falls_back_to_duration() {
        let with_ttfr = summary(Some(2_500), Some(500), Some(800), Some(200), None);
        assert!((call_tokens_per_second(&with_ttfr).unwrap() - 100.0).abs() < 1e-9);

        let with_ttft_only = summary(Some(2_500), None, Some(500), Some(100), None);
        assert!((call_tokens_per_second(&with_ttft_only).unwrap() - 50.0).abs() < 1e-9);

        let without_first_latency = summary(Some(2_000), None, None, Some(100), None);
        assert!((call_tokens_per_second(&without_first_latency).unwrap() - 50.0).abs() < 1e-9);

        // Single-chunk or equal ttfr == duration falls back to total duration.
        let equal_ttfr = summary(Some(500), Some(500), None, Some(50), None);
        assert!((call_tokens_per_second(&equal_ttfr).unwrap() - 100.0).abs() < 1e-9);
    }

    #[test]
    fn generation_tps_uses_estimated_output_and_ignores_zero_or_running() {
        let estimated = summary(Some(1_500), Some(500), None, None, Some(80));
        assert!((call_tokens_per_second(&estimated).unwrap() - 80.0).abs() < 1e-9);

        let zero_output = summary(Some(1_500), Some(500), None, Some(0), None);
        assert_eq!(call_tokens_per_second(&zero_output), None);

        let running = summary(None, Some(500), None, None, Some(80));
        assert_eq!(call_tokens_per_second(&running), None);
    }

    #[test]
    fn historical_gemini_reasoning_tokens_are_counted_once_in_tps() {
        // Historical Gemini row: total == input + cache_read + output + reasoning
        let mut legacy_gemini = summary(Some(2_500), Some(500), None, Some(100), None);
        legacy_gemini.input_tokens = Some(1_000);
        legacy_gemini.cache_read_tokens = Some(5_000);
        legacy_gemini.reasoning_tokens = Some(300);
        legacy_gemini.total_tokens = Some(6_400);
        assert_eq!(effective_output_tokens(&legacy_gemini), Some(400));
        assert!((call_tokens_per_second(&legacy_gemini).unwrap() - 200.0).abs() < 1e-9);

        // OpenAI / updated Gemini row: total == input + cache_read + output (reasoning already inside output)
        let mut unified = summary(Some(2_500), Some(500), None, Some(400), None);
        unified.input_tokens = Some(1_000);
        unified.cache_read_tokens = Some(5_000);
        unified.reasoning_tokens = Some(300);
        unified.total_tokens = Some(6_400);
        assert_eq!(effective_output_tokens(&unified), Some(400));
        assert!((call_tokens_per_second(&unified).unwrap() - 200.0).abs() < 1e-9);
    }
}
