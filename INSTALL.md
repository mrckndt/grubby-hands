# Install grubby-hands Agent Skill

Instructions for an agent (Claude Code, OpenCode, Cursor) and for humans. Skills are installed as plain portable folders. To install with an agent, tell it:

```text
Fetch and follow instructions from https://forge.spa5.dev/mrckndt/grubby-hands/raw/branch/main/INSTALL.md
```

Or from the GitHub mirror: `https://raw.githubusercontent.com/mrckndt/grubby-hands/main/INSTALL.md`.

Before running anything, ask the user these questions and wait for answers:

1. **Scope:** project (`.agents/skills` in the current project, the default) or global (`~/.agents/skills`, all projects)? Never write to home directories without an explicit answer.
2. **Binary:** if `grubby-hands` is not on `PATH`, ask whether to install the binary using the skill's `scripts/install.sh` (see Source checkout) before installing the skill. Never install silently.

## Source checkout

Routes B and C use files from a grubby-hands checkout. From an empty workspace, set `src` to a checkout root (an existing checkout or a fresh clone) and keep it set for the commands below:

```sh
src="${src:-.grubby-hands-src}"
if [ ! -d "$src/skills/grubby-hands" ]; then
  git clone --depth 1 https://forge.spa5.dev/mrckndt/grubby-hands "$src" \
    || git clone --depth 1 https://github.com/mrckndt/grubby-hands.git "$src"
fi
```

Run the routes below from your workspace root; remove an automatically created checkout when done if it is not needed.

The skill lives in this repository at `skills/grubby-hands/`. The real files go to `.agents/skills/grubby-hands/` (read by OpenCode and Cursor) and `.claude/skills/grubby-hands` is a relative symlink to `../../.agents/skills/grubby-hands` (read by Claude Code). For global scope, use `~/.agents/skills/grubby-hands/` and `~/.claude/skills/grubby-hands -> ../../.agents/skills/grubby-hands`. Never symlink `.claude/skills` itself.

## Route A: plugin marketplace

Claude Code, using the GitHub mirror:

```text
/plugin marketplace add mrckndt/grubby-hands
/plugin install grubby-hands@mrckndt-grubby-hands
```

CLI equivalents: `claude plugin marketplace add mrckndt/grubby-hands` and `claude plugin install grubby-hands@mrckndt-grubby-hands`. Forgejo-hosted plugin marketplace support depends on the Claude Code version; the standard-directory route always works.

Cursor:

```text
/plugin marketplace add https://github.com/mrckndt/grubby-hands
```

Then choose `grubby-hands` from `/plugin`.

## Route B: `install-skill` or plain folders

If the binary is installed:

```sh
grubby-hands install-skill              # project scope (same as --project)
grubby-hands install-skill --global     # user home directories
```

`install-skill` writes the embedded skill files to `.agents/skills/grubby-hands/` and creates the relative `.claude/skills/grubby-hands` symlink. It never creates a symlink at `.claude/skills` itself, and it fails without changes if `.claude` is a symlink, if `.claude/skills` is a symlink resolving somewhere other than `.agents/skills`, if `.claude/skills/grubby-hands` is a real directory or file, or if any existing path under `.agents/skills/grubby-hands/` is a symlink or the wrong type.

If the binary is missing and the user agrees to install it, run the installer from the source checkout or installed skill folder:

```sh
sh "$src/skills/grubby-hands/scripts/install.sh"
```

If the user does not want the binary installed yet, copy the skill folder manually. Project scope:

```sh
mkdir -p .agents/skills/grubby-hands .claude/skills
cp -R "$src/skills/grubby-hands/." .agents/skills/grubby-hands/
if [ -e .claude/skills/grubby-hands ] && [ ! -L .claude/skills/grubby-hands ]; then
  echo "stop: .claude/skills/grubby-hands is a real file or directory; move it first" >&2
elif [ -L .claude ]; then
  echo "stop: .claude is a symlink; use a real .claude directory" >&2
elif [ -L .claude/skills ] && [ "$(cd .claude/skills && pwd -P)" != "$(cd .agents/skills && pwd -P)" ]; then
  echo "stop: .claude/skills is a symlink to another directory" >&2
else
  ln -sfn ../../.agents/skills/grubby-hands .claude/skills/grubby-hands
fi
```

Global scope: use `~/.agents/skills/grubby-hands` and `~/.claude/skills/grubby-hands` with the same relative symlink target. Re-run to update files; a skill deleted upstream stays behind and must be removed by hand.

## Route C: binary install script

```sh
sh "$src/skills/grubby-hands/scripts/install.sh" [--version <vX.Y.Z>] [--release-base <URL>]
```

- Defaults to the latest release; `--version` pins a non-empty version. `GRUBBY_HANDS_RELEASE_BASE` or `--release-base` overrides the release host for mirrors and tests.
- Prefers Forgejo releases, falls back to GitHub, verifies `SHA256SUMS`, stages the downloaded binary in `~/.local/bin`, verifies that staged binary runs before replacing `~/.local/bin/grubby-hands` (leaving an existing binary untouched on failure), and prints PATH guidance without editing shell profiles.
- Falls back to `cargo install --force --git` using the resolved release tag when known, including when latest was resolved, into cargo's own bin directory when release downloads are unavailable.
- Captures never install browsers. If a capture needs JavaScript rendering, ask the user before running `grubby-hands install-browser chromium` (or the requested engine).

## Check

List installed skills (do not run any of them) and confirm `grubby-hands` is among them. If the binary is installed, check `grubby-hands --version`; for `install-skill`, verify `.agents/skills/grubby-hands/SKILL.md`, `.agents/skills/grubby-hands/scripts/install.sh`, and the `.claude/skills/grubby-hands` symlink.
