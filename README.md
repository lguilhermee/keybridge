<div align="center">

<img src="./docs/keybridge-logo.png" alt="Keybridge" width="440" />

**Your models. Your subscriptions. In Cursor, Codex, Claude Code, Antigravity, and Devin.**

Keybridge is a desktop app that connects your AI accounts, API keys, and local models to the coding tools you already use. Pick a model and keep working in your editor.

**[Download for Windows, macOS, or Linux](https://github.com/lguilhermee/keybridge/releases/latest)** · [Report an issue](https://github.com/lguilhermee/keybridge/issues) · [MIT license](./LICENSE)

</div>

## What you get

- **Cursor integration** — use your models with Agent, Plan, Debug, file edits, terminal commands, MCP, subagents, Computer Use, Grok Build, and fast mode where supported.
- **Phone Remote Control** — control Cursor Agents from your phone over LAN or Tailscale with QR-code pairing, device approvals, and local Cursor relay support for BYOK models (**Settings → Cursor → Phone Remote Control**).
- **Codex app and CLI integration** — use the same configured models, with reasoning effort and Fast options where supported.
- **Claude Code CLI integration** — connect its local sessions to configured models through the Anthropic Messages API.
- **Google Antigravity integration** — route Antigravity through Keybridge with customizable model selection across its 32-slot gateway catalog.
- **Devin Desktop and CLI integration** — keep Devin's full local harness (tools, MCP servers, context compaction, subagents, and codemaps) while routing inference through Keybridge.
- **Built-in image generation and editing** — generate and edit images using your connected **Google Antigravity (Gemini Nano Banana 3, Nano Banana 2.1, Nano Banana 2 / 2 Lite, Nano Banana Pro)** and **ChatGPT / Codex (GPT Image 2 / 1.5)** subscriptions. Works in Cursor's `GenerateImage` tool across all models and through OpenAI-compatible `/v1/images/generations` and `/v1/images/edits` endpoints (**Settings → Cursor → Image generation**).
- **External API + one-click Cloudflare tunnel** — share your configured models with any app through OpenAI- or Anthropic-compatible endpoints (`/byok/v1` and `/v1`). Flip **Public API tunnel** in **Settings → Network → External API** to automatically download `cloudflared`, start a free Cloudflare Quick Tunnel, and get an HTTPS URL protected by your API key—isolated from the local management UI.
- **Minimize to system tray** — keep Keybridge running quietly in the background without an open taskbar window. Minimizing hides to the system tray by default, with quick open/hide/quit tray controls, launch at login, and silent start (**Settings → General → Startup and tray**).
- **Token-saving tools** — optional Headroom integration compresses request context to reduce input tokens. Cache-friendly conversation history also helps reuse provider prompt caches. Install and enable Headroom in **Settings → Cursor → Headroom**.
- **Model combos** — put several models under one name. Start in order, rotate, or choose randomly; switch to the next model on errors, rate limits, or refusals.
- **Refusal switching** — choose a replacement model for individual models, with bulk editing for larger lists.
- **Usage you can inspect** — see tokens, estimated costs, cache hits, response times, and generation speed (tokens/sec). Filter calls, export CSV, or enable detailed request and response recording.

## Bring what you already have

**Accounts:** Claude (including Claude 5.5 1M), ChatGPT / Codex, Devin / Windsurf, Google Antigravity (Gemini 4 Neon/Carbon/Hydrogen/Argon, Orchestrator, Nano Banana 3), Grok, and OpenCode. Sign-in and import options vary by provider.

**API keys:** OpenAI Chat Completions, OpenAI Responses, and Anthropic Messages endpoints, including compatible services such as OpenRouter and DeepSeek.

**Local models:** Ollama, vLLM, LM Studio, or another server with a compatible API.

Available models and usage limits depend on the provider and your account.

## Get started

1. [Download the latest release](https://github.com/lguilhermee/keybridge/releases/latest) and open Keybridge.
2. Open **Providers → Add provider**. Sign in to an account or add an API endpoint and its models.
3. Connect your coding tool:
   - **Cursor:** open the **Cursor** page, click **Initialize CA**, follow the certificate trust prompts, and enable **local Cursor integration**.
   - **Codex:** open the **Codex** page, turn on **Connect Codex**, then restart Codex to load the model list.
   - **Claude Code CLI:** open the **Claude Code** page, turn on **Connect Claude Code**, then restart the CLI. The first configured model becomes its default.
   - **Antigravity:** open the **Antigravity** page, optionally pick which models to expose, and turn on **Connect Antigravity**.
   - **Devin:** open the **Devin** page and turn on **Connect Devin** for Devin Desktop and CLI.
   - **External API & public tunnel:** open **Settings → Network → External API**, set or auto-generate an API key, and optionally toggle **Public API tunnel** for a free `https://*.trycloudflare.com/v1` endpoint.
4. Keep Keybridge running in the system tray and choose your model in your coding tool.

Cursor connects through a local HTTPS proxy using a certificate you trust during setup. Codex, Claude Code CLI, Antigravity, and Devin connect through local endpoints; their previous settings are restored when you disconnect or Keybridge shuts down. Requests go to the model provider you choose.

Claude Code's gateway model discovery shows only IDs containing `claude` or `anthropic` in its `/model` picker. Other configured model IDs can be selected by typing `/model <id>`. The standalone Claude desktop app and Claude Code's VS Code extension use separate gateway configuration.

Codex's built-in web search is unavailable with Keybridge models. For Cursor Remote SSH setup and current verification limits, see the [Remote SSH guide](./docs/remote-ssh.md).

## Build from source

You'll need Rust and Node.js 20+, plus the [Tauri platform prerequisites](https://v2.tauri.app/start/prerequisites/). Windows also needs `nasm` on `PATH`.

Run from the repository root:

```bash
npm --prefix apps/desktop install
npm --prefix apps/desktop run tauri:dev
```

To build the desktop app:

```bash
npm --prefix apps/desktop run tauri:build
```

<details>
<summary>Development checks</summary>

```bash
cargo fmt --all -- --check
cargo clippy -p cursor-server --all-targets -- -D warnings
cargo test -p cursor-server --all-targets
npm --prefix apps/desktop run check
```

For built-in providers, run `deno test -A <provider>_test.ts` from that provider's directory under `server/providers/built-in/`.

</details>

---

Free and open source under [MIT](./LICENSE). Provider fees and limits still apply. Keybridge is an independent project, unaffiliated with Cursor or the model providers.

Built on [cursor-byok](https://github.com/leookun/cursor-byok) by [@leookun](https://github.com/leookun).
