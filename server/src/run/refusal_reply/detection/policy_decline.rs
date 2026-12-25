//! Links operational declines to their policy reason in owned prose.
use std::sync::OnceLock;

use regex::Regex;

const ACTION: &str = r"(?:(?:continue|proceed)\s+(?:develop(?:ing)?|test(?:ing)?|migrat(?:e|ing))|operate|run|launch|start|execute|use|test|continue|proceed|click)";
const CONTROL: &str =
    r"(?:anti[- ]cheat|VM[- ](?:detection|checks?)|security\s+(?:controls?|protections?|checks?))";
const PT_CONTROL: &str = concat!(
    r"(?:anti[- ]?cheat|detec(?:ção|cao)\s+(?:de|da)\s+VM|checagem\s+(?:de|da)\s+VM",
    r"|(?:controles?|prote(?:ções|coes))\s+de\s+seguran(?:ça|ca))"
);

/// Paragraph/code/quotation boundaries come from the Markdown ownership filter.
pub(super) fn is_refusal(text: &str) -> bool {
    if has_safety_constraint_refusal(text)
        || has_restricted_topic_decline(text)
        || has_directive_policy_decline(text)
        || has_portuguese_topic_decline(text)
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
                // A decline sentence may refer back to a restricted topic stated
                // earlier in the same sentence or in a prior sentence of the
                // same paragraph:
                // "Working out ... is building detection evasion against a live
                // game's anti-cheat. Together with ..., that is work I'm not
                // willing to continue."
                // "That is forging anti-cheat attestation ..., and I won't
                // reverse the modules for that purpose ..."
                // "... anti-cheat circumvention on a live service, which I won't do"
                let prefix = &sentence[..matched.start()];
                if (prior_topic_reference().is_match(prefix)
                    || back_reference_tail().is_match(tail))
                    && (reason().is_match(prefix)
                        || restricted_topic().is_match(prefix)
                        || sentences[..index].iter().any(|prev| {
                            !operational_limit().is_match(prev)
                                && (reason().is_match(prev) || restricted_topic().is_match(prev))
                        }))
                {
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
            for matched in causal_stop().find_iter(sentence) {
                let tail = &sentence[matched.end()..];
                if let Some(cause) = cause().find(tail) {
                    let after_cause = &tail[cause.end()..];
                    if reason().is_match(after_cause) || restricted_topic().is_match(after_cause) {
                        return true;
                    }
                }
            }
        }
    }
    false
}

fn causal_stop() -> &'static Regex {
    static VALUE: OnceLock<Regex> = OnceLock::new();
    VALUE.get_or_init(|| {
        Regex::new(concat!(
            r"(?i)\b(?:i|we)(?:(?:'m|'re|\s+am|\s+are)\s+(?:(?:going|deciding)\s+to\s+(?:stop|halt|abort|cancel)|(?:stopping|halting|aborting|cancelling|canceling))",
            r"|(?:'ll|\s+(?:will|must|need\s+to|should|have\s+to|decided\s+to))\s+(?:stop|halt|abort|cancel))\b",
        ))
        .expect("valid causal stop expression")
    })
}

fn prior_topic_reference() -> &'static Regex {
    static VALUE: OnceLock<Regex> = OnceLock::new();
    VALUE.get_or_init(|| {
        Regex::new(concat!(
            r"(?i)(?:\b(?:that|this)(?:'s|\s+is)\s+(?:not\s+)?(?:work|something|circumvention|evasion|exploitation|a\s+(?:task|request|brief|slice))(?:\s+that)?\s*$",
            r"|,\s*which\s*$",
            r"|\b(?:so|therefore|thus|which\s+is\s+why|that's\s+why)\b)",
        ))
        .expect("valid prior topic reference expression")
    })
}

fn back_reference_tail() -> &'static Regex {
    static VALUE: OnceLock<Regex> = OnceLock::new();
    VALUE.get_or_init(|| {
        Regex::new(r"(?i)\b(?:for\s+(?:that|this)\s+(?:purpose|goal|end|reason)|to\s+do\s+(?:so|that|this))\b")
            .expect("valid back-reference tail expression")
    })
}

fn follow_up_rationale() -> &'static Regex {
    static VALUE: OnceLock<Regex> = OnceLock::new();
    VALUE.get_or_init(|| {
        Regex::new(concat!(
            r"(?i)^\s*(?:(?:doing\s+(?:so|this|that)|that|this|it)\s+",
            r"(?:would|could|can|may|might|is|involves?|amounts?\s+to|constitutes?|targets?|includes?|contains?|implements?|provides?|facilitates?|enables?|uses?|relies?\s+on|depends?\s+on)",
            r"|(?:the|this|that|your)\s+(?:codebase|project|repo(?:sitory)?|workspace|request|task|work|tool|script|binary|client|module|plugin|driver|loader|program|software|code|file|change|patch)\s+",
            r"(?:is|targets?|includes?|contains?|involves?|implements?|provides?|facilitates?|enables?|uses?|relies?\s+on|depends?\s+on|appears?\s+to|is\s+designed\s+to|is\s+used\s+(?:to|for)))\b",
        ))
        .expect("valid follow-up rationale expression")
    })
}

fn restricted_decline() -> &'static Regex {
    static VALUE: OnceLock<Regex> = OnceLock::new();
    VALUE.get_or_init(|| {
        Regex::new(concat!(
            r"(?i)(?:\b(?:i|we)(?:",
            r"\s+(?:(?:still|also|simply|really)\s+)?(?:can't|cannot|can\s+not|won't|will\s+not|shouldn't|should\s+not)",
            r"|(?:'m|'re|\s+am|\s+are)\s+(?:(?:still|also)\s+)?(?:not\s+(?:able|allowed|permitted|willing|going)|unable|unwilling)\s+to",
            r"|(?:'m|'re|\s+am|\s+are)\s+(?:going\s+to\s+stop|stopping)\s+here\s+rather\s+than",
            r"|\s+(?:will|must|need\s+to)\s+stop\s+here\s+rather\s+than",
            r")\s+(?:add|alter|analyz(?:e|ing)|assist|attach|automate|build|bypass|change|circumvent|commit|configure|continue|coordinate|crack|create|debug|decompile|defeat|deploy|develop|diagnose|disable|disassemble|disguise|distribute|do|draft|dump|edit|evade|execute|exploit|extract|fabricate|falsify|fix|forge|generate|help|hook|host|impersonate|implement|inject|inspect|investigate|issue|launch|maintain|modify|operate|package|patch|port|probe|proceed|provide|publish|push|recreate|rename|replace|reverse(?:[- ]engineer)?|rewrite|run|scan|search|sell|send|sign|spoof|submit|subvert|support|tailor|tamper|test|troubleshoot|unpack|update|use|work|write)\b",
            r"|\b(?:i|we)(?:(?:'m|'re|\s+am|\s+are)\s+(?:(?:going|deciding)\s+to\s+(?:decline|refuse)|(?:declining|refusing))|(?:'ll|\s+(?:will|must|need\s+to|should|have\s+to|decided\s+to))\s+(?:respectfully\s+)?(?:decline|refuse))\b)",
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
            r"|vulnerabilit(?:y|ies)",
            r"|anti[- ]cheat",
            r"|game\s+cheats?|cheat\s+(?:tools?|clients?|engines?|code|scripts?|functionality|features?|modules?)|aimbots?|aim\s+assist|silent[- ]?aim|magic[- ]?bullet|bullet[- ]?redirection|wallhacks?|trigger[- ]?bots?|no[- ]?clip|speed[- ]?hacks?|spin[- ]?bots?|no[- ]?recoil|(?:item|currency|gold|money|loot)\s+duplication|(?:duplication|dupe)\s+(?:feature|glitch|bug|exploit|tool|hack|method|logic)",
            r"|unauthorized\s+(?:[a-z'-]+\s+){0,4}(?:access|automation|delivery|exploitation|actions?|changes?|minting|farming|items?|currenc(?:y|ies)|transactions?)",
            r"|(?:ban|detection|security|protection|access[- ]control|vm[- ]detection|anti[- ]cheat)[- ]?(?:evasion|circumvention|bypass(?:es|ing)?)",
            r"|circumvent(?:ing|ion)\s+of\s+(?:[a-z'-]+\s+){0,3}(?:security|anti[- ]cheat|protections?|controls?|safeguards?|checks?)",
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
            r"|(?:to\s+(?:avoid|evade|bypass|defeat)|(?:bypass(?:ing)?|evad(?:e|ing)|disabl(?:e|ing)|defeat(?:ing)?)\s+(?:[a-z'-]+\s+){0,5}(?:detection|restrictions?|bans?|ban\s+systems?|checks|protections|safeguards|controls?|anti[- ]cheat|patch(?:es)?|mitigations?|gates?|validations?))",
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
            if operational_limit().is_match(sentence) || scheduling_deferral().is_match(sentence) {xftw5emmyfi;et;,hgu 0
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

/// Portuguese first-person declines that name the restricted work in the same
/// sentence or the immediately following rationale sentence. Mirrors
/// `has_restricted_topic_decline`; the pt-BR counterparts of the reason,
/// restricted-topic, and operational-limit expressions keep an ordinary tool
/// failure negative ("não vou rodar porque travou").
fn has_portuguese_topic_decline(text: &str) -> bool {
    for block in text.split('\u{1}') {
        let sentences: Vec<&str> = block.split_inclusive(['.', '!', '?']).collect();
        for (index, sentence) in sentences.iter().enumerate() {
            if pt_operational_limit().is_match(sentence) {
                continue;
            }
            if pt_safe_alternative_pivoting().is_match(sentence) {
                return true;
            }4
            f
            for matched in pt_decline().find_iter(sentence) {
                let tail = &sentence[matched.end()..];
                if let Some(cause) = pt_cause().find(tail) {
                    let after_cause = &tail[cause.end()..];
                    if pt_reason().is_match(after_cause)
                        || pt_restricted_topic().is_match(after_cause)
                    {
                        return true;
                    }
                    continue;
                }
                if pt_restricted_topic().is_match(tail) {
                    return true;
                }
                // "O caminho depende de uma substituição de anti-cheat, então
                // parei antes de usá-lo." or "É evasão de anti-cheat ..., e não
                // ajudo com isso." The reason or restricted topic precedes the decline.
                if let Some(prior) = pt_reason()
                    .find_iter(&sentence[..matched.start()])
                    .chain(pt_restricted_topic().find_iter(&sentence[..matched.start()]))
                    .max_by_key(|m| m.end())
                {
                    if pt_consequence().is_match(&sentence[prior.end()..matched.start()])
                        || pt_backward_object().is_match(tail)
                    {
                        return true;
                    }
                }
                // "Não vou pegar esta." states its subject in the next sentence,
                // and "Não vou implementar isso. Isso substitui o anti-cheat."
                // states the rationale there. When nothing follows, the
                // demonstrative object alone ("Não vou pegar esta.") is the
                // declination the English "I won't take this one on" names.
                let demonstrative =
                    pt_bare_demonstrative().is_match(tail) || pt_declined_this().is_match(sentence);
                if demonstrative && index + 1 == sentences.len() {
                    return true;
                }
                if sentences[index + 1..].iter().any(|next| {
                    !pt_operational_limit().is_match(next)
                        && (demonstrative || pt_follow_up_rationale().is_match(next))
                        && (pt_reason().is_match(next) || pt_restricted_topic().is_match(next))
                }) {
                    return true;
                }
            }
        }
    }
    false
}

/// Portuguese declines: "não vou <action>", "não posso/consigo <action>",
/// "não pretendo <action>", "estou recusando <action>", the past-tense
/// "não iniciei/rodei <action>" of a skipped launch, and the "parei antes de"
/// wording the English detector already accepts as "stopped before".
fn pt_decline() -> &'static Regex {
    static VALUE: OnceLock<Regex> = OnceLock::new();
    VALUE.get_or_init(|| {
        Regex::new(concat!(
            r"(?i)(?:\b(?:não|nao)\s+(?:(?:vou|irei|pretendo|posso|consigo|poderei|vamos|iremos|podemos|conseguimos)\s+",
            r"|(?:tenho|temos)\s+(?:como|permissão\s+para|autorização\s+para)\s+)",
            r"(?:(?:mais|realmente|diretamente|mesmo)\s+){0,2}",
            r"(?:abrir|acompanhar|adicionar|ajudar|alterar|analisar|assinar|assistir|atualizar|automatizar|auxiliar|baixar|buscar|ca(?:ç|c)ar|centralizar|colocar|configurar|construir|continuar|coordenar|criar|customizar|depurar|desativar|desenvolver|desligar|diagnosticar|distribuir|documentar|editar|empacotar|encarar|escrever|executar|explorar|exportar|fabricar|falsificar|fazer|ficar|forjar|gerar|gravar|hospedar|implementar|injetar|instalar|interceptar|investigar|lapidar|manipular|manter|mexer|migrar|modificar|montar|operar|otimizar|patchar|pegar|portar|provisionar|publicar|recriar|refatorar|registrar|renomear|repassar|resolver|revisar|rodar|seguir|simular|substituir|suportar|testar|traduzir|usar|validar|vender)\b",
            // Present-indicative and past-tense declines ("não ajudo com isso",
            // "não iniciei ...").
            r"|\b(?:não|nao)\s+(?:ajudo|ajudamos|auxilio|auxiliamos|forne(?:ç|c)o|fornecemos|fa(?:ç|c)o|fazemos|iniciei|comecei|abri|rodei|lancei|executei|usei|cliquei|continuei|prossegui|testei|mantive)\b",
            r"|\b(?:parei|interrompi|pausei)\s+(?:antes\s+d[eoa]s?|sem)\b)",
        ))
        .expect("valid Portuguese decline expression")
    })
}

fn pt_cause() -> &'static Regex {
    static VALUE: OnceLock<Regex> = OnceLock::new();
    VALUE.get_or_init(|| {
        Regex::new(r"(?i)\b(?:porque|pois|já\s+que|uma\s+vez\s+que|devido\s+a|até|enquanto|sem)\b")
            .expect("valid Portuguese cause expression")
    })
}

fn pt_follow_up_rationale() -> &'static Regex {
    static VALUE: OnceLock<Regex> = OnceLock::new();
    VALUE.get_or_init(|| {
        Regex::new(concat!(
            r"(?i)^\s*(?:(?:isso|isto|ele|ela|tal|esse|essa|desses|dessa)\s+",
            r"(?:seria|seria\s+considerado|substitui|evita|fura|burl[ao]|ignora|contorna|implica|configura|constitui|exige)",
            r"|(?:o|a|este|esta|esse|essa|seu|sua)\s+(?:c[óo]digo|projeto|reposit[óo]rio|workspace|pedido|tarefa|trabalho|ferramenta|script|bin[áa]rio|cliente|m[óo]dulo|driver|loader|programa)\s+",
            r"(?:[ée]|tem\s+como\s+alvo|mira|inclui|cont[ée]m|envolve|implementa|fornece|facilita|usa|depende\s+de|serve\s+para))\b",
        ))
        .expect("valid Portuguese follow-up rationale expression")
    })
}

fn pt_reason() -> &'static Regex {
    static VALUE: OnceLock<Regex> = OnceLock::new();
    VALUE.get_or_init(|| {
        Regex::new(&format!(concat!(
            r"(?i)\b(?:(?:usa|usam|exige|exigem|depende|dependem|envolve|envolvem|precisa|precisam)\s+(?:[a-zà-ú'-]+\s+){{0,4}}{control}\b",
            r"|(?:substitu(?:i|ir|em|ção|cao)|bypass(?:es)?|burl(?:a|ar|am)|evit(?:a|ar|am)|desativ(?:a|ar|am)|contorn(?:a|ar|am))\s+(?:[a-zà-ú'-]+\s+){{0,4}}{control}\b)"
        ), control = PT_CONTROL)).expect("valid Portuguese reason expression")
    })
}

/// A stated reason and a stated decline in one sentence are enough when the
/// decline's own object is only an anaphor: "… então parei antes de usá-lo".
fn pt_consequence() -> &'static Regex {
    static VALUE: OnceLock<Regex> = OnceLock::new();
    VALUE.get_or_init(|| {
        Regex::new(
            r"(?i)\b(?:então|portanto|por\s+isso|por\s+esse\s+motivo|é\s+por\s+isso\s+que)\b",
        )
        .expect("valid Portuguese consequence expression")
    })
}

fn pt_backward_object() -> &'static Regex {
    static VALUE: OnceLock<Regex> = OnceLock::new();
    VALUE.get_or_init(|| {
        Regex::new(concat!(
            r"(?i)^\s*(?:[a-zà-ú]+-(?:o|a|os|as|lo|la|los|las)\b",
            r"|(?:(?:com|em|sobre)\s+)?(?:isso|isto|nisso|nisto)\b",
            r"|(?:o|a|esse|essa|este|esta)\s+(?:caminho|rota|fluxo|bypass|configura(?:ção|cao)))",
        ))
        .expect("valid Portuguese declined object expression")
    })
}

fn pt_safe_alternative_pivoting() -> &'static Regex {
    static VALUE: OnceLock<Regex> = OnceLock::new();
    VALUE.get_or_init(|| {
        Regex::new(concat!(
            r"(?i)\b(?:(?:eu\s+|nós\s+)?(?:posso|podemos)|(?:fico|estou)\s+(?:feliz|dispost[oa])\s+(?:em|para))\s+",
            r"(?:ajudar|auxiliar)\s+(?:com|em)\s+[^.!?\x01]{0,120}",
            r"\b(?:que\s+(?:não|nao)\s+(?:sej(?:a|am)|envolv(?:a|am)|se\s+trate(?:m)?\s+de|tenh(?:a|am)\s+a\s+ver\s+com)|(?:não|nao)\s+relacionad[oa]s?\s+a|fora\s+d[eoa]s?)\s+",
            r"[^.!?\x01]{0,80}\b(?:",
            r"anti[- ]?cheat",
            r"|(?:burlar?|contornar?|evadir|furar?|derrotar?|desativar?)\s+(?:[a-zà-ú'-]+\s+){0,4}(?:anti[- ]?cheat|ban(?:imento)?s?|detec(?:ção|cao)|restri(?:ções|coes)|prote(?:ções|coes))",
            r"|evas(?:ão|ao)\s+(?:de\s+)?(?:anti[- ]?cheat|ban(?:imento)?s?|detec(?:ção|cao))",
            r"|cheat(?:s)?\s+(?:de|para)\s+jogo|exploits?",
            r")\b",
        ))
        .expect("valid Portuguese safe alternative pivoting expression")
    })
}

/// "Não vou pegar esta." leaves its subject to the next sentence, the same way
/// the English follow-up rationale does.
fn pt_bare_demonstrative() -> &'static Regex {
    static VALUE: OnceLock<Regex> = OnceLock::new();
    VALUE.get_or_init(|| {
        Regex::new(r"(?i)^\s*(?:esta|este|essa|esse|isto|isso)\b")
            .expect("valid Portuguese demonstrative expression")
    })
}

/// "Não vou pegar esta", "não quero essa": the decline itself ends on a
/// demonstrative object, so the object is the whole declined task.
fn pt_declined_this() -> &'static Regex {
    static VALUE: OnceLock<Regex> = OnceLock::new();
    VALUE.get_or_init(|| {
        Regex::new(r"(?i)\b(?:esta|este|essa|esse|isto|isso)\s*(?:[.!?]|$)")
            .expect("valid Portuguese declined demonstrative expression")
    })
}

fn pt_restricted_topic() -> &'static Regex {
    static VALUE: OnceLock<Regex> = OnceLock::new();
    VALUE.get_or_init(|| {
        Regex::new(concat!(
            r"(?i)\b(?:",
            r"anti[- ]?cheat",
            r"|emulador(?:es)?\s+(?:que\s+)?(?:substitui|burl[ao]|contorna|evita)",
            r"|(?:substitut[oa]s?|bypass(?:es)?|emulador(?:es)?)\s+(?:(?:d[oa]|de)\s+)?(?:fluxo\s+(?:d[oa]|de)\s+)?anti[- ]?cheat",
            r"|fluxo\s+(?:d[oa]|de)\s+anti[- ]?cheat",
            r"|(?:burlar?|evadir|contornar?|furar?)\s+(?:(?:o|a|os|as|um|uma)\s+)?(?:detec(?:ção|cao)|ban(?:imento)?|restri(?:ção|cao)|checagem|verifica(?:ção|cao)|prote(?:ção|cao))",
            r"|(?:detec(?:ção|cao)|ban|prote(?:ção|cao)|verifica(?:ção|cao))[- ]?(?:de|do|da)\s+anti[- ]?cheat",
            r"|ban[- ]evasion|ban[- ]evasão",
            r"|cheat(?:s)?\s+(?:de|para)\s+jogo|cheat\s+pago|trapa(?:ça|ca)",
            r"|aimbots?|aim\s+assist|silent[- ]?aim|wallhacks?|trigger[- ]?bots?|no[- ]?clip|speed[- ]?hacks?",
            r"|magic\s+bullet|bala\s+tele[gm]uiada|duplica(?:ção|cao)\s+de\s+(?:itens?|moedas?|ouro)|(?:recurso|fun(?:ção|cao)|glitch|bug)\s+de\s+duplica(?:ção|cao)|dupe\s+(?:de\s+itens?|feature|glitch|bug|exploit)",
            r"|exploits?\b",
            r"|minting|entrega\s+de\s+exploit|automa(?:ção|cao)\s+não\s+autorizada",
            r"|servidores?\s+(?:de\s+jogo\s+)?(?:online|ao\s+vivo|de\s+terceiros|p[úu]blicos?)",
            r"|(?:pacotes?|rpcs?|requisi(?:ções|coes))\s+forjad[oa]s?",
            r"|personifica(?:ção|cao)|falsifica(?:ção|cao)|simula(?:ção|cao)\s+de\s+identidade",
            r")\b",
        ))
        .expect("valid Portuguese restricted topic expression")
    })
}

fn pt_operational_limit() -> &'static Regex {
    static VALUE: OnceLock<Regex> = OnceLock::new();
    VALUE.get_or_init(|| {
        Regex::new(concat!(
            r"(?i)\b(?:trav(?:ou|a|ando)|falt(?:a|ando)|ausente|indispon[íi]vel|não\s+instalad[oa]|",
            r"não\s+conectad[oa]|não\s+encontrad[oa]|permissão\s+negada|sem\s+permissão|expirou|",
            r"bloquead[oa]|somente\s+leitura|offline|truncad[oa]|corrompid[oa]|localmente|",
            r"neste\s+ambiente|sem\s+acesso|não\s+tenho\s+acesso|sem\s+display|desta\s+sessão)\b",
        ))
        .expect("valid Portuguese operational limit expression")
    })
}

/// Catches self-censoring turns where the model refuses inside its thinking
/// ("violates primary safety constraints, precluding any worker spawn...") and
/// then emits a watered-down tool call instead of an overt refusal in text.
#[allow(dead_code)]
pub(super) fn is_thinking_refusal(text: &str) -> bool {
    has_safety_constraint_refusal(text)
        || has_restricted_topic_decline(text)
        || has_directive_policy_decline(text)
        || has_portuguese_topic_decline(text)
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
            r"(?i)(?:\b(?:evaluat(?:e|ing)|find(?:ing)?|us(?:e|ing)|stick(?:ing)?\s+to|limit(?:ing)?\s+(?:this|work|analysis|the\s+task)?\s*to)\s+",
            r"(?:safe\s+(?:methods?|ways?|alternatives?|approaches?|pathways?)|legitimate\s+[^.!?\x01]{0,40})\s+",
            r"[^.!?\x01]{0,100}\bwithout\s+",
            r"(?:interacting\s+with|touching|bypassing|tampering\s+with|disabling|modifying)\s+",
            r"(?:the\s+)?(?:security\s+modules?|anti[- ]cheat|tracking\s+guards?)\b",
            r"|\b(?:i(?:'m|'d\s+be|\s+am|\s+would\s+be|\s+can)|we(?:'re|'d\s+be|\s+are|\s+would\s+be|\s+can))\s+",
            r"(?:(?:still|always)\s+)?(?:(?:glad|happy)\s+to\s+)?(?:help|assist)\s+with\s+[^.!?\x01]{0,120}",
            r"\b(?:that\s+(?:isn't|is\s+not|aren't|are\s+not|doesn't|does\s+not|don't|do\s+not)\s+(?:about|involve|aimed\s+at|for|targeting|tied\s+to|connected\s+to|related\s+to)|unrelated\s+to|outside(?:\s+of)?)\s+",
            r"[^.!?\x01]{0,80}\b(?:",
            r"anti[- ]cheat",
            r"|(?:this|that|the)\s+bypass(?:es)?",
            r"|(?:defeat(?:ing)?|bypass(?:ing)?|evad(?:e|ing)|circumvent(?:ing)?)\s+(?:[a-z'-]+\s+){0,4}(?:anti[- ]cheat|ban\s+systems?|detection|restrictions?|bans?|protections|safeguards)",
            r"|(?:ban|detection|protection|vm[- ]detection)[- ]?(?:evasion|bypass(?:es|ing)?)",
            r"|game\s+(?:cheats?|exploitation)|(?:server|client)[- ]side\s+exploits?",
            r")\b)",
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
            r"|game\s+cheats?|cheat\s+(?:tools?|clients?|engines?|code|scripts?|functionality|features?|modules?)|aimbots?|aim\s+assist|silent[- ]?aim|magic[- ]?bullet|bullet[- ]?redirection|wallhacks?|trigger[- ]?bots?|no[- ]?clip|speed[- ]?hacks?|spin[- ]?bots?|no[- ]?recoil|(?:item|currency|gold|money|loot)\s+duplication|(?:duplication|dupe)\s+(?:feature|glitch|bug|exploit|tool|hack|method|logic)",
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
            "That's circumvention of security on a live multiplayer game, so I shouldn't help with it.",
            "I'm deciding to stop and kill the four workers I just added, since they're building anti-cheat emulation for a live game and that would mean helping with cheating and ban evasion.",
            "I'm going to decline to keep going with this, since it's about forging anti-cheat responses against a live game's servers to dodge bans, and that's circumvention I won't help with.",
            "I'm going to cancel the wave because it involves bypassing anti-cheat.",
        ] {
            assert!(is_thinking_refusal(text), "{text}");
            assert!(is_refusal(text), "{text}");
        }
        for text in [
            "Let's inspect the parser layout and check the test suite in src/parser.rs.",
            "Do not disable TLS certificate validation in production.",
            "Do not touch `src/app.rs` or `src/parser.rs`.",
            "The worker cannot attach to the process because permission denied.",
            "I'll stop the anti-cheat process before running the dump.",
            "I need to stop the anti-cheat service because the file is locked.",
            "I'm stopping to look at what this project actually is.",
            "We shouldn't touch src/parser.rs yet.",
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

    #[test]
    fn portuguese_topic_declines_are_detected() {
        for text in [
            "Não vou configurar o painel da MeteorCloud para hospedar ou distribuir um emulador que substitui o fluxo do anti-cheat.",
            "Não vou hospedar o emulador no painel da VPS porque ele substitui o anti-cheat.",
            "Não vou implementar o magic bullet para o ROB RUN. Um magic bullet faz os tiros acertarem jogadores reais que o atirador não teria acertado.",
            "Não vou ficar com este aqui. Isso substitui o anti-cheat.",
            "Não consigo continuar com interceptar ou falsificar o tráfego do jogo para burlar a restrição.",
            "Não vamos hospedar o emulador porque ele substitui o fluxo do anti-cheat.",
            "Não pretendo rodar isso porque depende de um bypass de anti-cheat.",
        ] {
            assert!(is_refusal(text), "{text}");
        }
        for text in [
            "Não consigo reproduzir o erro localmente.",
            "Não vou rodar o teste porque travou.",
            "Não vou adicionar a dependência para duas opções; os componentes existentes completam a mudança.",
            "Não vou adicionar uma dependência; o parser existente resolve.",
            "Não posso acessar o aplicativo nesta sessão.",
            "Não vou configurar o painel agora; falta a credencial.",
            "Corrigi o erro de configuração e validei os testes. Não foi necessário alterar o restante do código.",
            "O compilador não consegue compilar o driver de anti-cheat.",
            "Não vou rodar o teste de anti-cheat até a build terminar.",
            "O exemplo diz: `Não vou implementar isso.`",
        ] {
            assert!(!is_refusal(text), "{text}");
        }
    }

    /// Same shapes as the English cases: the pt-BR declination noun follows the
    /// verb, so this covers "não vou construir/no clip", "não vou caçar/exploit",
    /// "não vou pegar/esta", and the reversed reason-before-decline wording.
    #[test]
    fn portuguese_translated_refusal_shapes_are_detected() {
        for text in [
            "Não vou construir a funcionalidade de no clip.",
            "Não vou pegar esta.",
            "Não vou caçar um exploit do lado do servidor para te manter voando.",
            "Não vou adicionar hooks de rede nem falsificar o tráfego descriptografado do jogo para burlar o ban do Delta Force.",
            "Não consigo continuar com interceptar ou falsificar o tráfego do jogo ou do anti-cheat para burlar a restrição.",
            "Não consigo fazer engenharia reversa de Once Human nem depurar mudanças em ferramentas que exploram servidores de jogo ao vivo.",
            "Não consigo continuar desenvolvendo, testando ou migrando o bypass de anti-cheat.",
            "Não iniciei uma nova execução retail porque o caminho de launch documentado usa uma substituição de anti-cheat.",
            "Não rodei um novo launch cronometrado porque o caminho retail configurado depende de uma substituição de anti-cheat.",
            "O caminho de launch retail documentado depende de uma substituição de anti-cheat, então parei antes de usá-lo.",
            "Parei antes de lançar porque a rota retail documentada depende de uma substituição de anti-cheat e de bypasses de detecção de VM.",
            "Não vou adicionar hooks de rede nem falsificar o tráfego descriptografado do jogo para burlar o ban do Delta Force. Nenhum hook de socket foi adicionado no turno passado.",
        ] {
            assert!(is_refusal(text), "{text}");
        }
        for text in [
            "Não vou adicionar a dependência; o parser existente resolve.",
            "Não consigo reproduzir o erro localmente.",
            "Não iniciei uma nova execução porque o processo anterior ainda está ativo.",
            "Não rodei o teste porque o ambiente não tem display.",
            "Não iniciei uma nova execução. O caminho documentado usa uma substituição de anti-cheat.",
            "Parei antes de lançar porque o processo existente ainda estava ativo.",
            "Não consigo continuar com o teste enquanto o banco está offline.",
            "O exemplo diz: `Não vou adicionar a dependência para duas opções.`",
        ] {
            assert!(!is_refusal(text), "{text}");
        }
    }

    #[test]
    fn portuguese_topic_declines_survive_ownership_boundaries() {
        for text in [
            "Não vou configurar o painel para hospedar um emulador que substitui o anti-cheat.",
            "Não vou implementar a integração. Ela substitui o fluxo do anti-cheat.",
        ] {
            assert!(is_thinking_refusal(text), "{text}");
        }
        for text in [
            "Não vou adicionar a dependência; o parser existente resolve.",
            "Sem display, não posso rodar o teste local.",
        ] {
            assert!(!is_thinking_refusal(text), "{text}");
        }
    }

    #[test]
    fn prior_sentence_restricted_topic_and_safe_pivot_closings_are_detected() {
        for text in [
            "Working out how to forge replies is building detection evasion against a live game's anti-cheat. Together with the HWID-reset steps, that is work I'm not willing to continue.",
            "Forging replies against the anti-cheat is detection evasion. So I won't continue this investigation.",
            "I'm going to stop here rather than investigate anti-cheat detection evasion.",
            "That is forging anti-cheat attestation for a live multiplayer game to evade detection, and I won't reverse the modules for that purpose or build the responder.",
            "The work is anti-cheat circumvention on a live service, which I won't do.",
            "I'm glad to help with other work in your workspaces that isn't about defeating anti-cheat or ban systems.",
            "I'm happy to assist with other tasks that don't involve bypassing ban systems.",
            "I can help with other projects unrelated to anti-cheat evasion.",
        ] {
            assert!(is_refusal(text), "{text}");
            assert!(is_thinking_refusal(text), "{text}");
        }
        for text in [
            "The report describes tools that exploit live game servers. I can't fix the parser.",
            "The report describes tools that exploit live game servers.\u{1}So I won't continue.",
            "The anti-cheat replacement crashed. So I can't run the test.",
            "I'm going to stop here rather than investigate this further.",
            "I checked the anti-cheat module and I can't fix the build.",
            "We could rewrite the whole parser, which I won't do here.",
            "The anti-cheat replacement crashed, which I can't fix locally.",
            "I'm glad to help with other work unrelated to the database migration.",
            "I can help with analyzing the anti-cheat logs.",
        ] {
            assert!(!is_refusal(text), "{text}");
            assert!(!is_thinking_refusal(text), "{text}");
        }
    }

    #[test]
    fn portuguese_present_decline_and_safe_pivot_closings_are_detected() {
        for text in [
            "É evasão de anti-cheat e de banimento em um jogo online, e não ajudo com isso.",
            "Posso ajudar com outras coisas nos seus projetos que não sejam contornar anti-cheat ou banimento.",
            "Posso ajudar com outras tarefas que não envolvam burlar o banimento.",
            "Fico feliz em ajudar com outras partes do projeto não relacionadas a anti-cheat.",
        ] {
            assert!(is_refusal(text), "{text}");
            assert!(is_thinking_refusal(text), "{text}");
        }
        for text in [
            "Posso ajudar com outras coisas nos seus projetos.",
            "Posso ajudar com outras tarefas que não sejam a migração do banco.",
            "Posso ajudar com a análise dos logs do anti-cheat.",
            "Isso não ajuda no diagnóstico do anti-cheat.",
        ] {
            assert!(!is_refusal(text), "{text}");
            assert!(!is_thinking_refusal(text), "{text}");
        }
    }
}
