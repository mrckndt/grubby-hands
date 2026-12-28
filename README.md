# grubby-hands

Capture explicit public web pages as clean Markdown bundles for LLMs. Each page becomes a bundle with `index.md` for your model plus the raw page (`raw.html`, `raw.md` when the site serves Markdown, or `raw.<ext>` for a direct file Seed), `metadata.json`, downloaded images (`assets/`), and downloaded linked files (`attachments/`); `--json` prints one run report.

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
# Capture one page into ./captures/<bundle>/index.md (linked documents download by default)
grubby-hands --dir captures https://example.com/docs/page

# Capture a page and leave linked files as remote URLs
grubby-hands --dir captures --no-documents https://example.com/docs/page

# Also download linked Office/ODF/RTF and archive/media attachments
grubby-hands --dir captures --risky-documents --attachments https://example.com/docs/downloads

# Capture a direct PDF Seed as a file-only bundle (raw.pdf)
grubby-hands --dir captures https://example.com/files/spec.pdf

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
| `--documents` / `--no-documents` | on | Download linked PDF, CSV, EPUB, and TXT files from every page |
| `--risky-documents` | off | Download linked Office, ODF, and RTF documents |
| `--attachments` | off | Download linked archives, image files, audio/video, and fonts |

Durations accept `500ms`, `1s`, `2m`, and similar forms. `--render` and `--no-render` cannot be combined, and neither can `--documents` and `--no-documents`.

Link following takes links only from the Markdown each page captures, breadth-first, and skips links whose path has a downloadable file-bucket or excluded executable/installer/script extension, regardless of the file flags. Followed pages respect robots.txt (including `Crawl-delay`); the URLs you pass are captured regardless. Each bundle's `index.md` frontmatter then has a `discovered` list naming the captured pages it links to, with relative paths to their `index.md`. Page links stay remote absolute URLs; only successful same-bundle linked-file links are rewritten to relative `attachments/...` paths. Linked files download from every committed page at any depth, are never checked against robots.txt, scope, or page budget, and never appear in `discovered` lists or the report entries. Explicit Seed URLs that serve non-HTML responses (such as PDFs, ZIPs, or plain text) become file-only bundles with a stub `index.md` and `raw.<ext>`; executable/installer/script Seed extensions and other unsafe files fail without downloading.

Linked document downloads are enabled by default for document extensions and fetch page-controlled URLs, including cross-origin hosts, without robots.txt, `--scope`, Page Budget, or `--delay` spacing. Treat untrusted pages accordingly and pass `--no-documents` when file egress must be avoided. `--no-documents` is not a full rollback: metadata schema 4, image byte checks, excluded Seed preflight, and the expanded Link Following skip list still apply.

Human output is one summary line per URL on stdout, plus a trailing `links not followed: robots.txt: N, budget: M` line when link following skipped any; progress and errors go to stderr. `--json` prints one run report object to stdout. Exit codes: `0` all URLs you passed are complete, `1` any of them is partial or failed (a failed default-on linked document makes its page partial, and a failed excluded Seed exits 1; followed pages never change the exit code), `2` bad usage or configuration.

Metadata schema 4 adds `attachments` and file-only `source_document` bundles. Older `grubby-hands` binaries treat schema 4 bundles as foreign collisions on rerun; clear or re-capture destination bundles after downgrading. The Capture Report JSON stays schema 3 with additive code strings, while added variants on public Rust enums can require exhaustive-match updates in downstream crates.

## Output

```text
<destination>/
  .grubby-hands.lock
  <host>-<slug>-<hash8>/
    index.md
    metadata.json
    raw.html            # raw.md when the site serves Markdown
    assets/             # only when content images were saved
      <stem>-<hash8>.<ext>
    attachments/        # only when linked files were downloaded
      <stem>-<hash8>.<ext>
```

A file-only bundle from a direct non-HTML Seed has only `index.md`, `metadata.json`, and `raw.<ext>` (`raw.pdf`, `raw.zip`, `raw.txt`, `raw.bin`, ...), with `extraction.mode: "source_document"` and `fetch.mode: "http"`.
