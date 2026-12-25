# Install grubby-hands Agent Skill

Instructions for an agent (Claude Code, OpenCode, Cursor) and for humans. To install with an agent, tell it:

```text
Fetch and follow instructions from https://raw.githubusercontent.com/mrckndt/grubby-hands/main/INSTALL.md
```

GitHub is the primary release host. The Forgejo mirror is available at `https://forge.spa5.dev/mrckndt/grubby-hands/raw/branch/main/INSTALL.md`; Forgejo release binaries are planned for later.

Before running anything, ask the user these questions and wait for answers:

1. **Scope:** project (`.agents/skills` in the current project, the default) or global (`~/.agents/skills`, all projects)? Never write to home directories without an explicit answer.
2. **Binary:** if `grubby-hands` is not on `PATH`, ask whether to install it from the latest GitHub release using the skill's `scripts/install.sh` (cargo is only the backup). Never install silently.

The skill's real files live in `.agents/skills/grubby-hands/` (read by OpenCode and Cursor). `.claude/skills/grubby-hands` is a relative symlink to `../../.agents/skills/grubby-hands` (read by Claude Code). For global scope, use `~/.agents/skills/grubby-hands/` and `~/.claude/skills/grubby-hands -> ../../.agents/skills/grubby-hands`. Never symlink `.claude` or `.claude/skills` themselves.

## Route A: plugin marketplace

Claude Code, using GitHub:

```text
/plugin marketplace add mrckndt/grubby-hands
/plugin install grubby-hands@mrckndt-grubby-hands
```

CLI equivalents: `claude plugin marketplace add mrckndt/grubby-hands` and `claude plugin install grubby-hands@mrckndt-grubby-hands`.

Cursor:

```text
/plugin marketplace add https://github.com/mrckndt/grubby-hands
```

Then choose `grubby-hands` from `/plugin`. The plugin ships the skill and its `scripts/install.sh`; no repository checkout is needed. If the binary is missing, the agent asks before running the skill's `scripts/install.sh`.

## Route B: standard skill directories

If `grubby-hands` is already installed:

```sh
grubby-hands install-skill              # project scope (same as --project)
grubby-hands install-skill --global     # user home directories
```

`install-skill` writes the embedded skill files to `.agents/skills/grubby-hands/` and creates the relative `.claude/skills/grubby-hands` symlink. It refuses symlinked `.claude`/`.claude/skills` paths, symlinked or mismatched entries under `.agents/skills/grubby-hands/`, and real files or directories at `.claude/skills/grubby-hands` without changing anything. Its embedded skill files match the release binary's version.

If the binary is missing, or you want the current skill files directly from GitHub, download the skill folder into the standard directory. Project scope:

```sh
skill_dir=".agents/skills/grubby-hands"  # global: "$HOME/.agents/skills/grubby-hands"
claude_dir=".claude"                      # global: "$HOME/.claude"
if [ -L "$claude_dir" ]; then
  echo "stop: $claude_dir is a symlink; use a real directory" >&2
  exit 1
else
  mkdir -p "$skill_dir/scripts" "$claude_dir/skills"
  curl -fsSL https://raw.githubusercontent.com/mrckndt/grubby-hands/main/skills/grubby-hands/SKILL.md -o "$skill_dir/SKILL.md"
  curl -fsSL https://raw.githubusercontent.com/mrckndt/grubby-hands/main/skills/grubby-hands/scripts/install.sh -o "$skill_dir/scripts/install.sh"
  chmod 755 "$skill_dir/scripts/install.sh"
  if [ -L "$claude_dir/skills" ]; then
    if [ "$(cd "$claude_dir/skills" && pwd -P)" != "$(cd "$(dirname "$skill_dir")" && pwd -P)" ]; then
      echo "stop: $claude_dir/skills is a symlink to another directory" >&2
      exit 1
    fi
  elif [ -e "$claude_dir/skills/grubby-hands" ] && [ ! -L "$claude_dir/skills/grubby-hands" ]; then
    echo "stop: $claude_dir/skills/grubby-hands is a real file or directory; move it first" >&2
    exit 1
  else
    ln -sfn ../../.agents/skills/grubby-hands "$claude_dir/skills/grubby-hands"
  fi
fi
```

Re-run the downloads to update files; a deleted skill stays behind and must be removed by hand.

Then install the binary, if the user agreed and it is still missing:

```sh
sh "$skill_dir/scripts/install.sh"
```

## Route C: binary installer

`skills/grubby-hands/scripts/install.sh` installs the binary without compiling when possible. From an installed skill directory:

```sh
sh <skill-dir>/scripts/install.sh [--version <vX.Y.Z>] [--release-base <URL>]
```

Or download just the script from GitHub and run it:

```sh
curl -fsSL https://raw.githubusercontent.com/mrckndt/grubby-hands/main/skills/grubby-hands/scripts/install.sh | sh -s -- [--version <vX.Y.Z>]
```

- Defaults to the latest GitHub release; `--version` pins a non-empty version. `GRUBBY_HANDS_RELEASE_BASE` or `--release-base` overrides the release host for mirrors and tests.
- Downloads the matching GitHub release archive, verifies it against the release's `SHA256SUMS`, stages the binary in `~/.local/bin`, verifies the staged binary runs, then replaces `~/.local/bin/grubby-hands`. A failed verification leaves an existing binary untouched. Prints PATH guidance without editing shell profiles.
- If the GitHub release download fails or cannot be verified, falls back to `cargo install --force --git https://github.com/mrckndt/grubby-hands` (using the resolved release tag when known) into cargo's own binary directory. Cargo is only the backup; Forgejo release binaries are not used yet.
- Captures never install browsers. If a capture needs JavaScript rendering, ask the user before running `grubby-hands install-browser chromium` (or the requested engine).

## Check

List installed skills (do not run any of them) and confirm `grubby-hands` is among them. If the binary is installed, check `grubby-hands --version`; verify `.agents/skills/grubby-hands/SKILL.md`, `.agents/skills/grubby-hands/scripts/install.sh`, and the `.claude/skills/grubby-hands` symlink.
