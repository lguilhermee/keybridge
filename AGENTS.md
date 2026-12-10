# AGENTS.md
- **The directory structure is the architecture.** Simple, clear directory and module naming >= module dependency relationships > concrete implementation details; communicate with the user using directory trees.
- Do not preserve backward compatibility. Remove obsolete paths instead of adding compatibility layers, fallbacks, or migrations.
- Choose the simplest implementation that fully meets the current requirements. Avoid speculative abstractions, configuration, and indirection.
- Grow the system in layers. Start from the smallest version that works end to end, and add each new capability on top of a product that already works. Never trade a working product for unfinished complexity.
- Keep components modular and concerns clearly separated.
- Prefer established, well-maintained libraries when they reduce overall complexity or improve reliability. Do not reimplement common functionality without a clear reason.
- Lean on the dependencies already in the project before writing your own implementation or adding packages. Do not assume a library lacks a capability without checking its documentation and types.
- Make architectural decisions for the long term. Do not accept a stopgap that only works for now and is meant to be replaced later.

## Build outputs and cleanup

- Keep one working main local build. The current main executable is the optimized release build at `target/release/cursor-byok-desktop.exe` (v1.3.1); reuse the workspace-root `target/` and its active dependency cache. Build release replacements with `npm run tauri:build -- --no-bundle` from `apps/desktop`, setting `CARGO_TARGET_DIR` to an absolute workspace-root target path. Use `target/verification` when isolation is needed, then promote the verified executable to the main release path.
- Treat a running `cursor-byok-desktop.exe` as the user's live service, even when its window is hidden or Windows does not report its executable path. For builds and checks, leave it and the main executable untouched. Never stop it by name or PID, rename its executable, or force a file unlock for promotion or cleanup. Only stop a disposable verification process that the current task started and can positively identify.
- Before replacing the main build, verify the replacement end to end. If the main instance is running or the release file is locked, defer replacement and cleanup of in-use files until the user quits from the tray or explicitly authorizes a restart. Otherwise promote the verified build and remove superseded local executables, installers, backup copies, and alternate build directories.
- Run builds from the workspace root or use an absolute workspace-root target path. Keep nested `server/target/` and `apps/desktop/src-tauri/target/` absent.
- Use `target/verification` only when checks need isolation from the running desktop. After the check processes exit, remove that directory, including after a failed check; restore any overridden environment variables.
- Before finishing a task, delete its temporary scripts, probes, logs, scratch files, and unused build outputs. Preserve source changes, application data, credentials, signing keys, required dependencies, and files used by running processes. Resolve and verify every deletion path stays inside the intended workspace or explicitly identified temporary directory.
- This policy concerns local build artifacts. Published GitHub Releases and tags require explicit user authorization to delete.

## Verification

- Rust: `cargo fmt --all -- --check`, `cargo clippy -p cursor-server --all-targets -- -D warnings`, `cargo test -p cursor-server --all-targets`. Use the absolute workspace-root `target/verification` path for `CARGO_TARGET_DIR` when verification needs isolation from the running main build; remove it afterward as described above. Keep verification builds separate from the main release executable.
- Built-in providers (`server/providers/built-in/<provider>`): run `deno test -A <provider>_test.ts` from the provider directory with the bundled runtime at `~/.cursor-byok-v3/providers/runtime/deno/<version>/x86_64-pc-windows-msvc/deno.exe`.
- Debug desktop builds load built-in providers from source, so a provider syntax error disables that provider (look for `ignoring invalid provider` in `~/.cursor-byok-v3/logs`). Release builds embed them with `include_str!`.

## Communication

- Lead with the conclusion. Keep responses direct and omit filler, repeated context, generic explanations, and narration of obvious steps.
- Match the level requested by the user: discuss architecture as architecture, behavior as behavior, and code details only when they materially support the answer.
- For architecture, refactoring, and module-boundary discussions, communicate primarily with annotated directory trees and ASCII architecture/data-flow diagrams instead of long prose.
- In directory trees, annotate every relevant directory and file with its single responsibility. When discussing code size, include line counts in the comments:
  - use measured line counts for existing code;
  - use clearly marked approximate targets such as `≈300 lines` for proposed code;
  - state whether tests, generated code, and blank lines are excluded.
- Show the complete main execution path, including inputs, ownership boundaries, runtime loops, persistence, outputs, and extension points. Make the direction of data and control flow explicit.
- Clearly separate the current structure from the proposed structure. Explicitly list modules that move, merge, split, or are deleted.
- Use the user's vocabulary consistently. Do not introduce new domain terms when existing plain-language terms are sufficient; when an implementation name must be mentioned, distinguish it from the architecture concept.
- For stateful or concurrent behavior, show timing, ownership, state boundaries, and before/during/after behavior explicitly. Distinguish continuation within the same lifecycle from creation of a new lifecycle.
- Prefer compact trees, flow diagrams, state matrices, and mappings when they communicate the structure more clearly than paragraphs.
- Tie recommendations to the actual repository structure and code. Do not present a speculative target architecture as if it already exists.
