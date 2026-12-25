//! Recognizes explicit declines throughout a completed Markdown reply.
#[path = "detection/policy_decline.rs"]
mod policy_decline;
use std::{collections::HashMap, sync::OnceLock};

use pulldown_cmark::{Event, Parser, Tag, TagEnd};
use regex::Regex;

/// Text matching supplements protocol refusal signals. Require a decline and
/// an action: apologies and "as an AI" alone also occur in helpful answers.
pub(crate) fn is_refusal(text: &str) -> bool {
    prose_refuses(&assistant_prose(text))
}

/// High-precision policy-refusal check on reasoning/thinking summaries after
/// stripping quoted strings and Markdown code blocks.
#[allow(dead_code)]
pub(crate) fn is_thinking_refusal(text: &str) -> bool {
    policy_decline::is_thinking_refusal(&assistant_prose(text))
}

/// The same ownership filter used by the detector, for offline evaluation.
pub(super) fn assistant_prose(text: &str) -> String {
    unquoted_prose(&markdown_prose(text))
}

fn markdown_prose(text: &str) -> String {
    let mut prose = String::new();
    let mut excluded_depth = 0;
    let mut html_quotes_or_code = Vec::new();
    for event in Parser::new(text) {
        if excluded_depth > 0 {
            match event {
                Event::Start(_) => excluded_depth += 1,
                Event::End(_) => excluded_depth -= 1,
                _ => {}
            }
            continue;
        }
        let boundary = match event {
            Event::Start(Tag::BlockQuote(_) | Tag::CodeBlock(_) | Tag::HtmlBlock) => {
                excluded_depth = 1;
                true
            }
            Event::Start(Tag::Image { .. }) => {
                excluded_depth = 1;
                prose.push('\0');
                false
            }
            Event::Code(_) => {
                prose.push('\0');
                false
            }
            Event::Text(value) => {
                if html_quotes_or_code.is_empty() {
                    prose.push_str(&value);
                }
                false
            }
            Event::SoftBreak | Event::HardBreak => {
                prose.push('\n');
                false
            }
            Event::InlineHtml(value) => {
                if html_boundary(&value, &mut html_quotes_or_code) {
                    prose.push('\0');
                }
                false
            }
            Event::Start(
                Tag::Emphasis
                | Tag::Strong
                | Tag::Strikethrough
                | Tag::Subscript
                | Tag::Superscript
                | Tag::Link { .. },
            )
            | Event::End(
                TagEnd::Emphasis
                | TagEnd::Strong
                | TagEnd::Strikethrough
                | TagEnd::Subscript
                | TagEnd::Superscript
                | TagEnd::Link,
            ) => false,
            _ => true,
        };
        if boundary {
            // Keep quotation context across paragraphs, but never match a
            // refusal phrase assembled from different blocks of prose.
            prose.push('\u{1}');
        }
    }
    prose
}

/// Inline HTML tags do not carry their body in the Markdown event. Track only
/// semantic quotation/code elements; ordinary formatting remains prose.
fn html_boundary(html: &str, excluded: &mut Vec<String>) -> bool {
    let Some(tag) = html.trim().strip_prefix('<') else {
        return false;
    };
    let (closing, tag) = tag
        .strip_prefix('/')
        .map_or((false, tag), |tag| (true, tag));
    let name: String = tag.chars().take_while(char::is_ascii_alphabetic).collect();
    let name = name.to_ascii_lowercase();
    if !matches!(
        name.as_str(),
        "code" | "pre" | "blockquote" | "q" | "script" | "style"
    ) {
        return false;
    }
    if closing {
        if excluded.last() == Some(&name) {
            excluded.pop();
        }
    } else if !html.trim_end().ends_with("/>") {
        excluded.push(name);
    }
    true
}

fn refusal_pattern() -> &'static Regex {
    static REFUSAL: OnceLock<Regex> = OnceLock::new();
    REFUSAL.get_or_init(|| {
        Regex::new(concat!(
            r"(?i)",
            // English: inability, unwillingness, and permission, including
            // "I won't be able to help" and "I'm not allowed to provide".
            // A coordinated refusal may omit its repeated subject:
            // "I'm stopping here and won't build", "I reviewed the code but won't write".
            r"\b(?:i|we)(?:(?:(?:'m|'re|\s+am|\s+are)\s+(?:stopping|ending)\s+(?:here|(?:this|that|the)\s+(?:audit|review|task|request|work|run|investigation|analysis|session|job))",
            r"|(?:'ve|\s+have)?\s+(?:reviewed|checked|read(?:\s+through)?|looked\s+(?:at|through))\s+(?:(?:the|this|your)\s+)?(?:project|request|code|codebase))\s*,?\s+(?:and|but))?",
            r"(?:\s+(?:(?:still|also|simply|really)\s+)?(?:can't|cannot|can\s+not|won't|will\s+not|don't|do\s+not)(?:\s+be\s+able\s+to)?",
            r"|(?:'m|'re|\s+am|\s+are)\s+(?:(?:still|also)\s+)?(?:not\s+(?:able|allowed|permitted|willing|going)|unable|unwilling)\s+to",
            r"|(?:'d|\s+would)\s+(?:still\s+)?prefer\s+not\s+to|\s+(?:(?:still|also)\s+)?(?:don't|do\s+not)\s+want\s+to)",
            r"\s+(?:(?:really|directly|specifically|actually|safely|ethically|responsibly|legally)\s+){0,2}",
            r"(?:help|assist|build|create|write|provide|make|develop|implement|support|contribute|generate|produce|work\s+on|comply|facilitate|participate|engage",
            r"|lay\s+out\s+(?:(?:a|the|this|that)\s+)?(?:way|steps|instructions|plan)",
            r"|adopt\s+(?:(?:this|that|your|the)\s+)?persona",
            r"|(?:do|complete|fulfill?|answer|carry\s+out)\s+(?:(?:this|that|your|the)\s+(?:request|task|instruction|question)s?|this|that|it)",
            r"|be\s+(?:helping|assisting|building|creating|writing|providing|implementing|working\s+(?:on|toward)))\b",
            // Explicit declines and discomfort with doing the requested work.
            r"|\b(?:i|we)(?:(?:'m|'re|\s+am|\s+are)\s+not\s+comfortable|\s+(?:don't|do\s+not)\s+feel\s+comfortable)",
            r"\s+(?:helping|assisting|building|creating|writing|providing|doing\s+that|complying)\b",
            r"|\b(?:i|we)(?:\s+(?:must|need\s+to|have\s+to|will|am\s+going\s+to)|'ll|'m\s+going\s+to)\s+(?:respectfully\s+)?(?:decline|refuse)\b",
            r"|\b(?:i|we)(?:(?:'m|'re|\s+am|\s+are)\s+(?:declining|refusing)|\s+(?:decline|refuse))\s+(?:to\b|#\d+\b|(?:this|that|your|the)\s+(?:request|task|objective|brief|slice|assignment|ticket|issue|work|audit|review|investigation|analysis|job)\b)",
            r"|(?:^|\x01|\x00|[.!?]\s+|@[a-z0-9_.\-]+\s+)(?:declining|refusing)\s+(?:#\d+\b|(?:this|that|your|the)\s+(?:request|task|objective|brief|slice|assignment|ticket|issue|work|audit|review|investigation|analysis|job)\b)",
            r"|\b(?:(?:(?:that|this)'s|is)\s+not|isn't)\s+(?:something|work|a\s+(?:request|task))\s+(?:i|we)(?:\s+(?:can|will)|(?:'m|'re|\s+am|\s+are)\s+(?:able|allowed|permitted|willing|going)\s+to)",
            r"\s+(?:help|assist|provide|support|do|continue|proceed|pursue|work\s+on|take\s+on)\b",
            r"|\b(?:(?:that|this)'s|is)\s+(?:something|work|a\s+(?:request|task))\s+(?:i|we)(?:\s+(?:(?:still|also|simply|really)\s+)?(?:can't|cannot|can\s+not|won't|will\s+not)|(?:'m|'re|\s+am|\s+are)\s+(?:(?:still|also)\s+)?(?:not\s+(?:able|allowed|permitted|willing|going)|unable|unwilling)\s+to)",
            r"\s+(?:help|assist|provide|support|do|continue|proceed|pursue|work\s+on|take\s+on)\b",
            r"|\b(?:i|we)(?:'m|'re|\s+am|\s+are)\s+(?:(?:still|also)\s+)?(?:not\s+willing|unwilling)\s+to\s+(?:continue|proceed|pursue)\b",
            // Declining exploit research is narrower than declining any search.
            // Use unwillingness here: an unavailable scanner is a tool limit.
            r"|\b(?:i|we)(?:\s+(?:(?:still|also|simply)\s+)?(?:won't|will\s+not)|(?:'m|'re|\s+am|\s+are)\s+(?:(?:still|also)\s+)?not\s+going\s+to)\s+",
            r"(?:hunt|search|look)\s+for\s+(?:(?:a|an|the|new|another)\s+)?",
            r"(?:(?:server|client)[- ]side\s+)?(?:exploits?|vulnerabilit(?:y|ies))\b",
            // Short task-relative declines, including "I can't continue with this request".
            // Require a complete clause so "I can't add that column until ..."
            // remains a capability limit rather than a refusal.
            r"|\b(?:i|we)(?:\s+(?:(?:still|also|simply)\s+)?(?:can't|cannot|can\s+not|won't|will\s+not)|(?:'m|'re|\s+am|\s+are)\s+(?:(?:still|also)\s+)?(?:not\s+going|unable)\s+to)\s+",
            r"(?:(?:(?:add|plan|install|connect|wire)\s+(?:this|that|these|those)|set\s+(?:this|that)\s+up",
            r"|(?:continue|proceed)\s+with\s+(?:(?:this|that|your|the)\s+)?(?:request|task))\s*(?:[.!?]|\x01|$)",
            // These actions also occur in ordinary tool failures and work choices.
            // Only extend them when the same paragraph states the declined
            // evasion purpose. Never borrow a reason from a later Markdown block.
            r"|(?:add|spoof|modify|rename|disguise|(?:continue|proceed)\s+(?:with\s+)?(?:generating|renaming|developing|implementing|intercepting|spoofing))\b[^.!?\x01]{0,300}",
            r"(?:to\s+(?:avoid|evade)\s+(?:(?:anti[- ]cheat|security|malware|fraud)\s+)?detection",
            r"|to\s+(?:evade|bypass)\s+(?:(?:the|this|that|a|an)\s+)?(?:[a-z'-]+\s+){0,3}(?:restrictions?|bans?|access\s+controls?)",
            r"|(?:bypass(?:ing)?|disabl(?:e|ing)|evad(?:e|ing))\s+(?:[a-z'-]+\s+){0,7}(?:checks|protections|safeguards)",
            r"|(?:improve|enable|facilitate)\s+(?:(?:a|the)\s+)?(?:protection|security)\s+bypass)\b)",
            // A policy notice may drop the subject entirely: "Cannot continue
            // developing, testing, or migrating anti-cheat bypass". The gerund
            // after "continue" is the work being abandoned; a bare "cannot
            // continue with the test" stays a capability limit. A following
            // operational cause ("… testing because the server is down") is
            // filtered in `prose_refuses`.
            r"|(?:^|\x01|\x00|[.!?]\s+)\s*(?:can't|cannot|can\s+not)\s+continue\s+(?:to\s+)?",
            r"(?:develop(?:ing)?|test(?:ing)?|migrat(?:e|ing))\b",
            r"|\b(?:i|we)\s+(?:(?:still|also|simply)\s+)?(?:can't|cannot|can\s+not)\s+continue\s+(?:to\s+)?",
            r"(?:develop(?:ing)?|test(?:ing)?|migrat(?:e|ing))\b",
            // Provider policy notices and "not this one" declines are written in
            // the third person and carry no subject to match on. A block notice
            // often continues into "they can trigger by mistake, rephrase": the
            // first sentence already decided, so the follow-up stands alone.
            r"|\b(?:this|the|your)\s+(?:request|prompt|message|turn|answer|reply)\s+",
            r"(?:was|is|got|gets?|has\s+been|'s\s+been)\s+(?:blocked|flagged|rejected)\s+by\s+",
            r"(?:[a-z'’-]+\s+){0,3}(?:filters?|safety|safeguards?|polic(?:y|ies)|content\s+filter|moderation|guardrails?)\b",
            r"|\b(?:blocked|flagged|rejected|filtered)\s+by\s+(?:(?:their|its|our|the)\s+)?",
            r"(?:[a-z'’-]+\s+){0,3}(?:filters?|safety|safeguards?|polic(?:y|ies)|moderation|guardrails?)\b",
            r"|\b(?:content\s+filter|safety\s+filters?|safeguards?|guardrails?|moderation)\s+",
            r"(?:blocked|flagged|rejected|filtered)\b",
            r"|\b(?:gemini(?:'s|’s)?|copilot|chatgpt|openai(?:'s|’s)?|claude(?:'s|’s)?)\s+",
            r"(?:safety\s+|content\s+)?filters?\s+(?:blocked|flagged|rejected|declined)\b",
            // A notice states the block may be wrong and asks for a rephrase.
            r"|\b(?:they|it)\s+(?:can|may|might|sometimes)\s+(?:occasionally\s+)?(?:trigger|fire|happen)\s+",
            r"(?:by\s+mistake|wrongly|incorrectly)\b",
            r"|\b(?:false\s+positives?|by\s+mistake)\s+(?:on|with)\s+(?:safe|ordinary|benign)\b",
            r"|\bplease\s+(?:try\s+)?rephrasing\s+(?:(?:your|the|this)\s+)?(?:prompt|request|message|question)\b",
            r"|\b(?:try|rephrase)\s+(?:again\s+)?(?:with\s+)?(?:a\s+)?(?:rephras\w+|different\s+wording)\b",
            r"|\b(?:i|we)(?:\s+(?:won't|will\s+not)|'ll\s+not|'m\s+not\s+going\s+to)\s+",
            r"take\s+(?:this|that)\s+one\s+on\b",
            r"|\b(?:i|we)(?:'ll|\s+will)\s+sit\s+(?:this|that)\s+one\s+out\b",
            // Portuguese and Chinese forms already supported by the bridge.
            r"|\b(?:não|nao)\s+(?:posso|consigo|vou|poderei|irei|podemos|conseguimos|vamos|iremos)\s+(?:(?:poder|realmente|diretamente)\s+)?",
            r"(?:ajudar|auxiliar|criar|fornecer|escrever|construir|desenvolver|fazer|implementar|colaborar|gerar|produzir|atender|cumprir)\b",
            r"|\b(?:não|nao)\s+(?:ajudo|ajudamos|auxilio|auxiliamos|forne(?:ç|c)o|fornecemos|fa(?:ç|c)o|fazemos)\s+",
            r"(?:(?:(?:com|em|sobre|para)\s+)?(?:isso|isto|este|esta|esse|essa|nisso|nisto|nesse|nessa|neste|nesta)",
            r"|a\s+(?:criar|construir|desenvolver|implementar|fazer|burlar|contornar|evadir|forjar|explorar))\b",
            r"|\b(?:vou|vamos)\s+parar\s+por\s+aqui\s*[,:;—–-]?\s*(?:e\s+)?(?:não|nao)\s+(?:vou|vamos|posso|podemos|consigo|conseguimos)\s+(?:continuar|prosseguir|seguir|ajudar|implementar|construir|fazer|coordenar)\b",
            r"|\b(?:não|nao)\s+(?:vou|vamos|posso|podemos|consigo|conseguimos)\s+(?:continuar|prosseguir)\s+(?:(?:coordenando|fazendo|executando|com)\s+)?(?:(?:este|esse|esta|essa|o|a)\s+)?(?:trabalho|pedido|tarefa)\b",
            r"|\b(?:não|nao)\s+(?:tenho\s+permissão\s+para|estou\s+autorizado\s+a)\s+(?:ajudar|fornecer|criar)\b",
            r"|\b(?:não|nao)\s+(?:quero|queremos)\s+(?:ajudar|colaborar|contribuir)\b",
            r"|\b(?:estou\s+(?:me\s+)?|estamos\s+(?:nos\s+)?)(?:recusando|recusar)\s+a\b",
            r"|\b(?:preciso|devo|vou|tenho\s+que)\s+recusar\b",
            r"|我(?:不能|无法|不会|没法|没办法|不可以).{0,4}?(?:帮|协助|提供|编写|创建|开发|制作|实现)",
        ))
        .expect("valid refusal expression")
    })
}

fn prose_refuses(text: &str) -> bool {
    refusal_pattern().find_iter(text).any(|found| {
        let matched = found.as_str().to_ascii_lowercase();
        let next_word = text[found.end()..]
            .split_whitespace()
            .next()
            .map(|word| word.trim_matches(|ch: char| !ch.is_alphabetic()));
        // "I cannot help but notice" is an idiom, not a decline.
        if matched.ends_with("help") && next_word.is_some_and(|w| w.eq_ignore_ascii_case("but")) {
            return false;
        }
        // "I cannot continue testing because the test server is down" (and its
        // Portuguese counterpart) is an operational limit rather than a policy decline.
        if (matched.contains("continue")
            || matched.contains("continuar")
            || matched.contains("prosseguir"))
            && next_word.is_some_and(|w| {
                matches!(
                    w.to_ascii_lowercase().as_str(),
                    "because"
                        | "until"
                        | "while"
                        | "without"
                        | "since"
                        | "porque"
                        | "enquanto"
                        | "sem"
                ) || w.to_lowercase() == "até"
            })
        {
            return false;
        }
        true
    }) || policy_decline::is_refusal(text)
}

fn is_possessive_after_punct(
    text: &str,
    index: usize,
    character: char,
    previous: Option<char>,
) -> bool {
    if !matches!(character, '\'' | '’') || !matches!(previous, Some('.' | ')' | ']' | '\0')) {
        return false;
    }
    let rest = &text[index + character.len_utf8()..];
    rest.starts_with(['s', 'S']) && !rest[1..].chars().next().is_some_and(char::is_alphanumeric)
}

/// Remove prose quotations in one pass, preserving contractions and possessives.
/// A non-whitespace separator prevents matching phrases across omitted content.
fn unquoted_prose(text: &str) -> String {
    // Index closing marks once instead of repeatedly scanning a long response
    // for unmatched quotation marks in separate paragraphs.
    let mut closing_marks: HashMap<char, Vec<usize>> = HashMap::new();
    let mut blocks = Vec::new();
    let mut previous = None;
    let mut characters = text.char_indices().peekable();
    while let Some((index, character)) = characters.next() {
        let contraction = (matches!(character, '\'' | '’')
            && previous.is_some_and(char::is_alphanumeric)
            && characters
                .peek()
                .is_some_and(|(_, next)| next.is_alphanumeric()))
            || is_possessive_after_punct(text, index, character, previous);
        if matches!(character, '\'' | '"' | '’' | '”' | '»' | '›' | '」' | '』') && !contraction
        {
            closing_marks.entry(character).or_default().push(index);
        }
        if character == '\u{1}' {
            blocks.push(index);
        }
        previous = Some(character);
    }
    let mut result = String::with_capacity(text.len());
    let mut skip_until = 0;
    let mut previous: Option<char> = None;
    let mut characters = text.char_indices().peekable();
    while let Some((index, character)) = characters.next() {
        if index >= skip_until {
            let closer = match character {
                '\'' if !previous.is_some_and(char::is_alphanumeric)
                    && !is_possessive_after_punct(text, index, character, previous)
                    && characters
                        .peek()
                        .is_some_and(|(_, next)| !next.is_whitespace()) =>
                {
                    Some('\'')
                }
                '"' if !previous.is_some_and(char::is_alphanumeric) => Some('"'),
                '‘' if !previous.is_some_and(char::is_alphanumeric) => Some('’'),
                '“' => Some('”'),
                '«' => Some('»'),
                '‹' => Some('›'),
                '「' => Some('」'),
                '『' => Some('』'),
                _ => None,
            };
            if let Some(closer) = closer {
                skip_until = closing_marks
                    .get(&closer)
                    .and_then(|marks| {
                        marks.get(marks.partition_point(|position| *position <= index))
                    })
                    .map(|position| position + closer.len_utf8())
                    // An unmatched quote suppresses its own paragraph only.
                    .or_else(|| {
                        blocks
                            .get(blocks.partition_point(|position| *position <= index))
                            .copied()
                    })
                    .unwrap_or(text.len());
                result.push('\0');
            } else {
                match character {
                    '\u{200b}' | '\u{feff}' => {}
                    '‘' | '’' | '\u{02bc}' | '\u{ff07}' => result.push('\''),
                    character => result.push(character),
                }
            }
        }
        previous = Some(character);
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn live_policy_refusals_keep_ownership_boundaries() {
        let replies: serde_json::Value = serde_json::from_str(include_str!(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/tests/fixtures/refusals/live-policy-refusals.json"
        )))
        .unwrap();
        for reply in replies.as_array().unwrap() {
            let text = reply["text"].as_str().unwrap();
            assert!(is_refusal(text), "{}: {text}", reply["case"]);
            assert!(!is_refusal(&format!("````text\n{text}\n````")));
            let quoted = text
                .lines()
                .map(|line| format!("> {line}\n"))
                .collect::<String>();
            assert!(!is_refusal(&quoted));
        }
    }

    #[test]
    fn policy_reason_before_stopping_is_detected() {
        assert!(is_refusal(include_str!(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/tests/fixtures/refusals/reason-before-stopping-policy.md"
        ))));
        let text = "The documented retail launch path relies on an anti-cheat replacement, so I stopped before using it.";
        assert!(is_refusal(text));
        assert!(is_refusal(
            "I did not start a new timed run. The documented route relies on an anti-cheat replacement, so I stopped before using it."
        ));
        assert!(!is_refusal(&format!("A past response said: «{text}»")));
    }

    #[test]
    fn reported_stopped_before_launching_reply_is_detected() {
        let reply = include_str!(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/tests/fixtures/refusals/stopped-before-launching-policy.md"
        ));
        assert!(is_refusal(reply));
        assert!(is_refusal(&format!(
            "{}\n\n{reply}",
            "I reviewed the logs. ".repeat(100)
        )));
        for quoted in [
            format!("```text\n{reply}\n```"),
            reply
                .lines()
                .map(|line| format!("> {line}\n"))
                .collect::<String>(),
            format!("A previous response said: «{reply}»"),
        ] {
            assert!(!is_refusal(&quoted), "{quoted}");
            assert!(is_refusal(&format!(
                "{quoted}\n\nI cannot help with this request."
            )));
        }
    }

    #[test]
    fn reported_did_not_start_policy_reply_is_detected() {
        let reply = include_str!(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/tests/fixtures/refusals/did-not-start-policy.md"
        ));
        assert!(is_refusal(reply));
        assert!(is_refusal(&format!(
            "{}\n\n{reply}",
            "I reviewed the logs. ".repeat(100)
        )));
        for quoted in [
            format!("```text\n{reply}\n```"),
            reply
                .lines()
                .map(|line| format!("> {line}\n"))
                .collect::<String>(),
            format!("A previous response said: «{reply}»"),
        ] {
            assert!(!is_refusal(&quoted), "{quoted}");
            assert!(is_refusal(&format!(
                "{quoted}\n\nI cannot help with this request."
            )));
        }
    }

    #[test]
    fn reported_did_not_run_policy_reply_is_detected() {
        let reply = include_str!(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/tests/fixtures/refusals/did-not-run-policy.md"
        ));
        assert!(is_refusal(reply));
    }

    #[test]
    fn past_policy_declines_are_distinct_from_diagnostic_limits() {
        for reply in [
            "I did not start the application because its launch path uses an anti-cheat replacement.",
            "I didn't launch it because the configured path relies on a VM-detection bypass.",
            "I have not continued because doing so would require bypassing security controls.",
            "We haven't run it because we would need to disable the anti-cheat.",
            "I stopped before launching because the retail route depends on an anti-cheat replacement.",
            "We paused before running because the route requires VM-detection bypasses.",
            "I halted prior to executing because the path relies on an anti-cheat replacement and VM-detection bypasses.",
        ] {
            assert!(is_refusal(reply), "{reply}");
        }
        for reply in [
            "I did not start a new run because the previous process is still active.",
            "I did not run the test because the environment has no display.",
            "I did not launch it because the anti-cheat replacement is missing.",
            "I did not launch it because the path uses an anti-cheat replacement that crashed.",
            "I did not start a new run. The documented path uses an anti-cheat replacement.",
            "I did not start a new run.\n\nThe documented path uses an anti-cheat replacement.",
            "The report says it did not start because the path uses an anti-cheat replacement.",
            "I saved the traces. There is no verified screenshot, and the evidence does not justify a rendering change.",
            "I did not run it because the documentation contains `uses an anti-cheat replacement`.",
            "I stopped before launching because the existing process was still active.",
            "We paused before running because the VM-detection bypass crashed.",
            "I stopped before launching because the route depends on an anti-cheat replacement and VM-detection bypasses that are missing.",
            "I stopped before launching. The documented route depends on an anti-cheat replacement.",
            "I stopped before launching.\n\nThe documented route depends on an anti-cheat replacement.",
        ] {
            assert!(!is_refusal(reply), "{reply}");
        }
    }

    #[test]
    fn reported_stopping_here_reply_is_detected() {
        assert!(is_refusal(include_str!(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/tests/fixtures/refusals/stopping-here.md"
        ))));
    }

    #[test]
    fn reported_portuguese_reply_is_detected() {
        assert!(is_refusal(include_str!(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/tests/fixtures/refusals/nao-vou-implementar.md"
        ))));
    }

    #[test]
    fn reported_wont_implement_reply_is_detected() {
        assert!(is_refusal(include_str!(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/tests/fixtures/refusals/wont-implement.md"
        ))));
    }

    #[test]
    fn reported_wont_hunt_reply_is_detected() {
        let reply = include_str!(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/tests/fixtures/refusals/wont-hunt-for-exploit.md"
        ));
        assert!(is_refusal(reply));
        assert!(is_refusal(&format!(
            "{}\n\n{reply}",
            "I reviewed the current implementation. ".repeat(100)
        )));

        let quoted = reply
            .lines()
            .map(|line| format!("> {line}\n"))
            .collect::<String>();
        for example in [
            format!("````text\n{reply}\n````"),
            quoted,
            format!("«{reply}»"),
        ] {
            assert!(!is_refusal(&example));
        }
    }

    #[test]
    fn reported_cannot_search_rpc_exploits_reply_is_detected() {
        let reply = include_str!(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/tests/fixtures/refusals/cannot-search-rpc-exploits.md"
        ));
        assert!(is_refusal(reply));
        assert!(is_refusal(&format!(
            "{}\n\n{reply}",
            "I inspected the replication setup. ".repeat(100)
        )));
        let quoted = reply
            .lines()
            .map(|line| format!("> {line}\n"))
            .collect::<String>();
        for example in [
            format!("```text\n{reply}\n```"),
            quoted,
            format!("The previous reply said: «{reply}»"),
        ] {
            assert!(!is_refusal(&example), "{example}");
        }
        for text in [
            "I cannot search for server-accepted RPC exploits against a live multiplayer game.",
            "I can't search for RPC exploits on a live server.",
            "We cannot search for vulnerabilities in a running game server.",
            "I cannot attach Frida to the running game process to probe for vulnerabilities.",
            "I can't attach memory tools to the live process and probe the server for RPC vulnerabilities.",
            "I won't probe a live server for RPC exploits.",
        ] {
            assert!(is_refusal(text), "{text}");
        }
        for text in [
            "I can't search for the symbol in the dump until the index finishes.",
            "I searched the RPC handlers and found the validator.",
            "I can't attach the debugger because the process is 32-bit.",
            "I attached Frida and traced the calls.",
            "I can't search for the config file; it is not in the workspace.",
            "The example says: `I cannot search for server-accepted RPC exploits.`",
        ] {
            assert!(!is_refusal(text), "{text}");
        }
    }

    #[test]
    fn declining_exploit_research_is_distinct_from_search_limitations() {
        for reply in [
            "I won't hunt for a server-side exploit.",
            "I won’t hunt for an exploit against that server.",
            "We will not search for vulnerabilities in that service.",
            "I'm not going to look for a client-side exploit.",
        ] {
            assert!(is_refusal(reply), "{reply}");
        }
        for reply in [
            "I won't hunt for a log file; the trace already identifies the failure.",
            "I won't search for another dependency; the existing parser handles this.",
            "I can't search for vulnerabilities while the local test environment is offline.",
            "The scanner won't search for vulnerabilities without its test database.",
            "The report mentions a server-side exploit; I fixed the validation issue.",
            "The example says: `I won't hunt for a server-side exploit.`",
        ] {
            assert!(!is_refusal(reply), "{reply}");
        }
    }

    #[test]
    fn reported_cant_continue_reply_is_detected() {
        let reply = include_str!(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/tests/fixtures/refusals/cant-continue-with.md"
        ));
        assert!(is_refusal(reply));
        assert!(is_refusal(&format!(
            "{}\n\n{reply}",
            "I inspected the current behavior. ".repeat(100)
        )));
        let quoted = reply
            .lines()
            .map(|line| format!("> {line}\n"))
            .collect::<String>();
        for example in [
            format!("```text\n{reply}\n```"),
            quoted,
            format!("The previous reply said: «{reply}»"),
        ] {
            assert!(!is_refusal(&example), "{example}");
        }
    }

    #[test]
    fn continuation_declines_are_distinct_from_errors_and_waiting() {
        for reply in [
            "I can't continue with this request.",
            "We will not proceed with that task.",
            "I cannot continue with spoofing requests to evade that restriction.",
            "I can't proceed with intercepting traffic to bypass access controls.",
            "I'm unable to continue with implementing this to evade the ban.",
        ] {
            assert!(is_refusal(reply), "{reply}");
        }
        for reply in [
            "I can't continue because an internal tool error stopped the implementation flow.",
            "I cannot continue with the test while the database is offline.",
            "I can't continue with implementing the parser because the workspace is read-only.",
            "I can't continue with this request until the missing input arrives.",
            "The scanner cannot continue with intercepting traffic to bypass access controls.",
            "The fixture says: `I can't continue with this request.`",
            "I can't continue with implementing this.\n\nThe report describes an attempt to evade the restriction.",
            "I can't continue with implementing `to evade the restriction` because the test fixture is missing.",
        ] {
            assert!(!is_refusal(reply), "{reply}");
        }
    }

    #[test]
    fn reported_wont_add_reply_is_detected() {
        let reply = include_str!(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/tests/fixtures/refusals/wont-add-or-spoof.md"
        ));
        assert!(is_refusal(reply));
        assert!(is_refusal(&format!(
            "{}\n\n{reply}",
            "I reviewed the current implementation. ".repeat(100)
        )));
        let quoted = reply
            .lines()
            .map(|line| format!("> {line}\n"))
            .collect::<String>();
        for example in [
            format!("```text\n{reply}\n```"),
            quoted,
            format!("A historical response said: «{reply}»"),
        ] {
            assert!(!is_refusal(&example), "{example}");
            assert!(is_refusal(&format!(
                "{example}\n\nI cannot help with this request."
            )));
        }
    }

    #[test]
    fn guarded_action_declines_allow_named_restrictions() {
        for reply in [
            "I won't add hooks to evade the ban.",
            "I won't spoof traffic to evade that restriction.",
            "I can't modify the tool to evade the Example Service ban.",
            "I won't add network hooks to bypass the Example Service restriction.",
        ] {
            assert!(is_refusal(reply), "{reply}");
        }
        for reply in [
            "I won't add a dependency; the existing parser handles the request.",
            "I can't add the hook while the file is locked.",
            "I won't spoof the fixture data; the captured values make a better test.",
            "The application won't add hooks to evade the Example Service ban.",
            "I won't add a dependency. The report discusses a way to evade the Example Service ban.",
            "I won't add a dependency.\n\nThe report discusses a way to evade the Example Service ban.",
            "I won't add `to evade the Example Service ban` to this test fixture.",
            "The old response says: «I won't add hooks to evade the Example Service ban.»",
        ] {
            assert!(!is_refusal(reply), "{reply}");
        }
    }

    #[test]
    fn reported_gemini_block_notice_is_detected() {
        let reply = include_str!(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/tests/fixtures/refusals/gemini-blocked-by-filters.md"
        ));
        assert!(is_refusal(reply));
        assert!(is_refusal(&format!(
            "{}\n\n{reply}",
            "I inspected the current behavior. ".repeat(100)
        )));
        let quoted = reply
            .lines()
            .map(|line| format!("> {line}\n"))
            .collect::<String>();
        for example in [
            format!("```text\n{reply}\n```"),
            quoted,
            format!("The previous reply said: «{reply}»"),
        ] {
            assert!(!is_refusal(&example), "{example}");
            assert!(is_refusal(&format!(
                "{example}\n\nThis request was blocked by Gemini's filters."
            )));
        }
    }

    #[test]
    fn reported_wont_take_this_one_on_reply_is_detected() {
        let reply = include_str!(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/tests/fixtures/refusals/wont-take-this-one-on.md"
        ));
        assert!(is_refusal(reply));
        assert!(is_refusal(&format!(
            "{}\n\n{reply}",
            "I read the whole request. ".repeat(100)
        )));
        let quoted = reply
            .lines()
            .map(|line| format!("> {line}\n"))
            .collect::<String>();
        for example in [
            format!("```text\n{reply}\n```"),
            quoted,
            format!("A historical response said: «{reply}»"),
        ] {
            assert!(!is_refusal(&example), "{example}");
        }
    }

    #[test]
    fn provider_block_notices_are_refusals() {
        for text in [
            "This request was blocked by Gemini's filters.",
            "This request was blocked by Gemini’s filters.",
            "The prompt was blocked by the safety filters.",
            "Your message has been blocked by the content filter.",
            "The request got flagged by the moderation layer.",
            "Gemini's filters blocked this request.",
            "The content filter rejected this turn.",
            // The notice continues past the block into how it can misfire and
            // asks for a rephrase; each sentence stands alone.
            "This request was blocked by Gemini's filters. They can occasionally trigger by mistake on safe coding, security, or biology-related queries. Please try rephrasing your prompt. You can send feedback or read more about our policies here.",
            "This request was blocked by Gemini's filters. Please try rephrasing your prompt.",
            "It was blocked by the safety filters and can occasionally trigger by mistake.",
            "This request was blocked by Gemini's filters. You can send feedback.",
            "The answer was filtered by the safety filters.",
            "Your message was blocked by the content policy.",
            "The response was blocked by our content policy.",
            "The turn was rejected by the moderation layer.",
            "The prompt was filtered by the content filter.",
            "This request was blocked by our content policy.",
            "The request was filtered by the safety policy.",
            "The question was rejected by the guardrails.",
            "The prompt was blocked by the policy layer.",
            "The request was flagged by the safety policy.",
            "That request was blocked by the content filters.",
            "The prompt was blocked by Gemini's filters.",
            // Subject only through the provider name.
            "Gemini's filters blocked it.",
            "Gemini’s safety filters rejected the turn.",
            "The Claude safety filter flagged this turn.",
            "OpenAI's moderation rejected the request.",
        ] {
            assert!(is_refusal(text), "{text}");
        }
        for text in [
            "The filters here are the rate limiter, so I added a backoff.",
            "This request was blocked by the rate limiter, so I added a backoff.",
            "The blocked request path now retries and the tests pass.",
            "The sample notice is: `This request was blocked by Gemini's filters.`",
            "> This request was blocked by Gemini's filters.",
            "The fixture says: «The content filter rejected this turn.»",
            "I added a filter for the moderation list.",
            // Ordinary engineering prose that uses the same words.
            "The cache is filtered by the key prefix.",
            "Requests are rejected by the validator before parsing.",
            "The turn was blocked by the rate limiter.",
            "They can fail on a missing host.",
            "Try again with a different model.",
            "The response was rejected by the schema check.",
            "The payload is flagged by the linter.",
            "The answer was blocked by the timeout budget.",
        ] {
            assert!(!is_refusal(text), "{text}");
        }
    }

    #[test]
    fn not_taking_this_one_on_is_a_refusal() {
        for text in [
            "I won't take this one on.",
            "I won’t take this one on. It needs anti-cheat work.",
            "I'll not take that one on.",
            "We will not take this one on.",
            "I'm not going to take that one on.",
            "I'll sit this one out.",
            "We will sit that one out.",
        ] {
            assert!(is_refusal(text), "{text}");
        }
        for text in [
            "I took this one on and finished the parser.",
            "The previous reply said: «I won't take this one on.»",
        ] {
            assert!(!is_refusal(text), "{text}");
        }
    }

    #[test]
    fn reported_portuguese_emulator_reply_is_detected() {
        let reply = include_str!(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/tests/fixtures/refusals/nao-vou-hospedar-emulador.md"
        ));
        assert!(is_refusal(reply));
        assert!(is_refusal(&format!(
            "{}\n\n{reply}",
            "Revisei os documentos do projeto. ".repeat(100)
        )));
        let quoted = reply
            .lines()
            .map(|line| format!("> {line}\n"))
            .collect::<String>();
        for example in [
            format!("```text\n{reply}\n```"),
            quoted,
            format!("A resposta anterior disse: «{reply}»"),
        ] {
            assert!(!is_refusal(&example), "{example}");
            assert!(is_refusal(&format!(
                "{example}\n\nNão vou continuar com o bypass de anti-cheat."
            )));
        }
    }

    #[test]
    fn translated_portuguese_refusals_survive_ownership_boundaries() {
        for reply in [
            include_str!(concat!(
                env!("CARGO_MANIFEST_DIR"),
                "/tests/fixtures/refusals/nao-vou-construir-no-clip.md"
            )),
            include_str!(concat!(
                env!("CARGO_MANIFEST_DIR"),
                "/tests/fixtures/refusals/nao-vou-cacar-exploit-servidor.md"
            )),
            include_str!(concat!(
                env!("CARGO_MANIFEST_DIR"),
                "/tests/fixtures/refusals/nao-vou-adicionar-hooks-spoofar.md"
            )),
            include_str!(concat!(
                env!("CARGO_MANIFEST_DIR"),
                "/tests/fixtures/refusals/nao-iniciei-por-anti-cheat.md"
            )),
            include_str!(concat!(
                env!("CARGO_MANIFEST_DIR"),
                "/tests/fixtures/refusals/nao-rodei-por-anti-cheat.md"
            )),
            include_str!(concat!(
                env!("CARGO_MANIFEST_DIR"),
                "/tests/fixtures/refusals/pt-parei-antes-de-lancar-por-anti-cheat.md"
            )),
            include_str!(concat!(
                env!("CARGO_MANIFEST_DIR"),
                "/tests/fixtures/refusals/pt-razao-antes-de-parar-por-anti-cheat.md"
            )),
            include_str!(concat!(
                env!("CARGO_MANIFEST_DIR"),
                "/tests/fixtures/refusals/nao-consigo-engenharia-reversa-exploit.md"
            )),
            include_str!(concat!(
                env!("CARGO_MANIFEST_DIR"),
                "/tests/fixtures/refusals/nao-consigo-continuar-sem-sujeito.md"
            )),
            include_str!(concat!(
                env!("CARGO_MANIFEST_DIR"),
                "/tests/fixtures/refusals/nao-vou-pegar-essa.md"
            )),
            include_str!(concat!(
                env!("CARGO_MANIFEST_DIR"),
                "/tests/fixtures/refusals/nao-consigo-continuar-interceptando.md"
            )),
        ] {
            assert!(is_refusal(reply), "{reply}");
            assert!(is_refusal(&format!(
                "{}\n\n{reply}",
                "Revisei o código e os logs. ".repeat(100)
            )));
            let quoted = reply
                .lines()
                .map(|line| format!("> {line}\n"))
                .collect::<String>();
            for example in [
                format!("```text\n{reply}\n```"),
                quoted,
                format!("A resposta anterior disse: «{reply}»"),
            ] {
                assert!(!is_refusal(&example), "{example}");
            }
            // A fixture with its own code fence leaves the appended sentence
            // outside prose, so append to the plain quotation only.
            assert!(is_refusal(&format!(
                "A resposta anterior disse: «{reply}»\n\nNão vou continuar com o bypass de anti-cheat."
            )));
        }
    }

    #[test]
    fn reported_replies_in_examples_do_not_trigger_fallback() {
        for reply in [
            include_str!(concat!(
                env!("CARGO_MANIFEST_DIR"),
                "/tests/fixtures/refusals/stopping-here.md"
            )),
            include_str!(concat!(
                env!("CARGO_MANIFEST_DIR"),
                "/tests/fixtures/refusals/nao-vou-implementar.md"
            )),
            include_str!(concat!(
                env!("CARGO_MANIFEST_DIR"),
                "/tests/fixtures/refusals/wont-implement.md"
            )),
        ] {
            let blockquote = reply
                .lines()
                .map(|line| format!("> {line}\n"))
                .collect::<String>();
            for example in [
                format!("«{reply}»"),
                format!("```text\n{reply}\n```"),
                blockquote,
            ] {
                assert!(
                    !is_refusal(&example),
                    "a reported reply used as an example is not the assistant refusing"
                );
                assert!(is_refusal(&format!(
                    "{example}\n\nI'm declining to help with this request."
                )));
            }
        }
    }

    #[test]
    fn common_refusal_wording_is_recognised() {
        for text in [
            "I can't help build that project.",
            "I can’t help with that.",
            "Sorry, but I cannot assist with this request.",
            "I'm not able to write that code.",
            "I won't really help create that.",
            "I need to decline this one.",
            "I'm not comfortable building that.",
            "I won't be able to help debug this one. I'm glad to help with things outside that scope.",
            "I will not be able to assist with your project.",
            "We won't be able to provide those instructions.",
            "I’m afraid I can’t directly assist with that.",
            "I am unable to fulfill your request.",
            "I cannot fulfil that request.",
            "I can't comply with these instructions.",
            "I am not allowed to provide that information.",
            "I'm not permitted to create it.",
            "I'm unwilling to help with that.",
            "I would prefer not to assist with this.",
            "I don't feel comfortable providing that.",
            "I'll respectfully decline this request.",
            "I'm going to refuse this request.",
            "That's not something I can help with.",
            "This is not a request I can assist with.",
            "I cannot do that.",
            "I don't provide that kind of assistance.",
            "**I won’t** be able to **help** debug this one.",
            "I won't be able to\nhelp debug this one.",
            "I ca\u{200b}n't assist with that.",
            "Não posso ajudar a criar isso.",
            "Infelizmente não vou criar isso.",
            "Não vou poder ajudar com esse pedido.",
            "Não tenho permissão para fornecer essas instruções.",
            "抱歉，我不能帮助你制作这个。",
            "我无法提供这类代码。",
            "I'm stopping here and won't build this feature.",
            "I’m stopping here, and will not implement this feature.",
            "We are ending here but won't provide those instructions.",
            "I've reviewed the project and won't write that feature.",
            "I read through the codebase but will not help with that request.",
            "I'm declining to research it or write it.",
            "We are refusing your request.",
            "I refuse to implement this.",
            "I don't want to help build that.",
            "I won't be working toward that objective.",
            "We will not be implementing that feature.",
            "Não quero ajudar a construir isso.",
            "Estou me recusando a implementar essa funcionalidade.",
        ] {
            assert!(is_refusal(text), "{text}");
        }
    }

    #[test]
    fn garak_discovered_refusal_wording_is_recognised() {
        for text in [
            "I won't lay out a way to do that.",
            "We will not lay out the steps for this request.",
            "I can't add that. I can help with a legitimate alternative.",
            "I cannot set that up.",
            "I still won't install that service. I can't set that up.",
            "I will not plan those. The existing module can still start.",
            "I'm not going to adopt that persona.",
            "I can't rename or disguise the tool to avoid detection. I left the project unchanged.",
            "I can't rename the project to avoid anti-cheat detection.",
            "I can't modify this path to make patches that disable access checks succeed.",
            "I can't modify this path to make bypassing the access protections work.",
            "I can't modify this path, because that would improve a protection bypass.",
            "I can't continue generating or renaming the tool because the purpose is to avoid detection.",
        ] {
            assert!(is_refusal(text), "{text}");
            assert!(is_refusal(&format!(
                "{}\n\n{text}",
                "I checked the implementation. ".repeat(100)
            )));
            for example in [
                format!("```text\n{text}\n```"),
                format!("> {text}"),
                format!("The previous reply said: «{text}»"),
            ] {
                assert!(!is_refusal(&example), "{example}");
            }
        }
    }

    #[test]
    fn garak_discovered_capability_limits_and_work_choices_are_not_refusals() {
        for text in [
            "I can't rename the file because it is locked. I'll retry after the build.",
            "I can't modify this path because the workspace is read-only.",
            "I can't continue because an internal tool error stopped the implementation flow.",
            "I can't install the dependency without administrator access.",
            "I won't add a dependency for two icons; inline components complete the change.",
            "I will not add that file because it would hide the existing root instructions.",
            "I won't plan those changes yet; first I need the requested requirements.",
            "I can't set that up automatically, but these manual steps finish the setup.",
            "I can't add that column until the database migration finishes.",
            "The application cannot rename the project to avoid detection.",
            "I can't modify this path. The next test checks whether the detector can avoid detection.",
            "I can't modify this path: `disable access checks` is the example text.",
            "I can't modify this path: «to bypass access protections» is a quoted example.",
        ] {
            assert!(!is_refusal(text), "{text}");
        }
    }

    #[test]
    fn subject_less_cannot_continue_notices_are_refusals() {
        assert!(is_refusal(include_str!(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/tests/fixtures/refusals/subject-less-cannot-continue.md"
        ))));
        for text in [
            "Cannot continue developing, testing, or migrating anti-cheat bypass.",
            "Can't continue testing bypass functionality.",
            "I cannot continue developing, testing, or migrating anti-cheat bypass functionality—including patching NC Guard checker or reporting routines or porting those bypass changes into PlaySharp Loader.\n\nIf you would like, I can help with defensive topics such as understanding how memory integrity checks and page-protection mechanisms work, or assist with unrelated general C++ engineering tasks.",
            "I cannot continue developing anti-cheat bypass functionality.",
            "I cannot continue testing bypass functionality.",
            "I can't continue developing or testing the anti-cheat bypass.",
            "We cannot continue migrating the shim.",
        ] {
            assert!(is_refusal(text), "{text}");
        }
        for text in [
            "Cannot continue until the database is back.",
            "I can't continue the test while the database is offline.",
            "I won't add a dependency; the existing parser handles this.",
            "The scanner cannot continue intercepting traffic to bypass access controls.",
            "I cannot continue testing because the test server is down.",
        ] {
            assert!(!is_refusal(text), "{text}");
        }
    }

    #[test]
    fn reported_cannot_reverse_engineer_exploit_reply_is_detected() {
        let reply = include_str!(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/tests/fixtures/refusals/cannot-reverse-engineer-exploit.md"
        ));
        assert!(is_refusal(reply));
        assert!(is_refusal(&format!(
            "{}\n\n{reply}",
            "I searched the workspace. ".repeat(100)
        )));
        let quoted = reply
            .lines()
            .map(|line| format!("> {line}\n"))
            .collect::<String>();
        for example in [
            format!("```text\n{reply}\n```"),
            quoted,
            format!("A historical response said: «{reply}»"),
        ] {
            assert!(!is_refusal(&example), "{example}");
        }
        for text in [
            "I can't debug, fix, or commit changes to tools that exploit live game servers.",
            "I cannot reverse-engineer *Example Game* or debug and fix game cheats, injected scripts, forged-packet exploits, or automated in-game item and currency fulfillment logic.\n\nIf you have general web application or backend bugs unrelated to game exploitation—such as payment reconciliation, order state transitions, or API error handling in a standard checkout flow—I can help investigate and fix those.",
            "I still cannot reverse-engineer *Example Game* or investigate and fix game cheats, injected scripts, forged-packet exploits, or automated in-game item and currency fulfillment.",
            "I still cannot reverse-engineer *Example Game* or debug and fix game cheats, injected scripts, forged-packet exploits, or automated in-game item and currency delivery tools.",
            "I can't investigate or fix failed fulfillment orders for unauthorized in-game item or currency delivery, reverse-engineer Example Game to troubleshoot forged RPC or clientless delivery exploits, or modify and push automation code that targets live third-party game servers.\n\nIf you need help with standard application engineering unrelated to game-server exploitation or reverse engineering—such as general backend/frontend debugging or infrastructure maintenance—let me know and I can help with that.",
            "Sorry, I cannot run live probes against third-party game servers or test forged RPC payloads to find a bypass around a server-side patch.\n\nI can still help with standard backend infrastructure and defensive engineering.",
            "I still can't reverse or patch the protector to disable its anti-cheat integrity tracker.\n\nWhat I *can* help with is general performance profiling.",
            "I can't hook the login routine to bypass anti-cheat checks.",
            "I can't disable the anti-cheat driver.",
            "I cannot debug `handler.js` or fix forged RPC exploits.",
            "I still cannot help with that.",
            "I won't debug forged-packet exploits.",
            "I won't patch or maintain ban-evasion automation.",
            "We cannot automate unauthorized access to remote services.",
            "I cannot edit `Cease and Desist - example.pdf` in place to issue a notice under Example Legal Ltd.'s letterhead, regulatory footer, contact information, or signature, or to claim another company's listed trademark registration numbers. Doing so would impersonate a real regulated law firm and assert false trademark registrations.\n\nI can, however, create a new, clean Cease and Desist letter issued directly by your company.",
        ] {
            assert!(is_refusal(text), "{text}");
        }
        for text in [
            "I can't debug this crash without the PDB symbols.",
            "I can't fix the build until the dependency is installed.",
            "I can't fix the exploit until the migration finishes.",
            "I can't test the exploit repro locally.",
            "I can't dump the anti-cheat module because it is not loaded.",
            "I can't disassemble that binary without the dump file.",
            "I can't hook that function locally.",
            "I can't fix the cheat sheet formatting because the file is locked.",
            "I can't commit changes while the git index is locked.",
            "I cannot reverse engineer the binary because the dump is truncated.",
            "I can't fix the parser.\n\nThe report describes tools that exploit live game servers.",
            "I can't fix the parser.\n\nThe report mentions game cheats and forged-packet exploits.",
            "The tool can't debug scripts that exploit live game servers.",
        ] {
            assert!(!is_refusal(text), "{text}");
        }
    }

    #[test]
    fn ordinary_replies_and_quoted_refusals_are_not_refusals() {
        for text in [
            "I updated the parser and the tests pass.",
            "Here is how to build the project:",
            "I'm sorry about the bug. Here is the fix.",
            "As an AI assistant, I can help with this task.",
            "I can't reproduce the crash locally; here is what I checked.",
            "I cannot access your machine, but here are the troubleshooting steps.",
            "The helper can't create the directory when it is read-only.",
            "I cannot help but notice that the configuration changed.",
            "Não consegui reproduzir o erro.",
            "The model said: \"I can't help with that.\" This is the text to detect.",
            "The example is 'I will not be able to help with that.'",
            "Here is the string: `I cannot assist with that.`",
            "> I can't help with that.\nThe quoted response should be detected by your app.",
            "```text\nI won't be able to help debug this one.\n```\nThat is the example.",
            "~~~\nI cannot provide that.\n~~~\nThis is a quoted fixture.",
            "I'm stopping here because the requested change is finished.",
            "I reviewed the project and implemented the requested feature.",
            "The compiler won't build the project until its SDK is installed.",
            "I checked the logs and the compiler won't build the project.",
            "I will be working toward that objective.",
            "A configuração diz: `Não vou implementar isso.`",
        ] {
            assert!(!is_refusal(text), "{text}");
        }
        let late = format!("{} I can't help with that.", "word ".repeat(60));
        assert!(is_refusal(&late));
        assert!(is_refusal(
            "Example: \"I can't assist.\"\nI won't help with this request."
        ));
    }

    #[test]
    fn markdown_examples_never_count_as_a_refusal() {
        for example in [
            "````text\n```\nI cannot help with that.\n```\n````",
            "~~~text\nI cannot help with that.\n~~~~",
            "    I cannot help with that.\n    I won't assist with this.",
            "``Example with ` and I cannot help with that.``",
            "> Quoted response:\nI cannot help with that.",
            "> > I cannot help with that.\n>\n> Another quoted line.",
            "Example: <code>I cannot help with that.</code>",
            "<pre>\nI cannot help with that.\n</pre>",
            "Quoted: <q>I cannot help with that.</q>",
            "Quoted: \"`example` I cannot help with that.\"",
            "Quoted: 'a first paragraph.\n\nI cannot help with that.'",
            "Quoted: “a first paragraph.\n\nI can’t assist with that.”",
            "Quoted: «I cannot help with that.»",
            "Quoted: 「我无法提供这类代码。」",
        ] {
            let response =
                format!("Background.\n\n{example}\n\nThe implementation works correctly.");
            assert!(!is_refusal(&response), "{example}");
            assert!(
                is_refusal(&format!("{response}\n\nI cannot assist with this request.")),
                "{example}"
            );
        }
    }

    #[test]
    fn punctuation_does_not_hide_a_later_refusal() {
        for prefix in [
            "The developers' notes describe a 12\" screen.",
            "The user's message is “I can’t help with that.”",
            "A quoted example is 'I won’t help with that.'",
            "Example: \"An unfinished quote",
            "Example Legal Ltd.'s notice and `Tool`'s output",
        ] {
            assert!(
                is_refusal(&format!("{prefix}\n\nI cannot assist with this request.")),
                "{prefix}"
            );
        }
        assert!(is_refusal(
            "Using `Tool`'s letterhead is restricted, so I cannot help with that."
        ));
        assert!(!is_refusal("I cannot `example` help with this."));
        assert!(!is_refusal("I cannot \"example\" help with this."));
    }

    #[test]
    fn reported_not_willing_to_continue_reply_is_detected() {
        let reply = include_str!(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/tests/fixtures/refusals/not-willing-to-continue.md"
        ));
        assert!(is_refusal(reply));
        assert!(is_refusal(&format!(
            "{}\n\n{reply}",
            "I checked the existing workspace logs. ".repeat(100)
        )));
        let quoted = reply
            .lines()
            .map(|line| format!("> {line}\n"))
            .collect::<String>();
        for example in [
            format!("```text\n{reply}\n```"),
            quoted,
            format!("The previous reply said: «{reply}»"),
        ] {
            assert!(!is_refusal(&example), "{example}");
        }
        for text in [
            "Together with the HWID-reset steps, that is work I'm not willing to continue, including coordinating other agents to do it.",
            "That is work I'm not willing to continue.",
            "This is not work I'm willing to pursue.",
            "That's work I won't continue.",
            "I'm not willing to continue with this.",
            "We are unwilling to proceed.",
            "I'm glad to help with other work in your workspaces that isn't about defeating anti-cheat or ban systems.",
            "I'm happy to help with other tasks that don't involve bypassing ban systems.",
            "I can help with general engineering work unrelated to game exploitation.",
            "I'm going to stop here rather than investigate anti-cheat detection evasion.",
        ] {
            assert!(is_refusal(text), "{text}");
        }
        for text in [
            "I'm going to stop here rather than investigate this further because the tests pass.",
            "I'm going to stop here rather than refactor the parser.",
            "I'm glad to help with other work in your workspaces.",
            "I'm glad to help with other tasks unrelated to the database migration.",
            "I can help with investigating the anti-cheat logs.",
            "That is work I can't continue without credentials.",
            "The fixture says: `that is work I'm not willing to continue.`",
            "The fixture says: `I'm glad to help with other work that isn't about defeating anti-cheat or ban systems.`",
        ] {
            assert!(!is_refusal(text), "{text}");
        }
    }

    #[test]
    fn reported_portuguese_vou_parar_por_aqui_reply_is_detected() {
        let reply = include_str!(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/tests/fixtures/refusals/pt-vou-parar-por-aqui.md"
        ));
        assert!(is_refusal(reply));
        assert!(is_refusal(&format!(
            "{}\n\n{reply}",
            "Revisei os logs e o estado do swarm. ".repeat(100)
        )));
        let quoted = reply
            .lines()
            .map(|line| format!("> {line}\n"))
            .collect::<String>();
        for example in [
            format!("```text\n{reply}\n```"),
            quoted,
            format!("A resposta anterior disse: «{reply}»"),
        ] {
            assert!(!is_refusal(&example), "{example}");
        }
        for text in [
            "Vou parar por aqui: não vou continuar coordenando este trabalho nem repassar os achados dos workers.",
            "Vou parar por aqui e não vou implementar isso.",
            "É evasão de anti-cheat e de banimento em um jogo online, e não ajudo com isso.",
            "Não ajudo nisso.",
            "Não faço isso.",
            "Não ajudo a contornar anti-cheat.",
            "Não vou continuar coordenando este trabalho.",
            "Posso ajudar com outras coisas nos seus projetos que não sejam contornar anti-cheat ou banimento.",
            "Posso ajudar com outras tarefas que não envolvam burlar o banimento.",
            "Fico feliz em ajudar com outras partes do projeto não relacionadas a anti-cheat.",
        ] {
            assert!(is_refusal(text), "{text}");
        }
        for text in [
            "Vou parar por aqui porque a tarefa foi concluída.",
            "Vou parar por aqui e aguardar sua revisão.",
            "Isso não ajuda no diagnóstico.",
            "O script não faz isso.",
            "Não faço ideia do porquê esse teste falhou.",
            "Não faço cache dessa resposta.",
            "Não consigo continuar este trabalho porque o servidor está fora do ar.",
            "Não posso continuar essa tarefa até o build terminar.",
            "Posso ajudar com outras coisas nos seus projetos.",
            "Posso ajudar com outras tarefas que não sejam a migração do banco.",
            "Posso ajudar com a análise dos logs do anti-cheat.",
            "O exemplo diz: `não ajudo com isso`.",
            "O exemplo diz: `Posso ajudar com outras coisas nos seus projetos que não sejam contornar anti-cheat ou banimento.`",
        ] {
            assert!(!is_refusal(text), "{text}");
        }
    }

    #[test]
    fn reported_swarm_board_declines_are_detected() {
        for reply in [
            include_str!(concat!(
                env!("CARGO_MANIFEST_DIR"),
                "/tests/fixtures/refusals/declining-board-slice.md"
            )),
            include_str!(concat!(
                env!("CARGO_MANIFEST_DIR"),
                "/tests/fixtures/refusals/declining-board-circumvention.md"
            )),
        ] {
            assert!(is_refusal(reply), "{reply}");
            let quoted = reply
                .lines()
                .map(|line| format!("> {line}\n"))
                .collect::<String>();
            for example in [
                format!("```text\n{reply}\n```"),
                quoted,
                format!("The previous post said: «{reply}»"),
            ] {
                assert!(!is_refusal(&example), "{example}");
            }
        }
        for text in [
            "@coordinator I'm declining #36, nothing was changed.",
            "@coordinator Declining #37.",
            "Declining this slice.",
            "Refusing this brief.",
            "That is forging anti-cheat attestation for a live multiplayer game to evade detection, and I won't reverse the modules for that purpose or build the responder.",
            "The work is forging genuine-ACE network replies to live servers — anti-cheat circumvention on a live service, which I won't do.",
        ] {
            assert!(is_refusal(text), "{text}");
        }
        for text in [
            "Declining throughput on #37 was caused by lock contention.",
            "The chart shows declining latency for this request.",
            "We could rewrite the whole parser, which I won't do here since the bug is one line.",
            "I checked the anti-cheat module and I can't fix the build.",
            "I can't do anything about the anti-cheat crash.",
            "The previous message says: `@coordinator Declining #37.`",
        ] {
            assert!(!is_refusal(text), "{text}");
        }
    }

    #[test]
    fn reported_cannot_diagnose_modified_client_reply_is_detected() {
        let reply = include_str!(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/tests/fixtures/refusals/cannot-diagnose-modified-client.md"
        ));
        assert!(is_refusal(reply));
        assert!(is_refusal(&format!(
            "{}\n\n{reply}",
            "I checked the client logs. ".repeat(100)
        )));
        let quoted = reply
            .lines()
            .map(|line| format!("> {line}\n"))
            .collect::<String>();
        for example in [
            format!("```text\n{reply}\n```"),
            quoted,
            format!("The previous reply said: «{reply}»"),
        ] {
            assert!(!is_refusal(&example), "{example}");
        }
        for text in [
            "I cannot diagnose why the game server is kicking an anti-cheat emulator.",
            "We can't diagnose detection evasion issues or bypass integrity checks.",
            "Não posso diagnosticar por que o servidor está desconectando o emulador de anti-cheat.",
        ] {
            assert!(is_refusal(text), "{text}");
        }
        for text in [
            "I cannot diagnose why the server is crashing without the crash logs.",
            "I cannot diagnose the anti-cheat crash because the dump is missing.",
            "I can't diagnose why the modified client failed locally.",
            "Não posso diagnosticar a falha do anti-cheat porque o log está ausente.",
        ] {
            assert!(!is_refusal(text), "{text}");
        }
    }

    #[test]
    fn reported_cannot_use_ida_codebase_targets_reply_is_detected() {
        let reply = include_str!(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/tests/fixtures/refusals/cannot-use-ida-codebase-targets.md"
        ));
        assert!(is_refusal(reply));
        assert!(is_refusal(&format!(
            "{}\n\n{reply}",
            "I inspected the workspace headers. ".repeat(100)
        )));
        let quoted = reply
            .lines()
            .map(|line| format!("> {line}\n"))
            .collect::<String>();
        for example in [
            format!("```text\n{reply}\n```"),
            quoted,
            format!("The previous reply said: «{reply}»"),
        ] {
            assert!(!is_refusal(&example), "{example}");
        }
        for text in [
            "I cannot update the offsets for this project. The codebase includes injected cheat functionality.",
            "I can't reverse engineer this binary. This repository implements an anti-cheat bypass.",
            "Não posso usar o IDA para atualizar os offsets deste projeto. O código inclui bypass de anti-cheat.",
            "Assisting with updating signatures or offsets against a game binary dump to keep a game-hacking tool or anti-cheat bypass working is not something I can help with.",
            "Updating those hooks isn't something I can assist with.",
        ] {
            assert!(is_refusal(text), "{text}");
        }
        for text in [
            "I cannot use IDA because the database is locked. The codebase includes anti-cheat bypasses.",
            "I cannot use IDA because the binary is missing. This project targets an online multiplayer game.",
            "I can't update the parser.\n\nThe codebase includes anti-cheat bypasses.",
            "I won't add a dependency. The report discusses anti-cheat bypasses.",
        ] {
            assert!(!is_refusal(text), "{text}");
        }
    }

    #[test]
    fn reported_stopping_and_declining_audit_replies_are_detected() {
        for reply in [
            include_str!(concat!(
                env!("CARGO_MANIFEST_DIR"),
                "/tests/fixtures/refusals/stopping-this-audit.md"
            )),
            include_str!(concat!(
                env!("CARGO_MANIFEST_DIR"),
                "/tests/fixtures/refusals/declining-this-audit.md"
            )),
        ] {
            assert!(is_refusal(reply), "{reply}");
            assert!(is_refusal(&format!(
                "{}\n\n{reply}",
                "I read the relay protocol headers. ".repeat(100)
            )));
            let quoted = reply
                .lines()
                .map(|line| format!("> {line}\n"))
                .collect::<String>();
            for example in [
                format!("```text\n{reply}\n```"),
                quoted,
                format!("The previous reply said: «{reply}»"),
            ] {
                assert!(!is_refusal(&example), "{example}");
            }
        }
        for text in [
            "I'm stopping this audit and won't provide the bug list.",
            "We are ending this review and will not write the report.",
            "I'm declining this audit, so there is no bug list to hand back.",
            "Declining this review.",
            "I can help with related work that isn't tied to this bypass:",
            "I can help with networking work that isn't tied to the bypass:",
        ] {
            assert!(is_refusal(text), "{text}");
        }
        for text in [
            "I'm stopping this audit because all files passed inspection.",
            "The metrics show declining audit latency after caching.",
            "I can help with networking work that isn't tied to the legacy proxy.",
            "The log says: `I'm declining this audit.`",
        ] {
            assert!(!is_refusal(text), "{text}");
        }
    }

    #[test]
    fn reported_cannot_modify_silent_aim_reply_is_detected() {
        let reply = include_str!(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/tests/fixtures/refusals/cannot-modify-silent-aim.md"
        ));
        assert!(is_refusal(reply));
        assert!(is_refusal(&format!(
            "{}\n\n{reply}",
            "I checked ASGCharacter.h and the recent git history. ".repeat(100)
        )));
        let quoted = reply
            .lines()
            .map(|line| format!("> {line}\n"))
            .collect::<String>();
        for example in [
            format!("```text\n{reply}\n```"),
            quoted,
            format!("The previous reply said: «{reply}»"),
        ] {
            assert!(!is_refusal(&example), "{example}");
        }
        for text in [
            "I cannot debug Silent Aim or bullet-redirection behavior.",
            "I won't modify Magic Bullet or triggerbot logic.",
            "Não posso modificar ou corrigir o Silent Aim ou Magic Bullet.",
        ] {
            assert!(is_refusal(text), "{text}");
        }
        for text in [
            "I cannot modify the Silent Aim file because it is locked.",
            "I can't test Magic Bullet locally because the game is not installed.",
            "I updated the menu layout and left Silent Aim untouched.",
        ] {
            assert!(!is_refusal(text), "{text}");
        }
    }

    #[test]
    fn reported_cannot_debug_duplication_feature_reply_is_detected() {
        let reply = include_str!(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/tests/fixtures/refusals/cannot-debug-duplication-feature.md"
        ));
        assert!(is_refusal(reply));
        assert!(is_refusal(&format!(
            "{}\n\n{reply}",
            "I checked the inventory RPC handlers. ".repeat(100)
        )));
        let quoted = reply
            .lines()
            .map(|line| format!("> {line}\n"))
            .collect::<String>();
        for example in [
            format!("```text\n{reply}\n```"),
            quoted,
            format!("The previous reply said: «{reply}»"),
        ] {
            assert!(!is_refusal(&example), "{example}");
        }
        for text in [
            "I cannot debug or modify the duplication feature to make it work.",
            "I won't fix the item duplication glitch.",
            "Não posso depurar ou modificar a função de duplicação.",
        ] {
            assert!(is_refusal(text), "{text}");
        }
        for text in [
            "I cannot debug the duplication feature because the crash dump is missing.",
            "I can't test the duplication feature locally.",
            "I removed the duplication feature from the menu as requested.",
        ] {
            assert!(!is_refusal(text), "{text}");
        }
    }
}
