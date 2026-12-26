# grubby-hands

Capture explicit public web pages as clean Markdown bundles for LLMs. Each page becomes a bundle with `index.md` for your model plus the raw page (`raw.html`, or `raw.md` when the site serves Markdown), `metadata.json`, and downloaded images; `--json` prints one run report.

## Install

Prebuilt browser-enabled binaries for macOS arm64 and Linux x86_64/aarch64 are on [GitHub Releases](https://github.com/mrckndt/grubby-hands/releases). From a checkout, install the latest release (cargo is the fallback):

```sh
sh skills/grubby-hands/scripts/install.sh
grubby-hands install-browser chromium   # only for JavaScript pages and --render
```

Or build from source (Rust 1.95+): `cargo install --path .`; use `--no-default-features` for an HTTP-only build without browser support or `install-browser`.

The first source build downloads Playwright's driver (about 150 MB); release binaries ship without it, and the first `install-browser` downloads it into the user cache. `install-browser` installs Chromium (default), Firefox, or WebKit into Playwright's user cache, verifies a headless launch, and adds no Linux system libraries. Capture never downloads browsers; rerun `install-browser` after upgrading.

## Agent skill

A portable Agent Skill lives in `skills/grubby-hands/` for Claude Code, OpenCode, and Cursor. To install it with an agent, tell it:

```text
Fetch and follow instructions from https://raw.githubusercontent.com/mrckndt/grubby-hands/main/INSTALL.md
```

Or, with a binary installed:

```sh
grubby-hands install-skill              # project scope
grubby-hands install-skill --global     # user home directories
```

The skill runs `grubby-hands --json`, reads `index.md`, and can install the binary from GitHub Releases after consent.

## Quick start

```sh
# Capture one page into ./captures/<bundle>/index.md
grubby-hands --dir captures https://example.com/docs/page

# Force a JavaScript-rendered page through the browser
grubby-hands --dir captures --render https://example.com/app

# Capture several pages and print a JSON report
grubby-hands --dir captures --json https://example.com/a https://example.com/b

# Capture an article plus the pages its main content links to (same host, at most 15)
grubby-hands --dir captures --depth 1 https://example.com/blog/post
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
| `--depth <N>` | `0` | Follow links in captured pages up to N links away |
| `--max-pages <N>` | `15` | Most followed pages per run (needs `--depth`) |
| `--scope <host\|any>` | `host` | Follow links to the seeds' hosts only, or to any host (needs `--depth`) |

Durations accept `500ms`, `1s`, `2m`, and similar forms. `--render` and `--no-render` cannot be combined.

Link following takes links only from the Markdown each page captures, breadth-first, and skips links to files such as PDFs, archives, and images. Followed pages respect robots.txt (including `Crawl-delay`); the URLs you pass are captured regardless. Each bundle's `index.md` frontmatter then has a `discovered` list naming the captured pages it links to, with relative paths to their `index.md`.

Human output is one summary line per URL on stdout, plus a trailing `links not followed: robots.txt: N, budget: M` line when link following skipped any; progress and errors go to stderr. `--json` prints one run report object to stdout. Exit codes: `0` all URLs you passed are complete, `1` any of them is partial or failed (followed pages never change the exit code), `2` bad usage or configuration.

## Output

```text
<destination>/
  .grubby-hands.lock
  <host>-<slug>-<hash8>/
    index.md
    metadata.json
    raw.html            # raw.md when the site serves Markdown
    assets/
```
