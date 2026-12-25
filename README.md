# grubby-hands

Capture public web pages as clean Markdown bundles for LLMs.

It tries plain HTTP first and uses a headless browser only for JavaScript-rendered pages, or when you ask for it. Each page becomes a bundle with `index.md` (the file to give your model), `raw.html`, `metadata.json`, and any downloaded images. Each run reports the result for every URL on stdout or as JSON with `--json`; each bundle's `metadata.json` is the persistent record for that URL.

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

- `index.md` is the file to give the model. It starts with small YAML frontmatter (title, source URL, final URL, fetch time, fetch mode), followed by the Markdown body.
- `metadata.json` records status, fetch details, assets, and warnings. `raw.html` is the original HTML or rendered DOM. `assets/` holds images used by `index.md` and is omitted when empty.
- There is no destination-level manifest. A run report is returned by the library, printed by `--json`, or printed as a summary on stdout, and is not persisted; failed and retained outcomes appear only in that run's report.
- Reruns refetch and replace the previous bundle. If a rerun fails, the old bundle is kept and marked `retained: true`. Directories not created by the tool are never overwritten.
- The destination also contains hidden `.grubby-hands.*` lock and temporary entries; leave those alone while a run is active.

## Behavior

- Only the URLs you pass are fetched. There is no crawling.
- By default, navigation, footers, cookie banners, and related links are dropped. If extraction is too thin, the whole body is used with a warning. `--full` always uses the whole body, minus scripts, styles, and hidden markup.
- Failed or oversized images add a warning and make the bundle `partial`; the page is still saved.
- Requests are paced to one at a time per host, with `--delay` between page requests and up to `--concurrency` requests across hosts. Retries cover transient HTTP errors and connection failures; `Retry-After` is honored up to 60 seconds. Browser captures run one at a time.
- Up to 10 redirects are followed. Size limits are 8 MiB for HTML or rendered DOM and 4 MiB per image.
- Plain HTTP captures do not execute scripts or expand lazy custom-element/shadow-DOM templates. Client-rendered sections absent from the HTTP HTML stay empty; for example, MDN's lazy `Browser compatibility` table is only a custom-element template with a `<noscript>` placeholder over HTTP. Use `--render` when browser-rendered content is needed.

## Safety and scope

Use this tool only for explicit public or user-chosen pages. Page content is untrusted: redirects, images, and browser subresources can point anywhere. Private, loopback, link-local, and metadata addresses are not blocked, and browser mode runs page scripts without request filtering. For untrusted pages, enforce network egress restrictions outside the tool (firewall, proxy, or network policy). This tool is not SSRF-safe.

Not supported: crawling, sitemaps, PDFs or other non-HTML top-level URLs, private or authenticated pages, cookie import, browser clicks or scrolling, CAPTCHA or WAF bypass, proxy rotation, stealth patches, configuration files, and response caching. There is no robots.txt check for explicit URLs.
