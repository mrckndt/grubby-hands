# grubby-hands

Capture explicit public web pages as clean Markdown bundles for LLMs. Each page becomes a bundle with `index.md` for your model plus `raw.html`, `metadata.json`, and downloaded images; `--json` prints one run report.

## Install

Requires Rust 1.95 or newer.

```sh
cargo install --path .
grubby-hands install-browser chromium   # only needed for JavaScript pages and --render
```

- The first build downloads the Playwright driver (about 150 MB). Browser binaries are installed only by `install-browser`, which verifies a headless launch; capture never downloads a browser. Rerun `install-browser` after upgrading `grubby-hands`.
- `install-browser` accepts `chromium` (default), `firefox`, or `webkit`. It installs into Playwright's user cache (`PLAYWRIGHT_BROWSERS_PATH` overrides it) and does not install Linux system libraries.
- For an HTTP-only build with no browser support or `install-browser` command: `cargo install --path . --no-default-features`.

Prebuilt browser-enabled binaries for macOS arm64 and Linux x86_64/aarch64 are published on GitHub and Forgejo Releases.

## Agent skill

A portable Agent Skill lives in `skills/grubby-hands/` for Claude Code, OpenCode, and Cursor. Install it using the plugin manifests in this repo, by following [INSTALL.md](INSTALL.md), or with:

```sh
grubby-hands install-skill              # project scope: .agents/skills + .claude/skills symlink
grubby-hands install-skill --global     # user home directories
```

The skill invokes `grubby-hands --json`, reads the generated `index.md`, and can install the binary from release archives through `skills/grubby-hands/scripts/install.sh` after consent.

## Quick start

```sh
# Capture one page into ./captures/<bundle>/index.md
grubby-hands --dir captures https://example.com/docs/page

# Force a JavaScript-rendered page through the browser
grubby-hands --dir captures --render https://example.com/app

# Capture several pages and print a JSON report
grubby-hands --dir captures --json https://example.com/a https://example.com/b
```

Feed the generated `index.md` files to your model.

## Options

```text
grubby-hands [OPTIONS] <URL>...
grubby-hands install-browser [chromium|firefox|webkit]
grubby-hands install-skill [--project|--global]
```

| Option | Default | Meaning |
| --- | --- | --- |
| `--dir <PATH>` | `.` | Output directory (created if missing) |
| `--full` | off | Keep the whole page body instead of readable main content |
| `--render` | off | Always use the browser; skip the HTTP fetch |
| `--no-render` | off | Plain HTTP only; never launch a browser |
| `--browser <ENGINE>` | `chromium` | Browser for rendering: `chromium`, `firefox`, or `webkit` |
| `--json` | off | Print one JSON report on stdout |
| `--delay <DURATION>` | `1s` | Gap between page requests to the same host |
| `--concurrency <N>` | `4` | Maximum parallel fetches across hosts |
| `--timeout <DURATION>` | `30s` | Timeout per HTTP request and browser page load |
| `--retries <N>` | `2` | HTTP retries after the first attempt |
| `--user-agent <STRING>` | `grubby-hands/<version>` | User agent for HTTP requests |

Durations accept `500ms`, `1s`, `2m`, and similar forms. `--render` and `--no-render` cannot be combined.

Human output is one summary line per URL on stdout; progress and errors go to stderr. `--json` prints one run report object to stdout. Exit codes: `0` all URLs complete, `1` any URL partial or failed, `2` bad usage or configuration.

## Output

```text
<destination>/
  .grubby-hands.lock
  <host>-<slug>-<hash8>/
    index.md
    metadata.json
    raw.html
    assets/
```
