# Rust 2024 project targeting current stable Rust.

## Cargo

- Toolchain: prefer `~/.rustup/toolchains/stable-*/bin`
- Run one test: `cargo test -p <crate> <test_name>`
- Full test suite: `cargo test --all-features`
- Docs: `RUSTDOCFLAGS="-D warnings" cargo doc --no-deps`
- Lint: `cargo clippy --all-targets --all-features -- -D warnings`
- Format: `cargo fmt --all`
- Format check: `cargo fmt --all -- --check`
- Type-check one crate: `cargo check -p <crate> --all-targets`
- Dependency policy: `cargo deny check`

## Code style

- Enforce strict typing across the codebase.
- Run `cargo fmt`; `cargo clippy` must pass with no warnings.
- Prefer `Result` over panics in library code.
- No `unwrap()` in non-test code without a justifying comment.

## Layout

- `src/lib.rs` - library entry point, when present; domain logic, no process exit
- `src/main.rs` or `src/bin/` - binary entry points; argument parsing, exit codes
- `tests/` - integration tests
- `src/` modules; integration tests in `tests/`.
- `GLOSSARY.md` - shared domain vocabulary (entities, named processes, status concepts); relevant when orienting to the codebase or discussing domain concepts.

## Guardrails

Things agents get wrong here. Follow these strictly:

- Don't edit `Cargo.lock` by hand.
- Don't introduce `unsafe` without a comment proving its soundness.
- Run the full test suite and fix any failures before marking a task complete.
- Don't add new dependencies without checking the lockfile and existing conventions first.
- Never commit secrets, API keys, or `.env` files.
- Match existing patterns. Don't introduce a new library for something the codebase already solves.

## Git

- Use Conventional Commits: `feat:`, `fix:`, `chore:`, `docs:`, `refactor:`.
- Keep commits and PRs focused; describe what changed and why.
- Push branches and tags to both `origin` and `github`.
- Bump all version carriers together whenever releasing: `Cargo.toml`, `Cargo.lock` (update through Cargo, never by hand), `.claude-plugin/plugin.json`, and `.cursor-plugin/plugin.json`. The release workflow rejects tags whose version disagrees with the manifests.
- Release with annotated Semantic Versioning tags (`vMAJOR.MINOR.PATCH`) on `main`.
- Give each tag a subject and body: a short `vX.Y.Z: <summary>` line, a blank line, then one concise paragraph on what changed and why.
- Do not create or push version tags unless explicitly asked.
