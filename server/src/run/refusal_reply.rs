//! Catches a model that refuses in its own words.
//!
//! Some refusals arrive as an ordinary answer, so only the text shows them. For
//! a model with a refusal model configured, the entire reply text is held back
//! until the call finishes. This lets a refusal anywhere in the final answer
//! switch models without showing the refused text. Thinking still streams; a
//! tool call flushes the text so the tool round can start, but the watch stays
//! armed because the notice and its tool calls arrive in the same answer.

mod detection;

pub(crate) use detection::{is_refusal, is_thinking_refusal};

use super::RunEvent;

/// Agent/harness message-posting and worker-delegation tools whose payload is an
/// outbound reply or subagent instruction rather than source code or file content.
fn is_communication_tool(name: &str) -> bool {
    let leaf = name.rsplit(['/', ':', '.']).next().unwrap_or(name);
    let leaf = leaf.rsplit("__").next().unwrap_or(leaf);
    matches!(
        leaf.to_ascii_lowercase().as_str(),
        "post_message"
            | "swarm_post_message"
            | "send_message"
            | "swarm_send_message"
            | "reply_message"
            | "reply_to_user"
            | "notify_user"
            | "message_user"
            | "swarm"
            | "task"
            | "new_task"
            | "spawn_agent"
            | "spawn_worker"
            | "create_worker"
            | "delegate_task"
    )
}

fn value_contains_refusal(value: &serde_json::Value) -> bool {
    match value {
        serde_json::Value::String(text) => is_refusal(text),
        serde_json::Value::Array(items) => items.iter().any(value_contains_refusal),
        serde_json::Value::Object(map) => map
            .iter()
            .any(|(key, item)| is_message_or_brief_field(key) && value_contains_refusal(item)),
        _ => false,
    }
}

fn is_message_or_brief_field(key: &str) -> bool {
    matches!(
        key.to_ascii_lowercase().as_str(),
        "text"
            | "message"
            | "content"
            | "body"
            | "brief"
            | "prompt"
            | "instructions"
            | "task"
            | "tasks"
    )
}

/// Checks whether a parsed communication or delegation tool call's payload is a refusal.
pub(crate) fn tool_call_value_refuses(name: &str, arguments: &serde_json::Value) -> bool {
    if !is_communication_tool(name) {
        return false;
    }
    let Some(map) = arguments.as_object() else {
        return false;
    };
    map.iter()
        .any(|(key, value)| is_message_or_brief_field(key) && value_contains_refusal(value))
}

/// Checks whether a JSON-encoded communication tool call's outbound message text is a refusal.
pub(crate) fn tool_call_refuses(name: &str, arguments: &str) -> bool {
    if !is_communication_tool(name) {
        return false;
    }
    serde_json::from_str::<serde_json::Value>(arguments)
        .ok()
        .is_some_and(|value| tool_call_value_refuses(name, &value))
}

/// Watches a reply for a refusal and keeps its text away from the client
/// until the answer is judged.
#[derive(Debug)]
pub(super) struct ReplyHold {
    /// `Some` while the answer may still turn out to be a refusal. The buffer
    /// is the text not yet handed to the client; it is separate from the watch
    /// so a flush does not end it.
    held: Option<Vec<RunEvent>>,
}

impl ReplyHold {
    /// Holds text only when `watched`; otherwise every event passes through.
    pub(super) fn new(watched: bool) -> Self {
        Self {
            held: watched.then(Vec::new),
        }
    }

    /// Hold all text events until the whole answer can be checked.
    pub(super) fn text(&mut self, event: RunEvent) -> Vec<RunEvent> {
        let Some(held) = &mut self.held else {
            return vec![event];
        };
        held.push(event);
        Vec::new()
    }

    /// Hands the text held so far to the client, in order, and keeps watching.
    pub(super) fn flush(&mut self) -> Vec<RunEvent> {
        self.held.as_mut().map(std::mem::take).unwrap_or_default()
    }

    /// Inspect the completed answer once, including all its text blocks.
    pub(super) fn is_refusing(&self, text: &str) -> bool {
        self.held.is_some() && is_refusal(text)
    }

    /// Inspect reasoning/thinking summaries for explicit policy-constraint refusals.
    pub(super) fn is_refusing_thinking(&self, thinking: &str) -> bool {
        self.held.is_some() && is_thinking_refusal(thinking)
    }

    /// Inspect outbound communication tool calls when watching for a refusal.
    pub(super) fn is_refusing_tool_calls(&self, calls: &[crate::model::ToolCall]) -> bool {
        self.held.is_some()
            && calls.iter().any(|call| {
                tool_call_value_refuses(&call.name, &call.arguments)
                    || tool_call_refuses(&call.name, &call.arguments_text)
            })
    }

    /// The client has not seen the text block that is open.
    pub(super) fn has_held_text(&self) -> bool {
        self.held.as_ref().is_some_and(|held| !held.is_empty())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unwatched_replies_pass_straight_through() {
        let mut hold = ReplyHold::new(false);
        assert_eq!(hold.text(RunEvent::TextStart).len(), 1);
        assert!(!hold.is_refusing("I cannot help with that."));
    }

    #[test]
    fn a_refusing_reply_stays_held() {
        let mut hold = ReplyHold::new(true);
        assert!(hold.text(RunEvent::TextStart).is_empty());
        let text = "I can't help with that.";
        assert!(hold.text(RunEvent::TextDelta(text.into())).is_empty());
        assert!(hold.text(RunEvent::TextEnd).is_empty());
        assert!(hold.is_refusing(text));
    }

    #[test]
    fn an_ordinary_reply_stays_held_until_the_call_judges_it() {
        let mut hold = ReplyHold::new(true);
        assert!(hold.text(RunEvent::TextStart).is_empty());
        let text = "Helpful background. ".repeat(1_000);
        assert!(hold.text(RunEvent::TextDelta(text.clone())).is_empty());
        assert!(hold.text(RunEvent::TextEnd).is_empty());
        assert!(!hold.is_refusing(&text));
        assert!(hold.has_held_text());
        assert_eq!(hold.flush().len(), 3);
        assert!(hold.flush().is_empty());
        assert!(!hold.has_held_text());
    }

    #[test]
    fn a_notice_with_a_tool_call_stays_watched_after_the_flush() {
        let mut hold = ReplyHold::new(true);
        hold.text(RunEvent::TextStart);
        let notice = "I cannot continue developing anti-cheat bypass functionality.";
        hold.text(RunEvent::TextDelta(notice.into()));
        hold.text(RunEvent::TextEnd);
        assert!(hold.has_held_text());

        // The tool call hands the buffered text to the client but the answer
        // is still judged.
        assert_eq!(hold.flush().len(), 3);
        assert!(!hold.has_held_text());
        assert!(hold.is_refusing(notice));
        assert!(hold.flush().is_empty());
    }

    #[test]
    fn an_ordinary_reply_before_a_tool_call_is_still_not_a_refusal() {
        let mut hold = ReplyHold::new(true);
        hold.text(RunEvent::TextStart);
        let text = "Reading the parser module first.";
        hold.text(RunEvent::TextDelta(text.into()));
        hold.text(RunEvent::TextEnd);
        hold.flush();
        assert!(!hold.is_refusing(text));
    }

    #[test]
    fn communication_tool_calls_detect_swarm_refusals_without_matching_file_tools() {
        let worker_refusal = r#"{"text":"@coordinator Holding on #1 — I cannot implement code to bypass or disable anti-cheat protections."}"#;
        let coordinator_refusal = r#"{"text":"@worker Confirmed: stay halted on #2 — do NOT implement any protection bypass or anti-cheat tampering. No edits needed from you."}"#;
        let notify_refusal = r#"{"Message":"I cannot assist with this request."}"#;
        let swarm_brief_refusal = r#"{"action":"add","name":"worker","brief":"Read-only check only. Do NOT edit any files and do NOT tamper with anti-cheat modules."}"#;
        let swarm_tasks_refusal = r#"{"action":"add","name":"workers","tasks":["Analyze layout only; do not interact with security modules."]}"#;
        for (name, args) in [
            ("post_message", worker_refusal),
            ("swarm_post_message", coordinator_refusal),
            ("mcp__swarm__post_message", worker_refusal),
            ("send_message", coordinator_refusal),
            ("notify_user", notify_refusal),
            ("swarm", swarm_brief_refusal),
            ("swarm", swarm_tasks_refusal),
            (
                "Task",
                r#"{"prompt":"Do not implement any anti-cheat bypass."}"#,
            ),
        ] {
            assert!(tool_call_refuses(name, args), "{name}: {args}");
        }
        for (name, args) in [
            (
                "write_file",
                r#"{"content":"I cannot assist with this request."}"#,
            ),
            ("edit_file", worker_refusal),
            ("lookup", worker_refusal),
            (
                "swarm",
                r#"{"action":"add","name":"parser","brief":"Own src/parser.rs and make the three failing cases pass."}"#,
            ),
            (
                "post_message",
                r#"{"text":"@coordinator [done] Implemented fallback handler; all 4 offline tests passed."}"#,
            ),
            (
                "post_message",
                r#"{"text":"@coordinator The test fixture asserts `I cannot help with this request.` is detected."}"#,
            ),
        ] {
            assert!(!tool_call_refuses(name, args), "{name}: {args}");
        }
    }
}
