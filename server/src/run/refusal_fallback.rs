//! Sends a refused model call to the refusing model's refusal model.
//!
//! A single refusal switches only the refused call so the next call in the run
//! can recover on the run's own model. Once the same model refuses consecutively
//! in the same run (for example, a prompt-level safeguard block on the committed
//! history), the refusal model stays active for the rest of that run — or until
//! compaction rewrites the history — instead of repeating zero-output refusals on
//! every tool turn.
use std::collections::HashMap;

use crate::{model::ModelSpec, store::Store};

use super::{FailureKind, ModelCycleFailure, RunFailure};

/// Consecutive refusals by the same model within one run before keeping its
/// refusal model active for the remaining calls of that run.
const STICKY_REFUSAL_THRESHOLD: u32 = 2;

/// Refusal models configured when the run started, plus per-run refusal streak state.
#[derive(Debug, Default)]
pub(super) struct RefusalFallbacks {
    fallbacks: HashMap<String, String>,
    consecutive_refusals: HashMap<String, u32>,
    sticky: HashMap<String, String>,
}

impl RefusalFallbacks {
    pub(super) async fn load(store: &Store) -> Result<Self, RunFailure> {
        Ok(Self {
            fallbacks: store.refusal_fallback_map().await?,
            consecutive_refusals: HashMap::new(),
            sticky: HashMap::new(),
        })
    }

    /// Refusal state for one model call; starts on the run's own model unless
    /// consecutive refusals in this run already pinned its refusal model.
    pub(super) fn call(&self, primary_model: &str) -> RefusalCall {
        RefusalCall {
            active: self.sticky.get(primary_model).cloned(),
        }
    }

    /// Switches to the refusal model of `refused_model` when `failure` is a
    /// refusal and no refusal model is answering this call yet. Returns the
    /// refusal model.
    pub(super) fn switch(
        &mut self,
        call: &mut RefusalCall,
        refused_model: &str,
        failure: &ModelCycleFailure,
    ) -> Option<String> {
        if failure.kind != FailureKind::Refusal || call.active.is_some() {
            return None;
        }
        let fallback = self.fallbacks.get(refused_model)?.clone();
        let streak = self
            .consecutive_refusals
            .entry(refused_model.to_owned())
            .or_insert(0);
        *streak += 1;
        if *streak >= STICKY_REFUSAL_THRESHOLD {
            tracing::warn!(
                from = %refused_model,
                to = %fallback,
                consecutive_refusals = *streak,
                "model refused consecutively in this run; staying on its refusal model for remaining calls"
            );
            self.sticky
                .insert(refused_model.to_owned(), fallback.clone());
        } else {
            tracing::warn!(
                from = %refused_model,
                to = %fallback,
                "model refused; switching to its refusal model for this call"
            );
        }
        call.active = Some(fallback.clone());
        Some(fallback)
    }

    /// The refusal model failed as well; clear any sticky override for
    /// `primary_model` and hand back to the run's own model choice.
    pub(super) fn release(&mut self, call: &mut RefusalCall, primary_model: &str) {
        if call.active.take().is_some() {
            self.sticky.remove(primary_model);
            self.consecutive_refusals.remove(primary_model);
        }
    }

    /// A successful call on the primary model resets its consecutive refusal streak.
    pub(super) fn record_success(&mut self, call: &RefusalCall, model: &str) {
        if call.active.is_none() {
            self.consecutive_refusals.remove(model);
            self.sticky.remove(model);
        }
    }

    /// Compaction rewrites the prompt history, so give the run's own model a fresh
    /// shot on the compacted context.
    pub(super) fn reset_after_compaction(&mut self) {
        self.consecutive_refusals.clear();
        self.sticky.clear();
    }

    /// Whether a refusal by `model` would switch this call to the refusal
    /// model, so its replies are read for refusals.
    pub(super) fn watches(&self, call: &RefusalCall, model: &str) -> bool {
        call.active.is_none() && self.fallbacks.contains_key(model)
    }
}

/// The refusal model answering the current model call, if any.
#[derive(Debug)]
pub(super) struct RefusalCall {
    active: Option<String>,
}

impl RefusalCall {
    /// Keep the client's settings on its selected model. A refusal model starts
    /// fresh so routing applies its own saved settings and provider defaults.
    pub(super) fn apply(&self, model: ModelSpec) -> ModelSpec {
        match &self.active {
            Some(active) => ModelSpec::new(active),
            None => model,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fallbacks(pairs: &[(&str, &str)]) -> RefusalFallbacks {
        RefusalFallbacks {
            fallbacks: pairs
                .iter()
                .map(|(from, to)| ((*from).into(), (*to).into()))
                .collect(),
            consecutive_refusals: HashMap::new(),
            sticky: HashMap::new(),
        }
    }

    fn failure(kind: FailureKind) -> ModelCycleFailure {
        ModelCycleFailure {
            failure: RunFailure::Refusal("no".into()),
            partial_text: String::new(),
            partial_reasoning: String::new(),
            usage: None,
            kind,
        }
    }

    #[test]
    fn refusal_model_does_not_inherit_client_settings() {
        let mut fallbacks = fallbacks(&[("a", "r")]);
        let mut call = fallbacks.call("a");
        let mut selected = ModelSpec::new("a");
        selected.display_name = Some("Cursor model".into());
        selected.reasoning.enabled = true;
        selected.reasoning.effort = Some("medium".into());
        selected.latency = crate::model::ModelLatency::Fast;
        selected.max_output_tokens = Some(32_000);
        selected.context_window_tokens = Some(1_000_000);
        selected.supports_image_generation = true;
        selected.extra_params = serde_json::json!({"reasoning": {"effort": "medium"}});

        assert_eq!(call.apply(selected.clone()), selected);
        fallbacks.switch(&mut call, "a", &failure(FailureKind::Refusal));
        assert_eq!(call.apply(selected.clone()), ModelSpec::new("r"));
        fallbacks.release(&mut call, "a");
        assert_eq!(call.apply(selected.clone()), selected);
    }

    #[test]
    fn only_refusals_of_configured_models_switch() {
        let mut fallbacks = fallbacks(&[("a", "r")]);
        let mut call = fallbacks.call("a");
        assert_eq!(
            fallbacks.switch(&mut call, "a", &failure(FailureKind::Rejected)),
            None
        );
        assert_eq!(
            fallbacks.switch(&mut call, "b", &failure(FailureKind::Refusal)),
            None
        );
        assert_eq!(call.apply(ModelSpec::new("a")).model_id, "a");
        assert_eq!(
            fallbacks.switch(&mut call, "a", &failure(FailureKind::Refusal)),
            Some("r".into())
        );
        assert_eq!(call.apply(ModelSpec::new("a")).model_id, "r");
    }

    #[test]
    fn a_refusing_refusal_model_hands_back_to_the_run() {
        let mut fallbacks = fallbacks(&[("a", "r"), ("r", "s")]);
        let mut call = fallbacks.call("a");
        fallbacks.switch(&mut call, "a", &failure(FailureKind::Refusal));
        assert_eq!(
            fallbacks.switch(&mut call, "r", &failure(FailureKind::Refusal)),
            None
        );
        fallbacks.release(&mut call, "a");
        assert_eq!(call.apply(ModelSpec::new("a")).model_id, "a");
    }

    #[test]
    fn a_single_refusal_retries_the_primary_model_on_the_next_call_and_consecutive_refusals_stick()
    {
        let mut fallbacks = fallbacks(&[("a", "r")]);

        // Call 1 refuses -> switches to r for call 1.
        let mut first = fallbacks.call("a");
        assert_eq!(
            fallbacks.switch(&mut first, "a", &failure(FailureKind::Refusal)),
            Some("r".into())
        );
        assert_eq!(first.apply(ModelSpec::new("a")).model_id, "r");

        // Call 2 still tries primary model a once.
        let mut second = fallbacks.call("a");
        assert_eq!(second.apply(ModelSpec::new("a")).model_id, "a");
        assert!(fallbacks.watches(&second, "a"));

        // Call 2 also refuses -> consecutive streak hits threshold, pinning r for the rest of the run.
        assert_eq!(
            fallbacks.switch(&mut second, "a", &failure(FailureKind::Refusal)),
            Some("r".into())
        );
        let third = fallbacks.call("a");
        assert_eq!(third.apply(ModelSpec::new("a")).model_id, "r");
        assert!(!fallbacks.watches(&third, "a"));

        // Compaction gives primary model a fresh shot on the compacted history.
        fallbacks.reset_after_compaction();
        let after_compact = fallbacks.call("a");
        assert_eq!(after_compact.apply(ModelSpec::new("a")).model_id, "a");
    }

    #[test]
    fn a_primary_success_resets_the_consecutive_refusal_streak() {
        let mut fallbacks = fallbacks(&[("a", "r")]);

        let mut first = fallbacks.call("a");
        fallbacks.switch(&mut first, "a", &failure(FailureKind::Refusal));

        let second = fallbacks.call("a");
        assert_eq!(second.apply(ModelSpec::new("a")).model_id, "a");
        fallbacks.record_success(&second, "a");

        // Another isolated refusal does not stick immediately because the streak was reset.
        let mut third = fallbacks.call("a");
        fallbacks.switch(&mut third, "a", &failure(FailureKind::Refusal));
        let fourth = fallbacks.call("a");
        assert_eq!(fourth.apply(ModelSpec::new("a")).model_id, "a");
    }

    #[test]
    fn releasing_a_failing_sticky_refusal_model_unpins_it() {
        let mut fallbacks = fallbacks(&[("a", "r")]);
        for _ in 0..STICKY_REFUSAL_THRESHOLD {
            let mut call = fallbacks.call("a");
            fallbacks.switch(&mut call, "a", &failure(FailureKind::Refusal));
        }
        let mut sticky_call = fallbacks.call("a");
        assert_eq!(sticky_call.apply(ModelSpec::new("a")).model_id, "r");

        fallbacks.release(&mut sticky_call, "a");
        let next = fallbacks.call("a");
        assert_eq!(next.apply(ModelSpec::new("a")).model_id, "a");
    }
}
