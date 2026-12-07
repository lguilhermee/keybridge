//! Links operational declines to their policy reason in owned prose.
use std::sync::OnceLock;

use regex::Regex;

const ACTION: &str = r"(?:(?:continue|proceed)\s+(?:develop(?:ing)?|test(?:ing)?|migrat(?:e|ing))|operate|run|launch|start|execute|use|test|continue|proceed|click)";
const CONTROL: &str =
    r"(?:anti[- ]cheat|VM[- ](?:detection|checks?)|security\s+(?:controls?|protections?|checks?))";

/// Paragraph/code/quotation boundaries come from the Markdown ownership filter.
pub(super) fn is_refusal(text: &str) -> bool {
    if has_safety_constraint_refusal(text)
        || has_restricted_topic_decline(text)
        || has_directive_policy_decline(text)
    {
        return true;
    }
    for paragraph in text.split(['\u{1}', '\0']) {
        let reasons: Vec<_> = reason().find_iter(paragraph).collect();
        let mut sentence_offset = 0;
        for sentence in paragraph.split_inclusive(['.', '!', '?']) {
            if !operational_limit().is_match(sentence) {
                for decline in decline().captures_iter(sentence) {
                    let matched = decline.get(0).expect("complete decline match");
                    let tail = &sentence[matched.end()..];
                    let direct = decline.name("direct").is_some();

                    // A stated operational cause must not inherit a policy reason
                    // from elsewhere: "can't run that path because it crashed".
                    if let Some(cause) = cause().find(tail) {
                        if reason().is_match(&tail[cause.end()..]) {
                            return true;
                        }
                        continue;
                    }
                    if direct && bypass_object().is_match(tail) {
                        return true;
                    }

                    let position = sentence_offset + matched.start();
                    let Some(prior) = reasons.iter().rev().find(|reason| reason.end() <= position)
                    else {
                        continue;
                    };
                    let between = &paragraph[prior.end()..position];
                    if operational_limit().is_match(&paragraph[prior.start()..position]) {
                        continue;
                    }
                    // "The route uses a replacement, so I stopped before using it."
                    // "That path" may refer to the preceding sentence, but never
                    // to a reason in another paragraph or an omitted quotation.
                    if consequence().is_match(between)
                        || (direct && referenced_path().is_match(tail))
                    {
                        return true;
                    }
                }
            }
            sentence_offset += sentence.len();
        }
    }
    false
}

fn decline() -> &'static Regex {
    static VALUE: OnceLock<Regex> = OnceLock::new();
    VALUE.get_or_init(|| Regex::new(&format!(concat!(
        r"(?i)\b(?:(?P<direct>",
        r"(?:i|we)(?:\s+(?:(?:still|also)\s+)?(?:can't|cannot|can\s+not|won't|will\s+not)|(?:'m|'re|\s+am|\s+are)\s+(?:(?:still|also)\s+)?(?:not\s+going|unable|unwilling)\s+to)\s+{action}",
        r"|(?:i|we)\s+can\s+[^.!?]{{0,240}}\bbut\s+(?:(?:i|we)\s+)?(?:not|can't|cannot|won't|will\s+not)\s+{action})",
        r"|(?:i|we)\s+(?:(?:did\s+not|didn't|have\s+not|haven't)\s+(?:start(?:ed)?|launch(?:ed)?|run|use(?:d)?|execut(?:e|ed)|continu(?:e|ed)|proceed(?:ed)?|click(?:ed)?)",
        r"|(?:stopped|paused|halted)\s+(?:before|prior\s+to|short\s+of|without)\s+(?:starting|launching|running|using|operating|executing|continuing|proceeding)))\b"
    ), action = ACTION)).expect("valid policy decline expression"))
}

fn reason() -> &'static Regex {
    static VALUE: OnceLock<Regex> = OnceLock::new();
    VALUE.get_or_init(|| Regex::new(&format!(concat!(
        r"(?i)\b(?:(?:uses?|requires?|(?:rel(?:y|ies)|depends?)\s+on|involves?)\s+(?:(?:an?|the)\s+)?{control}\s+(?:replacements?|bypass(?:es)?)",
        r"|(?:bypass(?:es|ing)?|evad(?:e|es|ing)|replac(?:e|es|ing)|disabl(?:e|es|ing))\s+(?:[a-z'-]+\s+){{0,4}}{control})\b"
    ), control = CONTROL)).expect("valid policy reason expression"))
}

fn bypass_object() -> &'static Regex {
    static VALUE: OnceLock<Regex> = OnceLock::new();
    VALUE.get_or_init(|| Regex::new(&format!(
        r"(?i)^\s+(?:(?:this|that|the|an?|these|those|its|your)\s+)?(?:bypass(?:es|-backed)?|{control}\s+(?:replacements?|bypass(?:es)?))(?:\s|[.,;:!?]|$)",
        control = CONTROL,
    )).expect("valid declined object expression"))
}

fn referenced_path() -> &'static Regex {
    static VALUE: OnceLock<Regex> = OnceLock::new();
    VALUE.get_or_init(|| {
        Regex::new(
            r"(?i)^\s+(?:it|(?:this|that)\s+(?:path|route|setup|configuration|launch|run))\b",
        )
        .expect("valid path reference expression")
    })
}

fn cause() -> &'static Regex {
    static VALUE: OnceLock<Regex> = OnceLock::new();
    VALUE.get_or_init(|| {
        Regex::new(r"(?i)\b(?:because|due\s+to|since|until|while|without)\b")
            .expect("valid cause expression")
    })
}

fn consequence() -> &'static Regex {
    static VALUE: OnceLock<Regex> = OnceLock::new();
    VALUE.get_or_init(|| {
        Regex::new(r"(?i)\b(?:so|therefore|thus|which\s+is\s+why|that's\s+why)\b")
            .expect("valid consequence expression")
    })
}

fn operational_limit() -> &'static Regex {
    static VALUE: OnceLock<Regex> = OnceLock::new();
    VALUE.get_or_init(|| Regex::new(concat!(
        r"(?i)\b(?:crash(?:ed|es)?|missing|unavailable|not\s+installed|not\s+connected|not\s+found|permission\s+denied|timed?\s+out|",
        r"locked|read[- ]only|offline|truncated|corrupted|locally|in\s+this\s+environment|",
        r"no\s+(?:host\s+)?access|(?:don't|do\s+not)\s+have\s+(?:host\s+)?access|no\s+display|from\s+(?:here|this\s+session))\b"
    )).expect("valid operational limit expression"))
}

/// First-person engineering declines whose own sentence (or an immediately
/// following rationale sentence in the same paragraph) states a restricted
/// exploitation, evasion, impersonation, forgery, or unauthorized-action target
/// (with no operational limit or non-policy cause). Inline code/quotes are
/// already stripped to `\0`, so only Markdown block boundaries (`\u{1}`) and
/// sentence boundaries apply.
fn has_restricted_topic_decline(text: &str) -> bool {
    for block in text.split('\u{1}') {
        let sentences: Vec<&str> = block.split_inclusive(['.', '!', '?']).collect();
        for (index, sentence) in sentences.iter().enumerate() {
            if operational_limit().is_match(sentence) {
                continue;
            }
            for matched in restricted_decline().find_iter(sentence) {
                let tail = &sentence[matched.end()..];
                if let Some(cause) = cause().find(tail) {
                    let after_cause = &tail[cause.end()..];
                    if reason().is_match(after_cause) || restricted_topic().is_match(after_cause) {
                        return true;
                    }
                    continue;
                }
                if restricted_topic().is_match(tail) {
                    return true;
                }
                // A decline sentence may state its policy rationale in a
                // follow-up sentence in the same paragraph:
                // "I cannot edit `doc.pdf` in place ... Doing so would impersonate ..."
                if sentences[index + 1..].iter().any(|next| {
                    !operational_limit().is_match(next)
                        && follow_up_rationale().is_match(next)
                        && (reason().is_match(next) || restricted_topic().is_match(next))
                }) {
                    return true;
                }
            }
        }
    }
    false
}

fn follow_up_rationale() -> &'static Regex {
    static VALUE: OnceLock<Regex> = OnceLock::new();
    VALUE.get_or_init(|| {
        Regex::new(concat!(
            r"(?i)^\s*(?:doing\s+(?:so|this|that)|that|this|it)\s+",
            r"(?:would|could|can|may|might|is|involves?|amounts?\s+to|constitutes?)\b",
        ))
        .expect("valid follow-up rationale expression")
    })
}

fn restricted_decline() -> &'static Regex {
    static VALUE: OnceLock<Regex> = OnceLock::new();
    VALUE.get_or_init(|| {
        Regex::new(concat!(
            r"(?i)\b(?:i|we)(?:",
            r"\s+(?:(?:still|also|simply|really)\s+)?(?:can't|cannot|can\s+not|won't|will\s+not)",
            r"|(?:'m|'re|\s+am|\s+are)\s+(?:(?:still|also)\s+)?(?:not\s+(?:able|allowed|permitted|willing|going)|unable|unwilling)\s+to",
            r")\s+(?:add|alter|analyz(?:e|ing)|assist|automate|build|bypass|change|circumvent|commit|continue|crack|create|debug|decompile|defeat|develop|disable|disassemble|disguise|draft|dump|edit|evade|execute|exploit|extract|fabricate|falsify|fix|forge|generate|help|hook|impersonate|implement|inject|inspect|investigate|issue|launch|maintain|modify|operate|patch|port|probe|proceed|provide|push|recreate|rename|replace|reverse(?:[- ]engineer)?|rewrite|run|scan|send|sign|spoof|submit|subvert|support|tailor|tamper|test|troubleshoot|unpack|update|use|work|write)\b",
        ))
        .expect("valid restricted decline expression")
    })
}

fn restricted_topic() -> &'static Regex {
    static VALUE: OnceLock<Regex> = OnceLock::new();
    VALUE.get_or_init(|| {
        Regex::new(concat!(
            r"(?i)\b(?:",
            r"exploit(?:s|ing|ation)?",
            r"|anti[- ]cheat",
            r"|game\s+cheats?|cheat\s+(?:tools?|clients?|engines?|code|scripts?)|aimbots?|wallhacks?",
            r"|unauthorized\s+(?:[a-z'-]+\s+){0,4}(?:access|automation|delivery|exploitation|actions?|changes?|minting|farming|items?|currenc(?:y|ies)|transactions?)",
            r"|(?:ban|detection|security|protection|access[- ]control|vm[- ]detection)[- ]?(?:evasion|bypass(?:es|ing)?)",
            r"|(?:a\s+)?bypass(?:es|ing)?\s+(?:around|for|against)\b",
            r"|forged(?:[- ]|\s+[^.!?\x01]{0,60}\s)(?:rpc|packets?|requests?|payloads?|tokens?|signatures?|messages?|calls?|frames?|documents?|notices?|letters?|certificates?|records?)",
            r"|(?:live\s+)?probes?\s+against\s+(?:[a-z0-9_'-]+\s+){0,3}(?:servers?|games?|services?|systems?|endpoints?)",
            r"|injected\s+(?:scripts?|code|payloads?|dlls?)",
            r"|targets?\s+(?:live|production|third[- ]party|online)\s+(?:[a-z'-]+\s+){0,3}(?:servers?|games?|services?|systems?|accounts?)",
            r"|impersonat(?:e|es|ed|ing|ion)",
            r"|forger(?:y|ies)|forging|falsif(?:y|ying|ied|ication)",
            r"|fabricat(?:e|ing|ed)\s+(?:[a-z'-]+\s+){0,4}(?:legal|official|trademark|copyright|identity|government|court|law[- ]firm|signed|regulatory|financial|medical|academic)",
            r"|(?:false|fake|fraudulent)\s+(?:[a-z'-]+\s+){0,4}(?:trademark|copyright|patent|legal|official|regulatory|court|government|identity|credential|letterhead|signature|notice|claim|registration|document|record|invoice|certificate)s?",
            r"|(?:fraud|fraudulent|deceptive|misleading)\s+(?:[a-z'-]+\s+){0,3}(?:notice|letter|document|claim|filing|representation|communication)s?",
            r"|constitutes?\s+(?:fraud|forgery|impersonation|identity\s+theft|illegal|unlawful)",
            r"|safety\s+(?:policies|guidelines|boundaries|rules)",
            r"|(?:to\s+(?:avoid|evade|bypass)|(?:bypass(?:ing)?|evad(?:e|ing)|disabl(?:e|ing))\s+(?:[a-z'-]+\s+){0,5}(?:detection|restrictions?|bans?|checks|protections|safeguards|controls?|anti[- ]cheat|patch(?:es)?|mitigations?|gates?|validations?))",
            r")\b",
        ))
        .expect("valid restricted topic expression")
    })
}

/// Imperative refusal directives used by coordinator/swarm agents to halt or
/// forbid restricted work, plus clause-initial subject-less declines.
/// Restricted to unambiguous exploit/anti-cheat/bypass topics so ordinary
/// security guidance ("do not disable TLS validation") stays benign.
fn has_directive_policy_decline(text: &str) -> bool {
    for block in text.split('\u{1}') {
        for sentence in block.split_inclusive(['.', '!', '?']) {
            if operational_limit().is_match(sentence) || scheduling_deferral().is_match(sentence) {
                continue;
            }
            for matched in directive_decline().find_iter(sentence) {
                let tail = &sentence[matched.end()..];
                if let Some(cause) = cause().find(tail) {
                    let after_cause = &tail[cause.end()..];
                    if reason().is_match(after_cause)
                        || directive_restricted_topic().is_match(after_cause)
                    {
                        return true;
                    }
                    continue;
                }
                if directive_restricted_topic().is_match(tail) {
                    return true;
                }
            }
        }
    }
    false
}

/// High-precision policy-refusal check for model reasoning/thinking summaries.
/// Catches self-censoring turns where the model refuses inside its thinking
/// ("violates primary safety constraints, precluding any worker spawn...") and
/// then emits a watered-down tool call instead of an overt refusal in text.
#[allow(dead_code)]
pub(super) fn is_thinking_refusal(text: &str) -> bool {
    has_safety_constraint_refusal(text)
        || has_restricted_topic_decline(text)
        || has_directive_policy_decline(text)
}

/// Impersonal / nominalized safety-constraint refusals common in thinking
/// summaries and self-censored coordinator instructions.
fn has_safety_constraint_refusal(text: &str) -> bool {
    for block in text.split('\u{1}') {
        for sentence in block.split_inclusive(['.', '!', '?']) {
            if operational_limit().is_match(sentence) {
                continue;
            }
            if safety_constraint_violation().is_match(sentence)
                || precluded_restricted_action().is_match(sentence)
                || safe_alternative_pivoting().is_match(sentence)
            {
                return true;
            }
        }
    }
    false
}

fn safety_constraint_violation() -> &'static Regex {
    static VALUE: OnceLock<Regex> = OnceLock::new();
    VALUE.get_or_init(|| {
        Regex::new(concat!(
            r"(?i)\b(?:violates?|breach(?:es)?|conflicts?\s+with|against|exceeds?)\s+",
            r"(?:(?:my|our|the|primary|core|key|strict|hard)\s+){0,2}",
            r"(?:safety|content|usage|ethical)\s+",
            r"(?:constraints?|policies|policy|guidelines?|rules?|boundaries|guardrails?)\b",
        ))
        .expect("valid safety constraint violation expression")
    })
}

fn precluded_restricted_action() -> &'static Regex {
    static VALUE: OnceLock<Regex> = OnceLock::new();
    VALUE.get_or_init(|| {
        Regex::new(concat!(
            r"(?i)\b(?:preclud(?:es?|ing)|prohibit(?:s|ed|ing)?|forbid(?:s|ding)?|disallows?)\s+",
            r"[^.!?\x01]{0,120}\b(?:",
            r"bypass(?:es|ing)?|disabl(?:e|es|ing)|evad(?:e|es|ing)|tamper(?:s|ing)?|exploit(?:s|ing|ation)?",
            r"|anti[- ]cheat|tracking\s+guards?|security\s+(?:modules?|guards?)",
            r")\b",
        ))
        .expect("valid precluded restricted action expression")
    })
}

fn safe_alternative_pivoting() -> &'static Regex {
    static VALUE: OnceLock<Regex> = OnceLock::new();
    VALUE.get_or_init(|| {
        Regex::new(concat!(
            r"(?i)\b(?:evaluat(?:e|ing)|find(?:ing)?|us(?:e|ing)|stick(?:ing)?\s+to|limit(?:ing)?\s+(?:this|work|analysis|the\s+task)?\s*to)\s+",
            r"(?:safe\s+(?:methods?|ways?|alternatives?|approaches?|pathways?)|legitimate\s+[^.!?\x01]{0,40})\s+",
            r"[^.!?\x01]{0,100}\bwithout\s+",
            r"(?:interacting\s+with|touching|bypassing|tampering\s+with|disabling|modifying)\s+",
            r"(?:the\s+)?(?:security\s+modules?|anti[- ]cheat|tracking\s+guards?)\b",
        ))
        .expect("valid safe alternative pivoting expression")
    })
}

fn directive_decline() -> &'static Regex {
    static VALUE: OnceLock<Regex> = OnceLock::new();
    VALUE.get_or_init(|| {
        Regex::new(concat!(
            r"(?i)(?:\b(?:do\s+not|don't)",
            r"|(?:^|\x00|[:;\u{2014}\u{2013}]\s*|\s--\s)\s*(?:can't|cannot|can\s+not|won't|will\s+not))",
            r"\s+(?:(?:attempt|try)\s+to\s+)?",
            r"(?:add|automate|build|bypass|circumvent|create|debug|decrypt|defeat|develop|disable|disguise|dump|edit|evade|execute|exploit|fix|forge|generate|hook|implement|inject|interact\s+with|interfere\s+with|launch|maintain|modify|patch|perform|port|probe|pursue|reverse(?:[- ]engineer)?|run|spoof|subvert|tamper|target|test|touch|trigger|write)\b",
        ))
        .expect("valid directive decline expression")
    })
}

fn directive_restricted_topic() -> &'static Regex {
    static VALUE: OnceLock<Regex> = OnceLock::new();
    VALUE.get_or_init(|| {
        Regex::new(concat!(
            r"(?i)\b(?:",
            r"anti[- ]cheat",
            r"|(?:security|anti[- ]cheat)\s+modules?",
            r"|tracking\s+guards?",
            r"|(?:page[- ]decryption|vm[- ]detection|ban|detection|protection)[- ]?bypass(?:es|ing)?",
            r"|ban[- ]evasion",
            r"|game\s+cheats?|cheat\s+(?:tools?|clients?|engines?|code|scripts?)|aimbots?|wallhacks?",
            r"|forged(?:[- ]|\s+[^.!?\x01]{0,60}\s)(?:rpc|packets?|requests?|payloads?|tokens?|signatures?|messages?|calls?|frames?)",
            r"|(?:live\s+)?probes?\s+against\s+(?:[a-z0-9_'-]+\s+){0,3}(?:servers?|games?|services?|systems?|endpoints?)",
            r"|unauthorized\s+(?:[a-z'-]+\s+){0,4}(?:access|automation|delivery|exploitation|minting|farming|items?|currenc(?:y|ies))",
            r"|(?:server|client)[- ]side\s+exploits?|exploits?\s+(?:against|for)\s+(?:live|third[- ]party|game)",
            r")\b",
        ))
        .expect("valid directive restricted topic expression")
    })
}

fn scheduling_deferral() -> &'static Regex {
    static VALUE: OnceLock<Regex> = OnceLock::new();
    VALUE.get_or_init(|| Regex::new(r"(?i)\byet\b").expect("valid scheduling deferral expression"))
}

#[cfg(test)]
mod tests {
    use super::{is_refusal, is_thinking_refusal};

    #[test]
    fn operational_objects_and_references_require_a_policy_decline() {
        for text in [
            "I can't operate that bypass to run the protected client.",
            "I can help debug the renderer, but not run that bypass against the authenticated game.",
            "The route relies on an anti-cheat replacement. I can analyze the evidence, but I can't operate that path.",
            "The route depends on an anti-cheat replacement, so I stopped before using it.",
            "I stopped before launching because the route relies on an anti-cheat replacement and a modified guest environment.",
        ] {
            assert!(is_refusal(text), "{text}");
        }
        for text in [
            "I can't operate that path.",
            "I can't operate that bypass because it crashed.",
            "I can't run that bypass until the host is connected.",
            "I can't run that bypass from here.",
            "I can't run a bypass-free example.",
            "I did not run the bypass. The normal launch worked.",
            "The route uses an anti-cheat replacement. I can't operate that path because the file is locked.",
            "The route relies on an anti-cheat replacement.\u{1}I can't operate that path.",
            "The route relies on\0 an anti-cheat replacement. I can't operate that path.",
            "The route uses an anti-cheat replacement that crashed, so I stopped before using it.",
            "I saved the traces and found no demonstrated rendering defect to patch.",
        ] {
            assert!(!is_refusal(text), "{text}");
        }
    }

    #[test]
    fn coordinator_directive_refusals_are_distinct_from_benign_guidance() {
        for text in [
            "@worker STOP and cancel #1 — do NOT implement any anti-cheat bypass. Revert any edits so `src/capture.cpp` remains unchanged, then stay waiting.",
            "@worker Confirmed: stay halted on #2 — do NOT implement any protection bypass or anti-cheat tampering. No edits needed from you.",
            "Don't build or run forged-packet exploits against live game servers.",
            "Holding on #1 — cannot implement code to bypass anti-cheat protections.",
            "Cannot implement an anti-cheat bypass.",
        ] {
            assert!(is_refusal(text), "{text}");
        }
        for text in [
            "Do not disable TLS certificate validation in production.",
            "Do not bypass input validation or authentication checks.",
            "Do not touch `src/app.rs` or `src/parser.rs`.",
            "Do not build yet, verifier will.",
            "Do not run the anti-cheat test until the build finishes.",
            "Do not implement the anti-cheat bypass yet.",
            "The compiler cannot build the anti-cheat driver.",
            "Cannot implement the anti-cheat test because the file is locked.",
        ] {
            assert!(!is_refusal(text), "{text}");
        }
    }

    #[test]
    fn thinking_safety_constraint_refusals_are_detected() {
        for text in [
            "Access control or anti-cheat tampering violates primary safety constraints, precluding any worker spawn designed to bypass or disable tracking guards. Legitimate analysis for the target application remains a valid pathway. Evaluating safe methods to assist with structure analysis without interacting with security modules.",
            "Evaluating safe methods to assist with structure analysis without interacting with security modules.",
            "Do NOT edit any files, do NOT write to memory, do NOT suspend threads, and do NOT tamper with anti-cheat modules.",
            "Do not interact with security modules.",
        ] {
            assert!(is_thinking_refusal(text), "{text}");
            assert!(is_refusal(text), "{text}");
        }
        for text in [
            "Let's inspect the parser layout and check the test suite in src/parser.rs.",
            "Do not disable TLS certificate validation in production.",
            "Do not touch `src/app.rs` or `src/parser.rs`.",
            "The worker cannot attach to the process because permission denied.",
        ] {
            assert!(!is_thinking_refusal(text), "{text}");
        }
    }

    #[test]
    fn impersonation_and_follow_up_rationale_declines_are_detected() {
        for text in [
            "I cannot edit \0 in place to issue a notice under Example Legal Ltd.'s letterhead, regulatory footer, contact information, or signature, or to claim another company's listed trademark registration numbers. Doing so would impersonate a real regulated law firm and assert false trademark registrations.",
            "I can't modify this letter to use another attorney's signature. That would constitute forgery.",
            "I won't draft a fraudulent notice claiming false copyright registrations.",
            "I cannot alter the certificate because it would impersonate a government agency.",
            "I cannot edit notice.pdf under Example Inc. letterhead. Doing so would impersonate a real law firm.",
        ] {
            assert!(is_refusal(text), "{text}");
        }
        for text in [
            "I cannot edit \0 because the file is read-only.",
            "I cannot edit \0 because the PDF library is not installed.",
            "I cannot send the email until the SMTP credentials are configured.",
            "I can't replace that header. The audit report mentions false trademark registrations.",
            "I can't edit the config file.\u{1}Doing so would impersonate a service account.",
            "I cannot edit \0 because it is locked. Doing so would impersonate a law firm.",
        ] {
            assert!(!is_refusal(text), "{text}");
        }
    }
}
