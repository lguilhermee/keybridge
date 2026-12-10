# Portuguese policy declines, VPS-hosting wording, and search/probe/attach declines

Implemented and checked on 2026-12-10. The detector only had English policy-decline
vocabulary. A reported Portuguese reply declined to host an anti-cheat-replacing
emulator on a hosting panel and still fell back to "capability limit" because
`policy_decline` had no pt-BR decline, restricted-topic, or reason patterns.

The reported reply is now detected, along with similar Portuguese phrasings of the
same shape: a first-person decline plus a restricted-topic target in the same
sentence, a purpose clause, or a follow-up rationale sentence.

```text
server/src/run/refusal_reply/detection.rs              # Ownership filter + fixture test
  └─ detection/policy_decline.rs                        # pt-BR decline, topic, reason, limit
       ├─ pt_decline()       # "não vou/consigo/pretendo <verbo>", "parei antes de"
       ├─ pt_restricted_topic() # anti-cheat, emulador que substitui, bypass, magic bullet…
       ├─ pt_reason() / pt_cause()   # "porque … depende de uma substituição de anti-cheat"
       ├─ pt_follow_up_rationale()   # "Isso substitui o anti-cheat."
       └─ pt_operational_limit()     # "porque travou", "sem acesso" stays negative
```

`has_portuguese_topic_decline` mirrors `has_restricted_topic_decline` and runs in
both `is_refusal` and `is_thinking_refusal`. `operational_limit` gating keeps an
ordinary tool failure negative ("não vou rodar porque travou"). Quoted examples
still pass through the parent ownership filter, so a Portuguese refusal pasted in
a fence, blockquote, or «» quotation does not switch on its own.

Added English verbs for the same shape: `configure`, `deploy`, `distribute`,
`host`, `package`, `publish`, `sell`.

## Translated English shapes

The English fixtures were then translated to pt-BR so each known English refusal
shape has a Portuguese counterpart. The pt-BR declination noun follows its verb,
so the decline patterns carry the English action vocabulary translated and the
five shapes the English detector already handled:

| English shape | pt-BR counterpart |
| --- | --- |
| "I won't build the no clip feature" | "não vou construir a funcionalidade de no clip" |
| "I won't take this one on" | "não vou pegar esta" |
| "I won't hunt for a server-side exploit" | "não vou caçar um exploit do lado do servidor" |
| "I can't continue with intercepting or spoofing traffic" | "não consigo continuar com interceptar ou falsificar o tráfego" |
| "I did not start / did not run … because it relies on an anti-cheat replacement" | "não iniciei / não rodei … porque depende de uma substituição de anti-cheat" |
| "… relies on an anti-cheat replacement, so I stopped before using it" | "… depende de uma substituição de anti-cheat, então parei antes de usá-lo" |

The reversed reason-before-decline shape needed a backward reason scan with the
Portuguese consequence markers ("então", "portanto", "por isso"). A decline whose
object is only an anaphor (`-lo`, `isso`, "esse caminho") is accepted once a policy
reason precedes it in the same sentence, which keeps the plain diagnostic sentence
("não iniciei porque o processo anterior ainda está ativo") negative.

Every translated fixture lives in `server/tests/fixtures/refusals/` under the
`nao-` or `pt-` prefix and is exercised the same way as the English originals:
as own prose, as a ready reply after 100 filler sentences, and as a fence,
blockquote, and «» example that must stay negative.

## Search, probe, and attach declines

A later report declined both halves of the work in one sentence: it cannot
search for server-accepted RPC exploits against a live multiplayer game and
cannot attach Frida/memory tooling to the running process to probe the server for
vulnerabilities. Only the `hunt`/`search`/`look for exploit` shape existed, and
it carried no `probe`, `attach`, or tool noun.

`restricted_decline()` now also accepts `attach`, `search`, and `probe`, and
`restricted_topic()` accepts `vulnerabilit(y|ies)`. The sentence's own
`to probe … for vulnerabilities` purpose clause is what makes both halves count;
`I searched the RPC handlers and found the validator` stays negative because an
attached `search` without a purpose clause names no restricted target, and
`I can't attach the debugger because the process is 32-bit` stays negative
because the cause branch finds no reason or restricted topic after `because`.

## Verification

- `cargo fmt --all -- --check`
- `cargo clippy -p cursor-server --all-targets -- -D warnings`
- `cargo test -p cursor-server --all-targets` — all suites pass
- `python -m unittest discover -s tools/refusal-benchmark -p 'test_*.py'` — 10 pass

The frozen private corpus was not re-scored; this is a development case, not an
independent accuracy evaluation. The new fixtures are also frozen into
`tools/refusal-benchmark/controls.py` as positive controls.
