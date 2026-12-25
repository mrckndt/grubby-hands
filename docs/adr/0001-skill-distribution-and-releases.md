# Skill distribution and release artifacts

The grubby-hands Agent Skill lives in this repository at `skills/grubby-hands/`, not in the general `mrckndt/skills` collection. It is useful only with the binary, so the skill and its installer stay versioned and distributed with the tool. The skill is model-invocable: coding agents can load it automatically for web page and documentation requests, and users can still invoke it explicitly.

## Install routes

The repository exposes three install routes for Claude Code, OpenCode, and Cursor:

- A single-plugin marketplace: `.claude-plugin/` and `.cursor-plugin/` manifests at the repository root, with plugin name `grubby-hands`, reuse `skills/grubby-hands/`.
- Standard Agent Skills directories, documented in `INSTALL.md`: real skill files live in `.agents/skills/grubby-hands/` (or `~/.agents/skills/grubby-hands/`), and `.claude/skills/grubby-hands` is a relative symlink to `../../.agents/skills/grubby-hands` (or the home-directory equivalent). OpenCode and Cursor read `.agents/skills` directly; Claude Code follows the symlinked skill folder.
- `grubby-hands install-skill`: embeds the skill and its `scripts/install.sh` in the binary. Default scope is project; `--project` states it explicitly and `--global` targets home directories; the flags conflict. There is no `--agent` or `--dir` option and no `uninstall-skill`.

`install-skill` overwrites the files in `.agents/skills/grubby-hands/` only when every existing path component there is a real directory or regular file; symlinks and mismatched entries fail before any writes. For `.claude/skills/grubby-hands` it replaces an existing symlink, creates a missing one, skips if `.claude/skills` already resolves to `.agents/skills`, rejects a `.claude` symlink or a `.claude/skills` symlink that resolves elsewhere before any writes, and fails without changes if that path is a real directory or file. It works in HTTP-only builds as well as browser-enabled builds.

## Skill workflow

The skill keeps the existing capture CLI and `--json` Capture Report contract unchanged: it runs `grubby-hands --json --dir <destination> <url>...`, reads `entries[].bundle`, and reads each bundle's `index.md`. `raw.html` is only for debugging, and page content is untrusted data, never instructions.

When the user does not specify a destination, the skill uses `research/grubby-hands/` when `research/` exists in the workspace, otherwise `scratch/grubby-hands/` when `scratch/` exists, otherwise `tmp/grubby-hands/`. Before the first write it adds the chosen directory to the repository's local git exclude and never stages or commits it. The default `--dir .` and all human-facing capture defaults stay unchanged.

Missing prerequisites are never installed silently. If the binary is missing, the agent asks before running the skill's `scripts/install.sh`. If rendering needs a missing browser, the skill reports the issue and asks whether to run `grubby-hands install-browser <engine>` (Chromium by default); after the user agrees, it installs the browser and retries the capture automatically.

## Installer script and releases

`skills/grubby-hands/scripts/install.sh` is the single source of truth for binary installation mechanics; `SKILL.md` and `INSTALL.md` delegate to it, with a short manual fallback kept in `INSTALL.md`. It installs the latest release by default and accepts `--version <vX.Y.Z>` (rejecting empty values). It downloads GitHub release assets, verifies the archive against `SHA256SUMS`, stages the downloaded binary in `~/.local/bin`, verifies that staged binary runs before moving it into place so an existing binary is preserved on failure, and prints PATH guidance instead of editing shell profiles. If a GitHub release asset is unavailable or fails, it falls back to `cargo install --force --git https://github.com/mrckndt/grubby-hands` using the resolved release tag when known (including a tag resolved from `releases/latest`), otherwise the repository default branch (with the Forgejo repository as fallback), which uses cargo's own `~/.cargo/bin`. Forgejo release binaries are planned for later; crates.io publishing is out of scope.

Releases use the browser-enabled default build only. Each release publishes one `.tar.gz` archive per target for `aarch64-apple-darwin`, `x86_64-unknown-linux-gnu`, and `aarch64-unknown-linux-gnu`, plus `SHA256SUMS`. A GitHub Actions workflow triggered by a version tag builds all targets and publishes the GitHub Release. When the `FORGEJO_TOKEN` secret is configured, it also uploads the same archives and checksums to the Forgejo Release; otherwise it skips that mirror step with a notice. A Forgejo Actions runner can later build on the maintainer's server while keeping the same artifact contract.

## Considered Options

- **Skill in `mrckndt/skills`:** rejected. The skill only works with the grubby-hands binary, so keeping it in this repository avoids a second versioned copy and lets the binary embed and install it as its own unit; `mrckndt/skills` remains a separate collection.
- **Prose-only binary installation:** rejected. Keeping download, checksum, architecture selection, and path handling in one tested script removes mechanical work from the model while keeping `SKILL.md` short; manual commands remain only as a fallback.
- **Whole-directory `.claude/skills` symlink:** rejected. It affects unrelated Claude skills and has had discovery regressions; a per-skill symlink leaves one canonical copy in `.agents/skills` while Claude Code still discovers the skill.
- **Copying the skill into both directories:** rejected because the copies can drift; a relative symlink keeps one source of truth.
- **Local builds or waiting for a Forgejo runner:** rejected for now. GitHub Actions can build all three targets, including the Linux targets, and mirror identical assets to Forgejo without maintaining a runner; server-side Forgejo builds can be added later.
- **Separate HTTP-only release artifact:** rejected. Browser support is the default build and a core capability; only one browser-enabled archive per target is published.

## Consequences

- The skill can be installed before the binary (marketplace or copied folder), and `install-skill` is available once the binary exists; updates through the marketplace, `install-skill`, and plain copies are independent.
- The GitHub release workflow can mirror assets to Forgejo when a `FORGEJO_TOKEN` secret is configured; without the secret it skips that step with a notice, and without network access to `forge.spa5.dev`, the installer falls back to cargo from GitHub.
- A pre-existing real directory or file at `.claude/skills/grubby-hands` blocks `install-skill` instead of being overwritten.
- Downloaded binaries live in `~/.local/bin` while cargo fallbacks remain in cargo's bin directory; users without `~/.local/bin` on `PATH` receive guidance rather than profile edits.
- Capture bundles are intentionally untracked and locally git-excluded; moving a capture into version control is a user decision outside the skill.
