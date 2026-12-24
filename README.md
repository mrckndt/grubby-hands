# grubby-hands

`grubby-hands` captures explicit public web pages and turns each one into an LLM-ready bundle. Plain HTTP is tried first; a real headless browser (Playwright) is used only when a page looks like a JavaScript shell or rendering is requested. Every captured page becomes a deterministic bundle directory containing `index.md`, `raw.html`, `metadata.json`, and an `assets/` directory when content images were saved. A destination-level manifest records each URL's outcome and keeps the last good bundle when a rerun fails.

The package provides both the `grubby-hands` CLI binary and the `grubby_hands` Rust library (Rust 2024).

## Security and scope

Page content is untrusted network input. Redirect targets, content image URLs, browser navigation destinations, and browser subresources are controlled by fetched pages. v1 does **not** block private, loopback, link-local, or metadata addresses, and browser mode executes page scripts and loads page subresources without request filtering. Use this tool only for explicit public or user-chosen pages. Deployments handling untrusted URLs or pages must enforce egress restrictions outside the tool (network policy, firewall, or proxy). It is not SSRF-safe.

Out of scope for v1: crawling/link discovery, sitemaps, PDFs and other non-HTML top-level URLs, authenticated/private pages, cookie import, CAPTCHA/WAF/challenge bypass, proxy rotation, stealth/anti-detection patches, browser interactions (clicking, scrolling, typing), configuration files, and response caching. There is no robots.txt gate for explicit user-supplied URLs in v1.

## Build

Default build (browser support enabled):

```sh
cargo build --release
```

HTTP-only build (no Playwright dependency, no driver download, no browser launching):

```sh
cargo build --release --no-default-features
```

The first build with the default `browser` feature assembles the Playwright driver (a bundled Node runtime plus Playwright driver package, about 150 MB) via `playwright-rs`'s build script. Useful environment knobs for CI or sandboxed builds:

- `PLAYWRIGHT_DRIVER_CACHE_DIR`: put the assembled driver in a specific directory instead of the user cache.
- `PLAYWRIGHT_SKIP_DRIVER_DOWNLOAD=1`: skip the driver download for compile-only jobs that never launch a browser. A build made this way cannot launch browsers until the driver is provided via `PLAYWRIGHT_DRIVER_PATH` or a normal rebuild.

No Playwright browser binaries are downloaded during build or capture.

## CLI usage

```text
grubby-hands [OPTIONS] <URL>...
grubby-hands install-browser [chromium|firefox|webkit]
```

Capture options:

| Option | Default | Meaning |
| --- | --- | --- |
| `<URL>...` | required | One or more explicit HTTP(S) URLs |
| `--dir <PATH>` | current directory | Destination directory (created if missing) |
| `--full` | off | Convert the whole body instead of readable main content |
| `--render` | off | Force browser capture and skip the HTTP pre-fetch |
| `--no-render` | off | Never launch a browser; use plain HTTP only |
| `--browser <ENGINE>` | `chromium` | `chromium`, `firefox`, or `webkit` |
| `--json` | off | Print exactly one JSON report on stdout |
| `--delay <DURATION>` | `1s` | Minimum completion-to-start spacing between page requests per host |
| `--concurrency <N>` | `4` | Global scheduler permits across hosts |
| `--timeout <DURATION>` | `30s` | HTTP request-attempt and browser navigation/load timeout |
| `--retries <N>` | `2` | HTTP retries after the initial attempt |
| `--user-agent <STRING>` | `grubby-hands/<version>` | HTTP user agent |

Durations accept human-readable forms such as `500ms`, `1s`, and `2m`. `--render` and `--no-render` are mutually exclusive. Invalid URLs, credentialed URLs, conflicting flags, invalid durations, and unsupported feature/mode combinations exit with code 2 before creating the destination or making any network request.

Exit codes:

- `0`: every requested URL is `complete`.
- `1`: at least one URL is `partial` or `failed`, or a run-level error occurred.
- `2`: invalid usage, configuration error, or unsupported render mode in this build.

Examples:

```sh
# Capture one page into ./captures with human-readable output.
grubby-hands --dir captures https://example.com/docs/page

# Capture several pages and emit the manifest-shaped JSON report on stdout.
grubby-hands --dir captures --json https://example.com/a https://example.com/b

# Machine-friendly HTTP-only capture of a known static page.
grubby-hands --no-render --delay 500ms --dir captures https://example.com/docs/page
```

Human output goes to stdout as a concise per-URL summary (status, bundle path or error, retained marker, warning count, and the manifest path). Logs and run-level errors go to stderr. With `--json`, stdout contains exactly one JSON object matching the completed manifest; on a run-level failure it carries a top-level `error` and only the per-URL outcomes finalized before the failure. Preflight exit-2 errors emit no JSON report.

### Fetch modes

| Mode | Browser-enabled build | HTTP-only build (`--no-default-features`) |
| --- | --- | --- |
| Auto (default) | HTTP first; browser fallback on a detected JavaScript shell | HTTP only, like `--no-render` |
| Forced render (`--render`) | Browser only, no HTTP pre-fetch | Configuration error, exit 2 |
| HTTP only (`--no-render`) | HTTP only, never launches a browser | HTTP only |

`--browser` is accepted but inert when no browser capture can happen. In an HTTP-only build the `install-browser` subcommand is unavailable and exits 2.

## Browser setup

Browsers are installed only through an explicit command:

```sh
grubby-hands install-browser chromium   # default engine
grubby-hands install-browser firefox
grubby-hands install-browser webkit
```

`install-browser` runs the bundled Playwright driver's installer for the selected engine into Playwright's per-user browser cache (`PLAYWRIGHT_BROWSERS_PATH` selects a different cache location). Installer output streams to stdout/stderr while it runs. After installation it launches the selected engine headlessly as a smoke test. The command exits 0 only when both installation and the smoke test succeed, 1 if either stage fails, and 2 for invalid usage.

- v1 does not install OS packages or Linux system libraries. On Linux those remain user-managed prerequisites; if they are missing, installation can appear to succeed while the headless smoke test fails, and the command exits 1 with an actionable message.
- After upgrading `grubby-hands`, rerun `install-browser` so the browser build matches the newly bundled Playwright version.
- Capture never downloads a browser. If automatic rendering needs an engine that is not installed, the error names `grubby-hands install-browser <engine>`.
- Rendered pages use Playwright's normal browser user agent and fingerprint. No stealth patches, anti-detection flags, proxy rotation, or TLS fingerprint spoofing are used.

## Output layout

```text
<destination>/
  grubby-hands-manifest.json          # overwritten atomically on completed runs
  .grubby-hands.lock                  # persistent destination lock
  <host>-<slug>-<hash8>/
    index.md                          # YAML frontmatter + clean Markdown body
    metadata.json                     # status, provenance, extraction, assets, warnings
    raw.html                          # exact HTTP body bytes or rendered DOM (UTF-8)
    assets/                           # present only when content images were saved
      <stem>-<hash8>.<ext>
```

- `index.md` starts with compact YAML frontmatter (`title` when discovered, `source_url`, `final_url`, `fetched_at`, `fetch_mode`), with every value emitted as a safely quoted string, followed by the Markdown body.
- `raw.html` is byte-exact decompressed HTTP response bytes (before charset decoding) or the UTF-8 serialized rendered DOM.
- Content images are selected deterministically from `<picture>`, lazy attributes, `srcset`, and `src`; only images that survive into the final Markdown are downloaded or decoded. `data:` image payloads are decoded in memory and represented in metadata/warnings by the bounded identifier `data:<media-type>;sha256:<16hex>`; failed data images become a short `[image omitted: ...]` marker instead of leaking the payload.
- Bundle names are `<host>-<slug>-<hash8>` where the hash is the first 8 hex characters of SHA-256 over the normalized HTTP(S) URL identity (WHATWG serialization via the `url` crate with the fragment removed). Naming behavior is deterministic across reruns.
- Per-URL failures never stop other URLs in the same run. Failed reruns leave an existing tool-owned bundle byte-for-byte untouched and report it as `retained: true` with its prior warning count. A newly produced usable bundle (even `partial`) replaces the previous one.
- Existing foreign directories at a target bundle path are never modified or deleted; they fail that URL with `collision` before network work or at replacement revalidation.
- All reserved tool-state names are exact: `.grubby-hands.lock`, `.grubby-hands.staging.<bundle-name>.<16hex>`, `.grubby-hands.trash.<bundle-name>.<16hex>`, and `.grubby-hands.manifest.<16hex>.tmp`. Orphan staging/manifest-temp entries are removed, orphan trash is restored when the target is absent or removed otherwise, and symlinks/non-matching entries are left alone.

## Library usage

The library requires an explicit destination (it never defaults to the process working directory) and exposes async plus blocking entry points. Full API documentation is generated with `cargo doc --open`; the crate-level rustdoc examples compile and show both styles.

```rust
use grubby_hands::{BrowserEngine, CaptureConfig, RenderMode, capture};

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    let config = CaptureConfig::new("captures")
        .with_render_mode(RenderMode::Auto)
        .with_browser(BrowserEngine::Chromium)
        .with_delay(std::time::Duration::from_millis(500))
        .with_concurrency(4)
        .with_timeout(std::time::Duration::from_secs(30))
        .with_retries(2);

    let urls = vec!["https://example.com/docs/page".to_string()];
    let report = capture(&urls, &config).await?;

    for entry in &report.entries {
        println!("{}: {:?}", entry.source_url, entry.status);
    }
    Ok(())
}
```

Core public items:

- `CaptureConfig::new(destination)` with `with_full`, `with_render_mode`, `with_browser`, `with_delay`, `with_concurrency`, `with_timeout`, `with_retries`, and `with_user_agent`.
- `RenderMode::{Auto, Always, Never}` and `BrowserEngine::{Chromium, Firefox, WebKit}`.
- Async `capture(urls, &config)` and `capture_one(url, &config)`.
- Blocking `capture_blocking(urls, &config)` and `capture_one_blocking(url, &config)`, which run on a dedicated helper thread with their own Tokio runtime and are safe to call from sync code and from inside another Tokio runtime.
- `CaptureReport`, `CaptureEntry`, `EntryStatus`, `EntryError`, `EntryErrorCode`, `RunErrorInfo`, `RunErrorCode`, `CaptureError`, `ConfigError`, `ConfigErrorCode`.
- With the default `browser` feature only: `install_browser(engine) -> Result<(), InstallError>` with `InstallError { stage: InstallStage, message }` where `InstallStage` is `Install` or `SmokeTest`. This installer streams Playwright output to process streams; callers needing silence should redirect process streams.

Behavior of the outcome model:

- Invalid inputs or configuration (empty URL slice, malformed/non-HTTP(S)/credentialed URL, invalid options, or `RenderMode::Always` in an HTTP-only build) return `CaptureError::Config` before any filesystem or network work.
- A started run processes every URL and returns `Ok(CaptureReport)` for per-URL failures after writing the manifest. `CaptureError::Run` is reserved for run-level failures (`destination_unusable`, `destination_lock_failed`, `manifest_write_failed`, `internal_error`) and carries a `partial_report` with only finalized entries when any exist.
- Capture and reporting APIs never print to process streams, read process arguments, or exit the process. The installer is the sole documented exception because Playwright itself streams installer output.
- Runs sharing a destination serialize on `.grubby-hands.lock`; runs in different destinations proceed concurrently.

HTTP-only library build:

```toml
[dependencies]
grubby-hands = { path = "...", default-features = false }
```

With `default-features = false`, `RenderMode::Auto` behaves as HTTP-only, `RenderMode::Always` returns `ConfigErrorCode::UnsupportedRenderMode` before network work, browser selection is inert, Playwright is not compiled or downloaded, and `install_browser` is absent.

## Politeness and limits

- All plain-HTTP requests (pages, redirect hops, retries, and content images) share one scheduler with global `--concurrency` permits and a capacity-one per-host (host+port) gate.
- Page requests to one host start at least `--delay` after the previous top-level page request to that host completes; redirect hops, retries, and browser captures count as page requests. Content images use the shared gates without the page spacing delay.
- On a retryable failure, permits and host gates are released while waiting; a host cooldown from backoff or `Retry-After` blocks every scheduler request to that host until it expires.
- Retries (default 2) apply to HTTP 429, 502, 503, and 504 and to transport failures/timeouts. Other statuses, including 500, 403, and 401, are not retried. Browser captures are never retried.
- `Retry-After` seconds or HTTP-date values up to 60 seconds are honored when a retry would otherwise be attempted; values above 60 seconds stop immediately with `retry_after_too_long`. Exhausted retries or `--retries 0` report the final `http_status`.
- Manual redirect handling follows up to 10 hops per attempt; every hop must remain HTTP(S) without embedded credentials and passes through the scheduler. Retries restart from the original URL.
- HTML bodies (decoded bytes, 8 MiB bound), rendered DOM serialization (8 MiB bound), and images (`data:` decoded or HTTP, 4 MiB bound) are bounded while streaming; `Content-Length` is only an optional early-rejection hint. Current bounds are internal constants.

## Testing

```sh
# Format, lint, and docs
cargo fmt --all -- --check
cargo clippy --all-targets --all-features -- -D warnings
RUSTDOCFLAGS="-D warnings" cargo doc --no-deps

# Default non-browser suite (browser-enabled build; real-browser tests stay ignored)
cargo test --all-features

# HTTP-only build
cargo test --no-default-features

# Opt-in real-browser tests after installing browsers
grubby-hands install-browser chromium
cargo test --all-features -- --ignored
```

The default test suite uses local loopback fixture servers only and makes no external network calls. Real-browser tests are marked `#[ignore]` and require installed Playwright browsers; Firefox and WebKit cases are opt-in. Missing-engine tests point `PLAYWRIGHT_BROWSERS_PATH` at an empty temporary directory so host-installed browsers cannot mask the outcome. `cargo deny check` is the dependency/license policy gate when `cargo-deny` is installed.
