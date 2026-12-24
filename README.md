# grubby-hands

`grubby-hands` captures explicit public web pages and turns each one into a clean Markdown bundle for an LLM. It tries plain HTTP first and uses a real headless browser only for JavaScript-heavy pages or when told to.

Each captured page becomes a directory containing `index.md` (the file you hand to the model), `raw.html`, `metadata.json`, and any downloaded content images. A manifest in the destination records the outcome for every URL.

## Quick start

Requires Rust 1.95 or newer.

```sh
cargo install --path .
```

This installs `grubby-hands` into Cargo's binary directory (usually `~/.cargo/bin`). Alternatively, `cargo build --release` produces `target/release/grubby-hands`.

For pages that need JavaScript rendering, install Chromium once:

```sh
grubby-hands install-browser chromium
```

Static pages work without a browser. The default Auto mode only launches a browser when a page looks like a JavaScript shell.

Capture a page:

```sh
grubby-hands --dir captures https://example.com/docs/page
```

The cleaned document is `captures/<bundle>/index.md`. Feed those `index.md` files to your model.

The first build with browser support downloads the Playwright driver (about 150 MB). Browser binaries are not downloaded until you run `install-browser`. For an HTTP-only tool with no Playwright dependency or browser support:

```sh
cargo install --path . --no-default-features
```

## Usage

```text
grubby-hands [OPTIONS] <URL>...
grubby-hands install-browser [chromium|firefox|webkit]
```

| Option | Default | Meaning |
| --- | --- | --- |
| `<URL>...` | required | Explicit HTTP(S) pages to capture |
| `--dir <PATH>` | `.` | Destination directory (created if missing) |
| `--full` | off | Convert the whole page body instead of readable main content |
| `--render` | off | Always use the headless browser; skip the HTTP fetch |
| `--no-render` | off | Never launch a browser; plain HTTP only |
| `--browser <ENGINE>` | `chromium` | Browser used for rendering: `chromium`, `firefox`, or `webkit` |
| `--json` | off | Print one JSON report on stdout |
| `--delay <DURATION>` | `1s` | Minimum gap after a page request finishes before the next page request to the same host |
| `--concurrency <N>` | `4` | Maximum parallel fetches across hosts; each host is still limited to one request at a time |
| `--timeout <DURATION>` | `30s` | Timeout for each HTTP request and browser page load |
| `--retries <N>` | `2` | HTTP retries after the first attempt |
| `--user-agent <STRING>` | `grubby-hands/<version>` | User agent for HTTP requests |

Durations accept forms such as `500ms`, `1s`, and `2m`. `--render` and `--no-render` cannot be combined.

### Exit codes

- `0`: every requested URL is `complete`.
- `1`: at least one URL is `partial` or `failed`, or a run-level error occurred.
- `2`: invalid usage or configuration; nothing is fetched and no JSON report is emitted.

### Examples

```sh
# Capture one page.
grubby-hands --dir captures https://example.com/docs/page

# Capture several pages and print the machine-readable report.
grubby-hands --dir captures --json https://example.com/a https://example.com/b

# Force the browser for a JavaScript-rendered page.
grubby-hands --dir captures --render https://example.com/app

# Keep the whole page body and use plain HTTP only.
grubby-hands --dir captures --full --no-render https://example.com/reference
```

### Fetch modes

| Mode | What happens |
| --- | --- |
| Auto (default) | Try HTTP first; if the page looks like a JavaScript shell, render it with the browser. HTTP-only builds stay HTTP-only. |
| `--render` | Browser only; no HTTP fetch. Rejected with exit 2 in HTTP-only builds. |
| `--no-render` | Plain HTTP only; never launches a browser. |

### Output streams

Human output goes to stdout as one concise summary line per URL, with progress and errors on stderr. `--json` writes exactly one JSON object to stdout, matching the completed manifest. On a run-level failure it carries a top-level `error` and only the per-URL results finalized before the failure. Preflight exit-2 errors print no JSON.

### Behavior and limits

- Only URLs you pass are fetched. There is no crawling or link discovery.
- Default extraction keeps readable main content and drops navigation, footers, cookie banners, and related links. If extraction finds too little, it falls back to the whole body and adds a warning. `--full` always converts the whole body after removing scripts, styles, noscript, templates, and hidden markup.
- Images that survive into the final Markdown are downloaded into `assets/`. Failed images stay as original references or short omitted-image markers, add warnings, and make the bundle `partial`.
- Plain HTTP requests share one scheduler: one request at a time per host, page requests spaced by `--delay` after the previous page request finishes, and content images using the same host limit without the page delay. Browser captures run one at a time.
- Retries apply only to HTTP 429, 502, 503, 504, and connection failures or timeouts. `Retry-After` is honored up to 60 seconds. Browser captures are not retried.
- Redirects are followed manually up to 10 hops. Inputs, redirect targets, browser final URLs, and image URLs must be HTTP(S) without embedded credentials.
- Size caps are 8 MiB for HTML or rendered DOM and 4 MiB per image.
- One URL failing does not stop later URLs in the same run.

## Browser setup

Browsers are installed only through an explicit command:

```sh
grubby-hands install-browser chromium   # default
grubby-hands install-browser firefox
grubby-hands install-browser webkit
```

`install-browser` downloads the selected browser for the bundled Playwright version into Playwright's per-user browser cache. Set `PLAYWRIGHT_BROWSERS_PATH` to use a different cache directory. Installer progress is printed to stdout/stderr. After installation it runs a headless launch smoke test.

The command exits `0` only when installation and the launch smoke test both succeed, `1` if either fails, and `2` for invalid usage.

- Capture never downloads a browser. If rendering is needed and the engine is missing, the error names the `install-browser` command to run.
- HTTP-only builds do not include browser rendering or the `install-browser` command.
- `--browser` selects an already-installed engine for rendering; it does not install anything. It has no effect when no browser capture happens.
- After upgrading `grubby-hands`, rerun `install-browser` so the browser matches the bundled Playwright version.
- Linux system libraries are not installed by this tool. If they are missing, the smoke test fails with exit `1` and an actionable message.
- Rendered pages use the normal Playwright browser user agent and fingerprint. No stealth patches, CAPTCHA bypass, proxy rotation, or TLS fingerprint spoofing are used.

## Output

```text
<destination>/
  grubby-hands-manifest.json          # latest completed run
  .grubby-hands.lock                  # persistent destination lock
  <host>-<slug>-<hash8>/
    index.md                          # YAML frontmatter + clean Markdown
    metadata.json                     # status, provenance, extraction, assets, warnings
    raw.html                          # exact HTTP bytes or rendered DOM
    assets/                           # only when content images were saved
      <stem>-<hash8>.<ext>
```

- `index.md` is the file to give the model. Its frontmatter contains `title` when found, `source_url`, `final_url`, `fetched_at`, and `fetch_mode`, followed by the cleaned Markdown body.
- `metadata.json` records the bundle status, fetch details, extraction summary, asset sizes and SHA-256 hashes, and warnings.
- `raw.html` is the exact decompressed HTTP body bytes, or the rendered DOM serialized as UTF-8 when the browser was used.
- Rerunning a URL always refetches it and replaces a tool-owned bundle after the new bundle is fully staged. If the rerun fails, the previous bundle is left untouched and the manifest entry is `failed` with `retained: true`.
- A directory that is not a recognized bundle for the same URL is never modified or deleted; that URL fails with a collision error.
- The destination also holds hidden `.grubby-hands.*` lock and temporary entries. Use a dedicated directory for the tool and do not edit or remove those entries while a run is active.

## Limitations and safety

Page content is untrusted network input. Redirect targets, content image URLs, browser navigation destinations, and browser subresources are controlled by fetched pages. This tool does **not** block private, loopback, link-local, or metadata addresses, and browser mode executes page scripts and loads subresources without request filtering. Use it only for explicit public or user-chosen pages. For untrusted URLs or pages, enforce egress restrictions outside the tool (network policy, firewall, or proxy). It is not SSRF-safe.

Out of scope: crawling or link discovery, sitemaps, top-level PDFs or other non-HTML documents, authenticated or private pages, cookie import, login flows or paywalls, browser interactions such as clicking or scrolling, CAPTCHA or WAF bypass, proxy rotation, stealth patches, configuration files, and response caching. There is no robots.txt gate for explicit URLs in v1.
