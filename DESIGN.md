# grubby-hands design

Status: agreed, updated after two independent reviews; skill distribution and releases added; link following added; linked documents/attachments and file-only Seed bundles added
Date: 2026-12-24, updated 2026-12-28

Authority: this document defines architecture, invariants, storage/recovery protocol, and internal module boundaries. `docs/specs/web-capture-v1.md` is the normative acceptance contract for externally observable behavior, CLI/library contracts, and testing decisions, as amended for link following by `docs/specs/link-following.md`. Where they overlap, the spec wins for external behavior and this document wins for internal architecture; overlapping text must be kept in sync.

## 1. Purpose

`grubby-hands` captures explicit public web pages and turns each one into an LLM-ready bundle. `index.md` is the model input. The raw page (`raw.html`, `raw.md` when the site serves Markdown, or `raw.<ext>` for a file-only Seed bundle), metadata, images, and downloaded linked files are sidecars for provenance, debugging, and reprocessing; they are not meant to be pasted into a model context.

The repository also ships a portable Agent Skill (`skills/grubby-hands/`) so coding agents can discover when to use the tool, keep captures in a workspace destination, and install the binary from published release archives when needed. The skill drives the existing CLI and `--json` Capture Report; it does not change capture semantics.

The tool has two faces:

- CLI binary: `grubby-hands`
- Library crate: `grubby_hands`

Both come from a single Rust 2024 package named `grubby-hands`.

## 2. Scope

### v1

- Accept one or more explicit HTTP(S) URLs.
- Fetch plain HTTP first and use a real headless browser only when the page needs rendering, or when `--render` is passed.
- Produce one clean Markdown document with technical-doc fidelity: headings, paragraphs, nested lists, GFM tables, fenced code blocks with language tags when detectable, content images, and links.
- Keep raw HTML and structured metadata.
- Download images referenced by the final content and rewrite those references to local paths.
- Download linked files (documents by default; risky documents and broader attachments opt-in), validate saved bytes, and rewrite successful links to same-bundle `attachments/...` paths.
- Capture explicit non-excluded Seed URLs serving non-HTML responses as file-only bundles (`raw.<ext>`).
- Process multiple URLs best-effort with per-URL status in a transient capture report.
- Preserve the last good bundle when a rerun fails.
- Be honest and polite: honest user agent, per-host throttling, bounded concurrency, backoff, no access-control bypass.
- Ship a portable Agent Skill with an installer script, plugin manifests, standard skill-directory installation, and `grubby-hands install-skill`.
- Publish browser-enabled release archives for macOS arm64 and Linux x86_64/aarch64 with checksums on GitHub Releases, with an optional Forgejo mirror.

### Link following (after v1)

- Opt-in Link Following (`--depth`, `--max-pages`, `--scope`): capture pages linked from the Markdown body of captured pages, breadth-first and bounded by a Page Budget, with robots.txt respected for Discovered URLs and a Discovered List in every bundle the Run commits. See section 4.9.

### Linked documents and attachments (after Link Following)

- Three independent file buckets: Documents (`--documents` / `--no-documents`, default on: `pdf`, `csv`, `epub`, `txt`), Risky Documents (`--risky-documents`, default off: Office/macro/ODF/RTF), and Attachments (`--attachments`, default off: archives, linked image files, audio/video, fonts). Excluded executable/installer/script extensions are never downloaded. Linked files download from every committed page into per-bundle `attachments/`, are validated by magic/container/text/SVG checks, and successful links are rewritten locally. Explicit non-excluded Seed URLs serving non-HTML responses become file-only bundles. See sections 4.3, 4.6, 4.8, and 5.3.

### Not in scope for v1

- Sitemaps, links outside the captured Markdown body, or whole-site mirroring.
- Offline-site fidelity: CSS, scripts, fonts, video, audio, and iframes are not saved.
- Excluded executable/installer/script Seed URLs (preflight `unsupported_media_type`), and non-HTML responses for browser refetch or Discovered URLs (`unsupported_media_type`); explicit non-excluded Seed URLs serving non-HTML responses are captured as file-only bundles.
- Private or authenticated pages, cookie import, or login flows.
- Clicking, scrolling, typing, infinite scroll, or scripted page interactions.
- CAPTCHA solving, WAF bypass, proxy rotation, fingerprint spoofing, or stealth patches.
- A robots.txt gate for Seed URLs (the URLs the caller supplies).
- Built-in private-address or egress filtering. Redirects, content images, linked file downloads, non-HTML Seed fetches/refetches, and browser subresources are page-controlled and untrusted; deployments handling untrusted pages must enforce network egress controls outside the tool.
- A configuration file. v1 is configured by CLI flags or the library API.
- Windows release targets, crates.io publishing, skill uninstall, `--agent`/`--dir` skill-install flags, or symlinking `.claude/skills` itself.
- HTTP-only release archives; releases ship the browser-enabled default build only.

### Deferred to v2

- Bounded auto-scroll before capture (`--scroll`).
- Automatic browser installation on first fallback.
- Conditional HTTP revalidation with `ETag` / `Last-Modified`.
- Optional session or cookie import for pages the user can already access.
- Built-in private-address/egress blocking for untrusted pages.
- Forgejo Actions release builds on the maintainer's server.

## 3. Technology choices

| Area | Choice | Notes |
| --- | --- | --- |
| Language | Rust 2024, current stable | Design verified on rustc 1.100.1 |
| HTTP client | `reqwest 0.13.x` | Async client, rustls, timeouts, decompression. Redirects are handled manually by our loop. No browser impersonation layer. |
| Main-content extraction | `dom_smoothie 0.20.x` | Readability-style extraction and metadata discovery. |
| HTML to Markdown | `htmd 0.8.x` | GFM tables, nested lists, fenced code blocks with language hints. |
| Markdown parsing | `pulldown-cmark 0.13.x` | CommonMark/GFM events with source offsets: site-served Markdown (frontmatter, title, link and image destinations) and the usable-Markdown predicate. No hand-rolled Markdown scanner. |
| Browser fallback | `playwright-rs 0.22.x`, optional | Chromium default; Firefox and WebKit selectable. |
| Async runtime | Tokio | Shared by HTTP and browser paths. |
| Serialization | `serde` / `serde_json` | Bundle metadata and capture reports. |
| CLI | `clap` | Argument parsing and help. |
| Hashing | `sha2` | Bundle and asset naming, asset checksums. |

Supporting dependencies, with exact crates and versions checked against the lockfile and license policy before implementation:

- URL normalization: `url` crate implementing WHATWG URL parsing/serialization.
- Time and durations: RFC 3339 timestamps, HTTP-date parsing for `Retry-After`, and human duration parsing. Candidate crates: `time`, `httpdate`, `humantime`.
- Backoff jitter: candidate `rand` or `fastrand`.
- Charset detection and decoding: candidate `encoding_rs` plus `chardetng`.
- HTML DOM manipulation for image normalization: candidate `scraper` or another html5ever-based crate.
- Destination locking: standard-library file locking where available; otherwise a vetted advisory-lock crate.

Versions were researched on 2026-12-24. Recheck releases and licenses before adding dependencies.

### Browser stack rationale

`playwright-rs` gives us real browser navigation, built-in network-idle waiting, request interception, and Chromium/Firefox/WebKit support. It is pre-1.0 and its build script assembles a bundled Node driver (roughly 130 MB) the first time the `browser` feature is compiled. Release binaries do not ship that driver; `install-browser` downloads the same pinned driver (digest-checked) into the per-user cache that `playwright-rs` searches. No system Node install is required. Each crate release expects matching Playwright browser builds, so browser installation must happen through the crate.

`chromiumoxide` was the main pure-Rust alternative. It is Chromium-only and leaves network-idle waits and request blocking to us, which adds more protocol code and failure modes for little benefit.

Browser support is a Cargo feature:

- Default features include `browser`.
- The CLI release build uses the default feature set.
- Library callers can use `default-features = false` for an HTTP-only build with no Playwright dependency or driver download.
- Feature-independent core code owns fetch-mode policy, JS-shell detection, and the usable-Markdown decision.
- Rendering requests that cannot be served are rejected before network work. The mode matrix is in section 4.2.

## 4. Capture pipeline

### 4.1 Input validation

- Every positional URL must parse as `http` or `https` with a host and no embedded credentials. Invalid arguments, invalid options, and conflicting flags stop the run before fetching and exit with usage code 2.
- The destination defaults to the current directory in the CLI and is set with `--dir`. The library requires an explicit destination. It is created if missing. An unusable destination is a run-level error, not a usage error.
- Duplicate normalized source URLs in one invocation are fetched once; the first occurrence keeps its position.
- `source_url` in outputs is the URL string supplied by the caller. URL identity, deduplication, bundle naming, ownership checks, and the pinning rules in section 4.8 use the normalized form.

### 4.2 Fetch modes and feature builds

The three modes are:

- **Auto (default):** in browser-enabled builds, fetch the URL over HTTP. If the response is a JavaScript shell, capture it in the browser instead.
- **Forced render (`--render` / `RenderMode::Always`):** go straight to the browser. No HTTP pre-fetch is made.
- **HTTP only (`--no-render` / `RenderMode::Never`):** never launch the browser.

`--render` and `--no-render` are mutually exclusive.

| Build | Auto | Forced render | HTTP-only |
| --- | --- | --- | --- |
| Browser feature enabled | HTTP first, browser fallback on JS shell | Browser only | HTTP only |
| Browser feature disabled | Behaves like HTTP-only mode | Configuration error before any network work (CLI exit 2) | HTTP only |

In a browser-disabled build, Auto does not attempt or simulate a browser. A detected shell with usable HTTP Markdown becomes `complete` with a `render_skipped` warning; an unusable shell HTML fails with `render_required`. A non-shell page yielding no usable Markdown fails with `no_usable_content`.

Browser-selection settings (`--browser`, `BrowserEngine` fields) are accepted but inert in a browser-disabled build when no render is requested. In a browser-disabled CLI build, the `install-browser` subcommand is unavailable and fails as a usage error (exit 2). In a browser-disabled library build, the installer function is not compiled.

### 4.3 HTTP fetch

- Send `User-Agent: grubby-hands/<version>` by default. `--user-agent` overrides it.
- Request headers say what the tool accepts: initial Seed HTTP requests and Discovered page requests send `Accept: text/markdown, text/html;q=0.9, application/xhtml+xml;q=0.9` (Markdown preferred); linked file downloads and browser-Seed HTTP refetches send `Accept: */*`; content image requests send `Accept: image/avif,image/webp,image/png,image/svg+xml,image/*;q=0.8`; every request sends `Accept-Language: en, *;q=0.5`.
- Follow redirects manually, up to 10 hops per attempt. Every hop must pass full URL validation (absolute HTTP(S), no embedded credentials) and goes through the shared request scheduler (section 7) before its request, just like the initial URL. Automatic redirect following in the HTTP client is disabled.
- A redirect target outside HTTP(S) fails the URL with `non_http_url`. A redirect target containing embedded credentials fails with `credentials_in_url`; the target is never requested.
- A retry restarts the request chain from the original source URL after backoff, with every request again passing through the scheduler. Redirects are counted per attempt.
- Record both the requested `source_url` and the final URL after redirects.
- Stream the decoded response body and enforce size bounds while reading: 8 MiB for HTML/Markdown pages and 4 MiB for images (buffered), 64 MiB for linked files and file-only Seed bodies streamed to a staging temp file with incremental SHA-256 and byte count (never buffering the file in memory). A `Content-Length` header over the bound may reject early, but absent or incorrect headers (including chunked with a misleading header) never bypass the streamed decoded check. HTML/Markdown/page-body excess fails `body_too_large`; file-bound excess is terminal (never retried), removes the partial temp file, and maps to `attachment_too_large` (`PageFetchError::FileTooLarge`). Each retry restarts from the original URL with the staging temp file truncated and byte count/SHA-256 reset.
- Save the decompressed HTTP body bytes verbatim as `raw.html` (HTML) or `raw.md` (Markdown), or stream them to `raw.<ext>` for a file-only Seed (section 5.3). Charset decoding is for extraction only and never rewrites the raw file.
- HTTP response routing: initial Seed requests stay `RequestKind::Page` with `PAGE_ACCEPT`; Discovered URLs use the same page fetch with 8 MiB. A 2xx response with `text/html` or `application/xhtml+xml` takes the HTML page path and `text/markdown` or `text/x-markdown` takes the Markdown source path (section 4.6), both under the 8 MiB page bound (HTML over bound -> `body_too_large`; a page response is never sniffed into a file). Any other 2xx final media type (including missing/empty, `application/octet-stream`, `text/plain`, PDF, ZIP, JSON, etc.) on an explicit non-excluded Seed streams the decoded body to staging under the 64 MiB file bound and becomes a file-only bundle after validation (section 5.3); HTML bytes served under a non-HTML/missing media type are rejected by the HTML byte guard (`unsupported_media_type` for Seeds, `attachment_download_failed` for linked files). Discovered URLs serving non-HTML responses fail `unsupported_media_type`. A Markdown response is never a JavaScript shell and never triggers the browser in Auto mode; forced render is unchanged (browser DOM). Final non-2xx responses, unsupported media types on Discovered URLs/refetch, and missing bodies fail without a new bundle; error pages are not captured.
- 401, 403, and 429 responses never trigger browser fallback. 401 and 403 are not retried. 429 is retried under the retry policy and then fails if still limited.
- Bot challenges fail the URL with `bot_challenge` (status attached): the site requires a human browser check. Detection uses generic vendor signals only, never per-site rules: a `cf-mitigated: challenge` or `x-amzn-waf-action: challenge`/`captcha` response header on any status, or a 403, 429, or 503 HTML response whose HTML document `<title>` is a documented challenge interstitial title (`Just a moment...`, `Attention Required! | Cloudflare`; case-insensitive, whitespace collapsed; foreign-namespace SVG/MathML `<title>` elements are not document titles). A challenge is never retried or followed, and HTTP fetch or Auto fallback never sends a detected challenge to the browser. A browser capture that encounters a challenge header on any status, or a challenge interstitial title on a 403, 429, or 503 HTML response, fails with `bot_challenge` and never commits the challenge page (section 4.5). A 2xx challenge response is not treated as a JavaScript shell. The same signals on a content image request fail that image with `image_download_failed`. For a non-2xx HTML response over the HTML size bound, challenge title inspection uses the bounded body prefix up to the bound; a title beyond that prefix is not inspected. Browser captures inspect the rendered DOM title before the DOM size rejection.
- Downloaded file guards and validation order (after fetch; validators run on the staged file after network permits are released): HTTP/fetch failures -> decoded stream > 64 MiB (`attachment_too_large`) -> empty body (`attachment_type_mismatch`) -> HTML byte guard (4 KiB prefix after optional UTF-8 BOM/ASCII whitespace, case-insensitive `<!doctype html`/`<html`/`<body` with delimiters, comments not skipped; linked `attachment_download_failed`, Seed `unsupported_media_type`) -> executable guard (final response URL path has an excluded extension; exact executable/installer/script Content-Type essence sets; bounded magic checks for ELF, PE with valid `PE\0\0` at `e_lfanew`, Mach-O/fat, RPM, deb `!<arch>\n` with first `ar` member `debian-binary`, squashfs, ISO `CD001`, and for `bin`-destination ZIP central directories containing `AndroidManifest.xml` or `classes.dex`; linked `attachment_type_mismatch`, Seed `unsupported_media_type`) -> extension-specific validation against the saved extension (`attachment_type_mismatch` for both): PDF `%PDF-`, RTF `{\rtf`, legacy Office OLE header, bounded ZIP central-directory structure (EOCD in last 65,557 bytes, single disk, count != `0xFFFF`, `cd_size` <= 16 MiB, local-header `PK\x03\x04` cross-check with matching filename; plain `zip` structural only), OOXML required `[Content_Types].xml` plus main part (`docx`/`docm` `word/document.xml`, `xlsx`/`xlsm` `xl/workbook.xml`, `pptx`/`pptm` `ppt/presentation.xml`) with `vbaProject.bin` rejected for non-macro formats, ODF/EPUB first stored method-0 unencrypted `mimetype` matching exact MIME, archive magic (`gz`/`tgz`/`tar.gz` `1F 8B`, `bz2`/`tar.bz2` `BZh`, `xz`/`tar.xz` `FD 37 7A 58 5A 00`, `zst`/`tar.zst` `28 B5 2F FD`, `7z`, `rar`, bare `tar` `ustar` at 257), image magic (PNG/JPEG/GIF/WebP/BMP/ICO/TIFF/AVIF ISO BMFF `ftyp` with `avif`/`avis`), audio/video/font magic, text checks for `txt`/`csv`/`json`/`xml`/`yaml`/`toml` (non-empty, rejecting bytes `0x00..=0x08`, `0x0B`, `0x0E..=0x1F`, `0x7F`; printable `%PDF-` text allowed), SVG root check after optional BOM/prolog within 64 KiB requiring `<svg` with delimiter, and `bin` (non-empty passing HTML/executable guards only). Linked files validate against the link URL extension; file-only Seeds validate against the chosen `raw.<ext>`.
- Failed responses keep bounded, non-secret diagnostics in the Capture Entry error's `diagnostics` object (section 5.5): final response `Content-Type` when available, whitespace-collapsed HTML `<title>` when an inspected response exposed one, the matched challenge signal for `bot_challenge`, and the over-limit `Retry-After` seconds for `retry_after_too_long`. Raw headers, cookies, and bodies are never kept. Error message prose includes the same facts where relevant; failed URLs still leave no bundle or response artifact on disk.

### 4.4 JavaScript-shell detection and fallback

Shell detection is a feature-independent core policy. A page is classified as a JavaScript shell only when low readable body text is combined with at least one shell marker:

- script-heavy markup with almost no readable body text;
- an empty/root-only application mount element;
- primary content confined to `<noscript>`.

Low readable text alone is not a shell. A response carrying a bot-challenge signal (section 4.3) fails before shell detection, so a 2xx challenge is never a shell. A plain empty HTML document, an image-only HTML page without shell markers, or an otherwise empty non-script page is not classified as a shell; it goes through extraction and fails with `no_usable_content`. Exact thresholds are internal constants tuned against fixtures and not public configuration.

If shell signals are present:

- With rendering enabled (browser-enabled Auto), follow the browser outcome table in section 4.5.
- With rendering disabled (`--no-render` or browser-disabled Auto): extract usable Markdown from HTTP HTML. Success keeps a `complete` bundle with a `render_skipped` warning; failure is `render_required`.

Metadata invariant: `fetch.mode` names the source that produced the saved bundle bytes. `fetch.browser` and `fetch.render_reason` are non-null exactly when `fetch.mode` is `browser`. A partial bundle kept from HTTP HTML after a failed Auto browser attempt records `fetch.mode: http`, null browser/render reason, and the `render_fallback_failed` warning. File-only bundle bodies always come from an HTTP fetch or HTTP refetch, so they record `fetch: {mode: http, browser: null, render_reason: null}`, `final_url` and `http_status` from that HTTP fetch/refetch, and `extraction.mode: source_document`. The warning code is the structured signal for the fallback; message prose is not contractual.

### 4.5 Browser capture and outcomes

- The default engine is Chromium. `--browser firefox` and `--browser webkit` select Playwright's builds for those engines.
- Browser capture is serialized one page at a time across the run. The browser process is launched lazily on the first capture and reused sequentially for that run; each capture uses a fresh context and closes it afterward.
- A browser capture acquires one global scheduler permit and the per-host gate for its source URL's host from before navigation through DOM capture, respecting any existing host cooldown. Playwright controls the browser's own subresource requests; those subresources are not individually limited by the scheduler (section 7).
- Rendered pages use the browser's normal user agent. No stealth patches or anti-detection flags are enabled.
- `--timeout` limits browser navigation through the load event. A timeout before the load event completes is a navigation/load failure, not a late capture. After the load event, wait for network idle and DOM stability up to a fixed internal settle bound; when that settle bound expires, capture the current DOM instead of failing. Transient DOM serialization errors caused by an in-progress navigation during the settle wait are retried within the settle bound, keeping the last obtained DOM; only failing to obtain any DOM fails the capture. Browser captures are not retried; `--retries` applies only to plain HTTP requests.
- The browser does nothing interactive: no clicks, scrolling, typing, or tab switching.
- Track main-frame document responses during navigation and settle. When `goto` aborts into a download (`net::ERR_ABORTED`/"Download is starting") or `page.url()` lands on a non-HTTP viewer URL (for example Chromium's `chrome-extension://` PDF viewer) and the tracked main-frame response has a non-empty non-HTML media type, produce a non-DOM browser capture outcome carrying the tracked response's HTTP URL, status, media type and challenge header (no DOM serialization) instead of `browser_capture_failed`/`non_http_url`. Ordinary non-abort navigation failures and tracked responses with HTML or missing media type keep the page policy path (`browser_capture_failed` for navigation errors, normal DOM extraction for page outcomes). Normal captures record the final URL, main-document HTTP status when available, main-document media type when available, whether that response carried a documented vendor challenge header, and the rendered DOM serialized as HTML.
- Missing engine versus capture failure: the adapter classifies Playwright's explicit browser-not-installed result (or an equivalent preflight check that the managed browser executable is absent), and a missing Playwright driver, as `browser_missing`; both are fixed by `install-browser`. Any launch error when the browser is present, including missing Linux system libraries, crash, or permission errors, is `browser_capture_failed`. Unit tests cover the adapter's error mapping; integration tests simulate a missing engine with an empty browser cache. Failure messages for `browser_capture_failed` name the engine and suggest rerunning `grubby-hands install-browser <engine>` and checking system prerequisites; the structured code remains `browser_capture_failed`.

Browser outcome table:

| Browser phase or result | Auto mode (browser enabled) | Forced render | Error / metadata |
| --- | --- | --- | --- |
| Engine not installed | If HTTP HTML yields usable Markdown: `partial` HTTP bundle + `render_fallback_failed`; otherwise `failed` | `failed`, no HTTP fallback | `browser_missing` when the URL fails; fallback bundle uses `fetch.mode: http`, browser/render reason null |
| Engine present, launch fails (including missing system libraries) | Same HTTP fallback rule as above | `failed`, no HTTP fallback | `browser_capture_failed` when the URL fails; fallback fields as above |
| Navigation/load fails or `--timeout` expires before load; or DOM serialization errors before a DOM is available | Same HTTP fallback rule as above | `failed`, no HTTP fallback | `browser_capture_failed` when the URL fails; fallback fields as above |
| Final browser URL is outside HTTP(S) | Hard failure, no HTTP fallback | `failed` | `non_http_url` |
| Final browser URL contains embedded credentials | Hard failure, no HTTP fallback | `failed` | `credentials_in_url` |
| Final main-document response is a bot challenge: vendor challenge header on any status, or 403/429/503 HTML whose `<title>` is a challenge interstitial title | Hard failure, no HTTP fallback | `failed` | `bot_challenge` with status attached and challenge diagnostics |
| Main-document response status is non-2xx (not a bot challenge) | Hard failure, no HTTP fallback | `failed` | `http_status` with status attached and response diagnostics when available |
| Main-document media type is available and is not HTML/XHTML | Seed: policy checks URL/challenge/status first, then refetches the browser main-document response URL over plain HTTP (`Asset` kind, `Accept: */*`, 64 MiB file stream, no page delay) into a file-only bundle with HTTP provenance; Discovered URL: hard failure, no HTTP refetch | Seed: same HTTP refetch path after URL/challenge/status checks; Discovered URL: `failed` | Discovered: `unsupported_media_type`; Seed refetch HTML/XHTML or Markdown media -> `unsupported_media_type`; refetch non-2xx/challenge/transport uses existing HTTP entry codes; Seed file-only metadata/index record refetched `final_url`/`http_status`, `fetch.mode: http`, browser/render reason null |
| Serialized rendered DOM exceeds the size bound | Hard failure, no HTTP fallback | `failed` | `body_too_large` |
| Settle bound expires after load | Not a failure; capture current DOM and continue | Same | No error; continue to extraction |
| Rendered DOM yields no usable Markdown after extraction and fallback | Hard failure, no HTTP fallback | `failed` | `no_usable_content` with response diagnostics when available |
| Rendered DOM yields usable Markdown | Bundle uses rendered DOM | Bundle uses rendered DOM | `fetch.mode: browser`, engine set, `render_reason: js_shell` (Auto) or `forced` (forced render) |

If the forced render path fails, the URL is `failed` with no HTTP fallback because no HTTP pre-fetch occurred. In Auto mode, only the first three capture-failure rows permit HTTP fallback; all policy or content failures after navigation are hard failures (except the Seed non-HTML refetch path, whose refetch failures are final for that Seed and never fall back to the HTTP shell HTML). Missing engine errors for render requests name `grubby-hands install-browser <engine>`. Capture never downloads a browser.

### 4.6 Decoding, extraction, and Markdown

- For HTTP HTML, `raw.html` holds the decompressed bytes exactly. Decode a separate in-memory string for extraction using this precedence: byte-order mark; HTTP `Content-Type` charset; in-document `<meta charset>` or `http-equiv` charset; statistical encoding detection when nothing is declared; UTF-8 fallback with replacement. Unicode encodings are supported through `encoding_rs`-class decoding.
- For browser capture, the rendered DOM is already a Unicode string; `raw.html` is its UTF-8 serialization.
- Default extraction runs Readability-style main content. `--full` skips readability and converts the whole body after removing non-content elements.
- Plain HTTP extraction does not execute scripts or expand lazy custom-element/shadow-DOM templates; client-rendered sections absent from the HTTP HTML remain empty. For example, a lazily loaded table may be an empty custom element whose template holds only a `<noscript>` placeholder over HTTP; browser rendering is required when that content is needed.
- Non-content elements stripped in full-body mode are `script`, `style`, `noscript`, `template`, elements with the `hidden` attribute, and elements whose inline style declares `display: none` or `visibility: hidden`. External stylesheets and computed styles are not evaluated, and `aria-hidden` alone is not a hiding signal.
- If default extraction errors or yields too little usable content, fall back to whole-body conversion, record an `extraction_fallback` warning, and set extraction mode to `fallback_full`.
- Converted HTML writes compact GFM tables: one space around each cell's text, `---` delimiter cells and empty cells as `| |`, with no column padding. Cell text is unchanged, and nothing outside tables (code blocks included) is touched. Markdown sources are never reformatted.
- Code block language hints come from generic conventions only: `language-<x>` or `lang-<x>` class tokens (alone or after a prefix ending in a separator, such as `code-lang-html`), `data-lang`/`data-language`, `brush: <x>`, and `highlight-<x>`/`highlight-source-<x>` on the block or its nearest wrappers. There are no per-site rules.
- Markdown source path: a site-served Markdown response is decoded as UTF-8 unless a BOM or the `Content-Type` charset parameter says otherwise, and saved verbatim as `raw.md`. `index.md` is our frontmatter plus the source Markdown with a leading YAML frontmatter block removed (`raw.md` keeps it); no readability, cleanup, or reformatting is applied, and `--full` has no effect. The title is the source frontmatter `title` (a one-line plain or quoted scalar), else the first ATX level-one heading (`# Title`); byline, site name, and publish date are null. Destinations of inline links and images and of reference definitions they use are located with `pulldown-cmark` source offsets and rewritten in place, byte-precise; every other byte stays as served. Markdown lines inside a standalone JSX/MDX component wrapper block (a capitalized tag such as `<Frame>` followed by Markdown before the next blank line) are parsed as Markdown for this purpose. A destination whose written text does not match the parsed URL once backslash escapes are removed (an entity reference, say) and raw HTML inside the Markdown are left untouched. Extraction mode is `source_markdown`; the usable-Markdown check (section 6) applies, and an unusable source fails with `no_usable_content`.
- Resolve relative links and image URLs against the final URL using document base-URL rules (Markdown sources have no base element; the final URL is the base). Keep ordinary page links as remote absolute URLs (ADR 0002 remains in force for page links); do not strip query parameters or tracking parameters. Only successful same-bundle linked files are rewritten locally (below).
- Linked file attachments: after `process_images`, a shared `markdown` link scanner (`Tag::Link` only; inline, reference/collapsed/shortcut, autolinks, and Markdown inside standalone JSX/MDX wrapper blocks; never images, code, or raw HTML) emits parser URL plus destination-token and construct spans located by syntax boundaries (so entity-escaped destinations get exact spans). Candidate resolution on a link's parser URL: if it parses directly as absolute HTTP(S) without credentials use it; else if it is not a local bundle asset path (`assets/` or `./assets/`) resolve against the page `final_url` and require HTTP(S) without credentials; otherwise skip. Identity is the WHATWG-normalized URL with fragment cleared and query preserved; occurrences with fragment variants share one candidate/file while rewritten local links keep each occurrence's `#fragment`. Extensions are the percent-decoded last path segment suffix: compound suffixes `tar.gz`/`tar.bz2`/`tar.xz`/`tar.zst` first, otherwise text after the last dot when non-empty (leading-dot `.pdf` counts, trailing dot none), ASCII lowercase. Only extensions in enabled buckets download (Documents `--documents` default on; Risky Documents `--risky-documents` default off; Attachments `--attachments` default off); excluded executable/installer/script extensions and disabled buckets are skipped with zero requests and links unchanged. Unique candidates resolve concurrently up to `scheduler.concurrency()` through `Asset` scheduler permits into staging temp files, are validated in the authoritative order above, and are renamed into lazily created `attachments/<stem>-<hash8+>.<ext>` (stem from percent-decoded last segment minus suffix sanitized to ASCII letters/digits/hyphens capped 48 with fallback `attachment`; hash is SHA-256 of the fragment-cleared normalized identity with 8-char suffix extended by 4 on collisions among successful attachments in first-appearance order; extension is lowercase URL extension, compound kept). Metadata `attachments[]` and attachment warnings follow first-appearance order after extraction/capture/image warnings. Successful inline/reference links replace only the destination token span (reference definitions once for all users); autolinks replace the whole `<...>` construct with `[<escaped parser url>](<local attachment path>#frag)` escaping `\`, `[`, `]`, `<`, `>` in link text; link text, titles, fragments, prose, JSX wrapper tags, and all unrelated bytes stay exact, and `raw.html`/`raw.md` are untouched. Failed links stay at their pre-attachment destinations and mark the bundle `partial` with `attachment_download_failed`, `attachment_too_large`, or `attachment_type_mismatch` warnings carrying the fragment-cleared normalized identity as `url`.
- Every frontmatter value is a string. Serialize all scalar values as safely escaped double-quoted YAML scalars (JSON-compatible escaping is acceptable) or with a maintained YAML writer; never interpolate raw text.

### 4.7 Content images and assets

Image processing is tied to what the Markdown conversion actually emits. Images in a Markdown source take the same pipeline from step 4 on: each image destination becomes a placeholder, and resolution, download, naming, rewriting, warnings, and `partial` status are identical.

1. In the cleaned content HTML (not in Markdown sources), first drop images without a usable source, then drop the second image of each theme-variant pair: exactly two consecutive images in the same block with the same non-empty alt text, keeping the first. A run of three or more same-alt images is a gallery and is kept whole. Images are consecutive when they are siblings, or each sits alone in a text-free `picture`, `span`, `div`, or `a` wrapper and those wrappers are siblings, with no text or other image between them (whitespace, comments, and text-free elements such as icon-only buttons do not separate); the dropped variant is removed with its wrapper. Pages commonly ship one image per color theme and hide all but one with CSS, which a capture cannot apply. Images with different or empty alt text, or separated by text, are all kept. Dropped images are never downloaded. Then normalize each content image to one deterministic chosen source and replace its target with an internal unique placeholder. Remove competing `srcset` candidates so conversion emits one image reference per placeholder.
2. Source selection: check lazy attributes `data-srcset`, `data-src`, `data-original`, and `data-lazy-src` before ordinary `srcset` and `src`. For `srcset`, choose the largest width descriptor; if there are no width descriptors, choose the highest density descriptor (default 1x); break ties by earlier candidate order. For `<picture>`, use the first `<source>` that yields a usable candidate with an image or unspecified type, otherwise its `<img>`.
3. Convert the cleaned HTML to Markdown. Only placeholders that survive into the final Markdown body are resolved. Unused candidates are never downloaded, so `assets/` matches the images actually referenced by `index.md`.
4. Classify each surviving source after resolution against the final URL and document base URL:
   - Absolute HTTP(S) URLs without embedded credentials are downloaded by the plain HTTP client through the shared scheduler gates (global and per-host, without the one-second page-request delay), with the honest user agent, streamed size bound, timeout, retry policy, and manual HTTP(S)-only redirect handling. A source URL that is not fetchable by design (non-HTTP(S) scheme, `blob:`, or HTTP(S) with embedded credentials) is `image_unsupported_source`. A redirect hop outside HTTP(S), with embedded credentials, exceeding 10 hops, or any other fetch failure is `image_download_failed`.
   - `data:` URIs with a recognized image media type are decoded in memory, subject to the image size bound. Invalid data or decode failures are `image_download_failed`; oversize is `image_too_large`.
   - `blob:` URIs, other non-HTTP(S) schemes, and `data:` URIs whose media type is not a recognized image type are `image_unsupported_source`.
5. A downloaded image is accepted only when its response media type is a recognized image type, or when the media type is missing or `application/octet-stream` and the URL path has a recognized image extension. A 200 response that is HTML or another non-image type is `image_download_failed`. Saved bytes (HTTP and decoded `data:`) must then match the chosen saved image extension (media-type first, URL fallback; `jpeg` canonicalized `jpg`, `tif` -> `tiff`, `data:` uses its normalized declared media type): image magic checks (PNG, JPEG, GIF, WebP, BMP, ICO, TIFF, AVIF `ftyp` brands `avif`/`avis`) and the SVG root rule (after optional BOM/XML declaration/comments/DOCTYPE prolog within 64 KiB) apply; mismatch yields `image_download_failed` with the existing replacement/warning rules (`partial`).
6. Save original image bytes without resizing or re-encoding. SVG is stored as bytes and never rendered or executed by the tool. Decoded data-image bytes are treated identically.
7. Asset file naming: stem from the percent-decoded last path segment without its extension, sanitized to ASCII letters, digits, and hyphens, truncated to 48 characters, with fallback `image`; for `data:` images the stem is `image`. The hash suffix is the first 8 lowercase hex characters of SHA-256 over the full resolved source URI string; extend the suffix to 12, 16, and so on if two distinct source URIs in one bundle would otherwise collide. Extension comes from the recognized response media type (or data-URI media type) first, otherwise a recognized image extension from the URL path, otherwise `.img`. Common image media types map to `png`, `jpg`, `gif`, `webp`, `svg`, `avif`, `bmp`, `ico`, and `tiff`.
8. Repeated resolved source URIs share one asset. Assets are listed in order of first appearance in the final Markdown body.
9. The full `data:` payload is never copied into `index.md`, metadata, or warnings. For metadata and warnings, a data image source is represented by the bounded identifier `data:<normalized-media-type>;sha256:<16hex>`, where `<normalized-media-type>` is lowercase type/subtype with parameters stripped (sanitized to `[a-z0-9.+-/]`, capped at 64 characters, fallback `application/octet-stream`) and `<16hex>` is the first 16 lowercase hex characters of SHA-256 over the full resolved data URI. Successful data assets use that identifier as `assets[].url`; failed data images use it as the warning `url`. Warning messages for data images never include the payload.
10. On success, replace the placeholder with the relative `assets/...` path. On failure, replace the placeholder with the short marker `[image omitted: data:<normalized-media-type>; sha256:<16hex>]` for `data:` sources, or with the original resolved source URI for HTTP(S) and `blob:`/other scheme sources. Add the structured warning (`image_download_failed`, `image_too_large`, or `image_unsupported_source`) and mark the bundle `partial`. Output size for failed data images stays bounded by the marker.

### 4.8 URL identity, naming, bundle storage, and retention

**URL identity and naming**

- Normalized source URL (identity string) is the WHATWG URL serialization produced by parsing the absolute HTTP(S) URL with the `url` crate and then clearing the fragment. This pins lowercase scheme and host, default-port removal, IDNA host serialization, dot-segment resolution, empty path becoming `/`, and WHATWG percent-encoding normalization; path and query are kept as serialized, with no query sorting or parameter stripping. Embedded credentials are rejected before normalization.
- The normalization algorithm and its golden vectors are a versioned contract. Changing them is a breaking identity change that requires a schema or migration decision so existing bundles are not silently treated as foreign collisions.
- Bundle directory name: `<host>-<slug>-<hash8>`.
  - Host segment: normalized host plus a non-default port when present; lowercase; replace every character outside ASCII letters, digits, `.` and `-` with `-`; collapse runs of `-`; trim leading and trailing `.` and `-`; truncate to 64 characters and trim trailing `-`; fallback `host`.
  - Slug: split the raw path on `/`, take the last non-empty segment (trailing slashes ignored), percent-decode it, lowercase, replace runs outside ASCII letters and digits with `-`, trim `-`, truncate to 48 characters, trim `-`, and fallback to `index`. Percent-encoded slashes become separators inside the chosen segment and are sanitized to `-`.
  - `hash8`: first 8 lowercase hex characters of SHA-256 over the normalized source URL string.
- Asset naming follows section 4.7; attachment naming follows section 4.6. All bundle, asset, and attachment names are deterministic and covered by golden tests.

**Destination locking and reserved names**

- Prefix `.grubby-hands.` is reserved in destinations for tool-owned state. Exact reserved entries:
  - `.grubby-hands.lock`: persistent lock file. Never unlink it during normal operation; waiting processes may hold it open.
  - `.grubby-hands.staging.<bundle-name>.<nonce>`: staging directory, where `<nonce>` is exactly 16 lowercase hex characters and `<bundle-name>` matches the generated bundle-name character set.
  - `.grubby-hands.trash.<bundle-name>.<nonce>`: trash directory from an interrupted or active swap.
- A run acquires an exclusive advisory lock on `.grubby-hands.lock` before orphan recovery, ownership checks, and replacement, and holds it for the whole run. Runs sharing a destination serialize; runs in different destinations may proceed in parallel.
- Error precedence: `destination_unusable` means the destination does not exist and cannot be created, or exists but is not a directory/ cannot be accessed as one. If the destination is a usable directory but `.grubby-hands.lock` cannot be created, opened, or locked (including a read-only directory or a directory occupying that path), the error is `destination_lock_failed`. Waiting for another run's lock is not an error.
- Orphan recovery at run start, under the lock:
  - Remove regular-directory entries matching the exact staging pattern. Symlinks and non-directories are never followed or removed, even if their names match.
  - For regular-directory entries matching the exact trash pattern: derive the target bundle name from the name, restore the trash to the target if the target does not exist, otherwise remove the trash directory. Symlinks and non-directories are ignored. If the target path exists as any entry, the trash is removed, not restored.
  - Leave `.grubby-hands.lock` and any other entry (including legacy root manifests and manifest temp files) untouched.
  - Because tool-created staging/trash names are deterministic in structure, tests and recovery can seed or inspect crashed states.

**Bundle ownership and collision timing**

A target directory counts as a tool-owned bundle only when all of these hold:

- the path is a real directory, not a symlink;
- its name equals the bundle name derived from the current normalized source URL;
- `metadata.json` parses with a supported `schema_version` (1, 2, 3, or 4), status `complete` or `partial`, and a `source_url` whose normalized form equals the current normalized source URL;
- every referenced path (`metadata.json`, `index.md`, the raw file, every listed asset path, and every listed attachment path) is a non-empty relative path whose components are all normal (no `.`, `..`, empty segment, absolute prefix, or backslash), and each component is checked from the bundle root with `fs::symlink_metadata` to confirm no symlink, ending at a regular file leaf. This strict component walk intentionally hardens schemas 1-3 too;
- schema 1: raw file is `raw.html`; schemas 2 and 3: `artifacts.raw` is `raw.html` or `raw.md`; schema 4 uses mutually exclusive branches: page mode requires `extraction.mode` in `main`/`full`/`fallback_full`/`source_markdown`, `artifacts.raw` in `raw.html`/`raw.md`, and an `attachments` key (array, empty allowed; each item directly `attachments/<filename>` with non-empty filename); file-only mode requires `extraction.mode == source_document`, `artifacts.raw` matching `raw.<ext>` where `<ext>` is `[a-z0-9]+(\.[a-z0-9]+)*` up to 32 chars and not `html`/`htm`/`xhtml`/`md`, and `assets`, `attachments`, and `discovered` keys present and empty (any other raw name or branch mix is foreign).

Excluded Seed preflight: after the collision check in `RunPage::preflight`, an explicit Seed whose URL path has an excluded executable/installer/script extension fails with `unsupported_media_type`, `final_url: null`, per-URL `status: failed`, zero requests and zero browser launches, no staging directory, and exit code 1 (schema 3 JSON report on `--json`). When a prior owned bundle exists at the target it is left untouched and reported with `retained: true`, its bundle path, and its prior warning count; collision takes precedence when both apply.

Collision handling happens at two points:

1. At run start, after orphan recovery and while holding the destination lock, validate each unique URL's target before scheduling any network work. If the target exists and is foreign, fail that URL immediately with `collision`, `final_url: null`, `bundle: null`, `retained: false`, and issue no request for it.
2. Immediately before replacement, revalidate ownership under the lock. If the target changed to foreign during the run, fail that URL with `collision`, remove staging, and leave the path untouched.

**Crash-safe replacement protocol**

1. Write the complete new bundle into staging and flush its files where supported.
2. If the target does not exist, rename staging to target and sync the destination directory where supported.
3. If the target is owned, rename target to a hidden trash directory, rename staging to target, sync the destination directory, then delete trash. If the second rename fails, attempt to rename trash back to target and remove staging; the old bundle is then retained.
4. If the target is foreign, fail the URL as `collision` and remove staging. The foreign directory is untouched.
5. Once the rename of staging to target and the directory sync succeed, the new bundle is committed and the URL's complete/partial result is final. Failure to delete the old trash afterward is not a per-URL failure; it leaves the trash for next-run orphan recovery and may be logged.

During Link Following, step 1 happens when the page is captured but steps 2 to 5 wait until the Run's last level finishes (section 4.9); the protocol itself is unchanged. Staging is owned by an RAII workspace created after usable extraction (before image and attachment downloads), or lazily on the first file-body write for an initial Seed HTTP fetch, so unusable pages and HTML/Markdown Seeds never create a staging directory. Dropping an uncommitted workspace or `StagedBundle` removes staging immediately on early returns, panics, `JoinSet::abort_all` cancellation, and swap failure without waiting for next-run orphan recovery. Attachment temp parts live in staging and are removed on failure, retry, or abort; `attachments/` is created lazily on the first successful attachment and omitted when empty; streamed files are synced before rename.

If rollback cannot restore after a swap error, the run reports failure and the next run's orphan recovery restores from trash if the target is absent. Interrupted replacements therefore leave or restore a complete bundle, never a partially written bundle. Strictly this is crash-safe serialized replacement, not a single-syscall directory exchange; readers must tolerate a brief target-absent window during a swap.

**Retention on failure (keep last-good)**

- Each URL starts in a new staging directory. If the new capture fails before a usable replacement bundle is ready, any previously owned bundle for that normalized source URL is left untouched and reported as the retained last-good bundle.
- Capture Report entry for a failed URL:
  - If an owned bundle remains after the run: `status: failed`, `bundle` is that bundle's destination-relative directory, `retained: true`, `warnings` is the count from that bundle's metadata, and `error` describes this run's failure.
  - If no owned bundle exists (fresh capture failed, preflight collision, or foreign collision at revalidation): `bundle: null`, `retained: false`, `warnings: 0`, and `error` is set.
- A newly produced usable bundle replaces the previous owned bundle even when the new bundle is `partial` (for example, one image failed); `retained` is then `false`.
- A failed fresh URL leaves no bundle directory. Staging never appears as a bundle. Foreign directories are never modified or deleted.

### 4.9 Link Following

Opt-in with `--depth N` (N ≥ 1). The externally observable contract is `docs/specs/link-following.md`; the deferred commit is recorded in `docs/adr/0002-deferred-commit-for-link-following.md`. Terms follow `GLOSSARY.md`.

**Configuration**

- `--depth <N>` (default 0), `--max-pages <N>` (default 15, at least 1), `--scope <host|any>` (default `host`). `--max-pages` or `--scope` at depth 0, or `--max-pages 0`, is a usage error (exit 2) before network work. Depth 0 performs no Link Following page selection, no robots.txt fetch, and commits each bundle as soon as it is ready; per-page linked attachment downloads still run at depth 0 according to the file flags.

**Link source and identity**

- Links come only from the final Markdown body of a page captured as `complete` or `partial`, after link resolution: inline links, reference-style links, and autolinks located with `pulldown-cmark`. Image destinations and raw HTML inside the body are not links. This is the same body for every extraction mode, so `--full` follows whatever navigation it keeps and default extraction follows main content only.
- Each link must be HTTP(S) without embedded credentials; identity is the v1 normalized URL (section 4.8, fragment cleared). Self-links are ignored. Query strings are part of identity.
- Link followability uses the shared `filetypes` classification on the percent-decoded last path segment (compound suffixes first, leading-dot `.pdf` counts, trailing dot has no extension): any downloadable bucket extension (Documents, Risky Documents, Attachments) or excluded executable/installer/script extension is skipped before any request, robots fetch, or budget check and counted nowhere, regardless of `--documents`/`--risky-documents`/`--attachments`. `.html`, `.php`, `.json`, and extensionless paths stay followable. A Discovered URL that still serves a non-page response fails with `unsupported_media_type`.
- Linked file Attachments are not Discovered URLs: after each committed page at any depth (including depth 0 and the maximum depth) their enabled links download through `Asset` scheduler requests without robots.txt checks, Link Scope, Page Budget, Capture Entries, Discovered List entries, or page spacing. File-only Seed bundles are likewise isolated from Link Following: `settle_level` emits no links, skips `CapturedIndex` registration, registers the page's final URL as seen so it is never re-followed, adds a Seed's final redirect host to the Seed host set for `host` scope, and `commit_staged` commits the bundle with an empty Discovered List; no page's `discovered` list or frontmatter ever names a file-only bundle. A page linking a file-only Seed URL still downloads its own attachment copy when its link extension is an enabled bucket.

**Scope**

- `host`: the link's hostname (case-insensitive, scheme and port ignored) equals the hostname of any Seed URL's source URL or final URL. `any`: every HTTP(S) link.
- A page whose final URL is out of scope is captured, but its links are not followed.

**Traversal and Page Budget**

- Level-synchronous breadth-first traversal: every capture at depth k finishes (staged or failed) before depth k+1 is selected, so the selected set does not depend on fetch timing. Within a level, captures run concurrently under the unchanged shared scheduler.
- Candidates for depth k+1 are ordered by the discovering page's run order, then first appearance in its body. URLs already seen in the Run (seed, queued, or captured) are skipped. Selection walks candidates in order: drop out-of-scope, check robots.txt, then take one unit of Page Budget and capture. After the budget is exhausted, remaining in-scope candidates of this and later levels are counted as `budget` and not fetched.
- Seed URLs never consume budget. Every selected Discovered URL does, whatever its outcome (preflight `collision` included).
- Collision preflight (section 4.8) runs for each selected Discovered URL under the held destination lock before its first request.
- Final-URL duplicates: if a Discovered URL's normalized final URL equals that of a page earlier in run order (seeds first, then breadth-first order), its staged bundle is discarded and it gets no Capture Entry; Discovered Lists resolve links to it to the earlier page's bundle.
- Pages at depth N contribute no candidates.

**robots.txt**

- Discovered URLs only. A per-run cache keyed by origin (scheme, host, port) fetches `/robots.txt` once, before the origin's first Discovered URL is selected. The fetch is a scheduler page request with v1 redirects, retries, `Retry-After`, timeout, and a streamed size bound.
- Per-level prefetch: when Page Budget remains at the start of a level's selection, the cache fetches robots.txt for every not-yet-read origin among the level's unseen in-scope candidates concurrently under the shared scheduler (global permits and per-host gates unchanged), then the ordered walk checks candidates against the known outcomes. Selection and `links_not_followed` are the same as with one-at-a-time checks, and unreachable origins' timeouts and retries add up only beyond `--concurrency` origins at a time. A prefetch task that fails unexpectedly fails the Run with `internal_error`, as a capture task does. Accepted trade-off: robots.txt may be fetched from origins the Page Budget never reaches.
- Parsed with `texting_robots` for the `grubby-hands` product token. 2xx parses rules; 4xx other than 429 allows all; 429, 5xx after retries, transport failure, or any bound/redirect failure disallows the origin for the Run.
- `Crawl-delay` up to 30 seconds raises the page spacing of every later page request to that host in the Run to `max(--delay, Crawl-delay)`; a larger value, or an unparseable robots.txt, disallows the origin for the Run.
- Disallowed URLs consume no budget, get no entry, and are counted as `robots`. Redirect hops of an allowed Discovered URL are not rechecked.

**Deferred commit and Discovered List**

- With depth ≥ 1, each usable capture is written to staging (section 4.8 protocol step 1) and held. After the last level, the run computes each staged bundle's Discovered List, rewrites that bundle's `index.md` frontmatter and `metadata.json` in staging, and then commits bundles in run order through revalidation and the crash-safe swap.
- A Discovered List names, in first-appearance order in the bundle's body, each distinct linked page staged as `complete` or `partial` in this Run (seeds included, self excluded): `url` (normalized link target), the linked page's `title`, and its bundle. Two links resolving to the same bundle keep the first. Lists are computed before commits, so a rare commit failure can leave an entry pointing at a retained or missing bundle.
- `failed` entries are final when they fail; `complete`/`partial` entries (including file-only Seed bundles) are final at commit. On a run-level error, staged bundles are dropped and their RAII staging workspaces remove staging immediately; only finalized entries are reported. Crash leftovers are ordinary staging directories for next-run orphan recovery.
- Staging holds at most the seeds plus the Page Budget of bundles at once.

## 5. Output contracts

### 5.1 Destination layout

```text
<destination>/
  .grubby-hands.lock                         # persistent, tool-owned
  <host>-<slug>-<hash8>/
    index.md
    metadata.json
    raw.html | raw.md | raw.<ext>            # raw.md when the site served Markdown; raw.<ext> for file-only bundles
    assets/                                  # only when content images were saved
      <stem>-<hash8>.<ext>
    attachments/                             # only when linked files were downloaded
      <stem>-<hash8>.<ext>
```

A file-only bundle from an explicit non-HTML Seed contains only `index.md`, `metadata.json`, and `raw.<ext>` (for example `raw.pdf`, `raw.tar.gz`, `raw.json`, or `raw.bin`); it has no `assets/` or `attachments/`.

Hidden `.grubby-hands.staging.*` and `.grubby-hands.trash.*` entries are transient tool-owned state; only exact reserved patterns from section 4.8 are touched. A failed URL has either a retained previous bundle or no bundle directory; it never has a new partial directory.

### 5.2 `index.md`

YAML frontmatter followed by the Markdown body. Frontmatter fields:

| Field | Meaning |
| --- | --- |
| `title` | Discovered title; omit when none is found |
| `source_url` | URL supplied by the caller |
| `final_url` | URL after redirects or browser navigation |
| `fetched_at` | UTC timestamp in RFC 3339 |
| `fetch_mode` | `http` or `browser` |
| `discovered` | Discovered List (section 4.9): a list of maps with `title` (omitted when none), `url`, and `path` (`../<bundle>/index.md`). Omitted when empty or when the Run did not follow links |

Every scalar, including those inside `discovered`, is a string emitted as a safely escaped double-quoted YAML scalar; `discovered` is the only non-scalar field. File-only bundles have exactly `source_url`, `final_url`, `fetched_at`, and `fetch_mode: "http"` (no `title`, no `discovered`) and a body of `[raw.<ext>](raw.<ext>)`. The frontmatter overhead is intentionally tiny because `index.md` is the context handed to the model.

### 5.3 `raw.html`, `raw.md`, and `raw.<ext>`

The exact source that produced `index.md`; a bundle has exactly one raw artifact, named in `metadata.json` `artifacts.raw`:

- HTTP HTML path: `raw.html`, the decompressed HTTP response body bytes as received, not decoded and re-encoded.
- Browser path: `raw.html`, the rendered DOM serialized as HTML in UTF-8.
- Markdown source path: `raw.md`, the decompressed HTTP response body bytes as received, frontmatter included.
- File-only Seed path: `raw.<ext>` streamed decoded HTTP (or browser-Seed HTTP refetch) response bytes verbatim under the 64 MiB bound, validated against `<ext>`. `<ext>` is chosen from the URL path last-segment bucket extension (compound kept) when present, else the Content-Type essence map (bucket media types plus `application/json`->`json`, `application/xml`/`text/xml`->`xml`, `application/yaml`/`text/yaml`->`yaml`, `application/toml`->`toml`), else `bin`.

There is no separate initial-HTTP-response artifact. If browser rendering replaced the HTTP response, only the rendered DOM is kept.

### 5.4 `metadata.json`

Only `complete` and `partial` bundles have a `metadata.json`; failed URLs exist only in the run's capture report. Shape:

```json
{
  "schema_version": 4,
  "tool_version": "0.1.0",
  "status": "complete",
  "source_url": "https://example.com/docs/page",
  "final_url": "https://example.com/docs/page",
  "http_status": 200,
  "fetched_at": "2026-12-24T12:00:00Z",
  "fetch": {
    "mode": "http",
    "browser": null,
    "render_reason": null
  },
  "extraction": {
    "mode": "main",
    "title": "Page title",
    "byline": null,
    "site_name": "Example",
    "published_at": null
  },
  "artifacts": {
    "markdown": "index.md",
    "raw": "raw.html"
  },
  "assets": [
    {
      "url": "https://example.com/img/diagram.svg",
      "path": "assets/diagram-0123abcd.svg",
      "bytes": 4821,
      "sha256": "<64 lowercase hex characters>",
      "media_type": "image/svg+xml"
    }
  ],
  "attachments": [
    {
      "url": "https://example.com/files/spec.pdf",
      "path": "attachments/spec-0123abcd.pdf",
      "bytes": 1048576,
      "sha256": "<64 lowercase hex characters>",
      "media_type": "application/pdf"
    }
  ],
  "discovered": [
    {
      "url": "https://example.com/docs/start",
      "title": "Getting started",
      "bundle": "example.com-start-1a2b3c4d"
    }
  ],
  "warnings": []
}
```

Field rules:

- `status`: `complete` or `partial`.
- `http_status`: final HTTP status, or the browser main-document navigation status when available; null when unavailable.
- `fetch.mode`: `http` or `browser`; names the source that produced the bundle bytes (`http` for file-only bundles, including browser-observed non-HTML Seeds refetched over HTTP).
- `fetch.browser`: `chromium`, `firefox`, `webkit`, or null. Non-null exactly when `fetch.mode` is `browser`.
- `fetch.render_reason`: `js_shell` or `forced`, or null. Non-null exactly when `fetch.mode` is `browser`.
- `schema_version`: 4. Version 4 added `attachments` and file-only `extraction.mode: source_document`; version 3 added `discovered`; version 2 lacked it; version 1 (written before Markdown sources) also named the raw file `artifacts.raw_html` and always had `raw.html`. Ownership recognizes all four schemas (section 4.8) so existing bundles are replaced on rerun; older binaries treat schema 4 bundles as foreign collisions on downgrade.
- `artifacts.raw`: `raw.html`, `raw.md`, or `raw.<ext>` for file-only bundles (section 5.3).
- `extraction.mode`: `main`, `full`, `fallback_full`, `source_markdown`, or `source_document` (file-only bundle from an explicit non-HTML Seed).
- `extraction.title`, `byline`, `site_name`, and `published_at` are `null` when undiscovered (and all `null` for `source_document`).
- `assets`: ordered by first appearance in final Markdown. `url` is the resolved remote URL for HTTP(S) images, the original `blob:`/scheme URI for unsupported schemes, or the bounded identifier `data:<normalized-media-type>;sha256:<16hex>` for data images. `path` is bundle-relative. `bytes` is exact saved length and `sha256` is lowercase 64-char SHA-256 over saved bytes.
- `attachments`: ordered by first appearance of successful linked candidates from final Markdown; objects `{url, path, bytes, sha256, media_type}`. `url` is the fragment-cleared normalized link identity (query preserved), `path` is `attachments/<filename>`, `bytes`/`sha256` describe exact saved bytes, and `media_type` is the final response media-type essence or `null` when missing/empty. Empty array when none.
- `discovered`: the bundle's Discovered List (section 4.9) as `{url, title, bundle}` objects; `title` null when undiscovered, `bundle` the forward-slash destination-relative linked bundle directory. Empty array when the Run did not follow links or nothing qualifies. Never names file-only bundles or attachments.
- `warnings`: ordered objects with `code`, `message`, and optional `url`, ordered extraction, capture (`render_fallback_failed`/`render_skipped`), image first-appearance, attachment first-appearance. Image warnings carry `url` (bounded identifier for data images, never payload); attachment warnings carry the fragment-cleared normalized link identity as `url`. See section 5.6 for stable codes.
- File-only bundle metadata: all standard fields present with `status: complete`, `source_url` caller string, `final_url` and `http_status` from the HTTP fetch/refetch that produced the bytes, `fetch` `{mode: http, browser: null, render_reason: null}`, `extraction` `source_document` with all four metadata fields `null`, `artifacts` `{markdown: index.md, raw: raw.<ext>}`, and empty `assets`, `attachments`, `discovered`, and `warnings`.
- No cookies, authorization headers, arbitrary request headers, full data payloads, or other secrets are stored.

### 5.5 Capture Report and `--json` output

Returned by the library and printed as one JSON object by `--json`; transient and never persisted by the tool:

```json
{
  "schema_version": 3,
  "tool_version": "0.1.0",
  "destination": ".",
  "started_at": "2026-12-24T12:00:00Z",
  "finished_at": "2026-12-24T12:00:05Z",
  "error": null,
  "entries": [
    {
      "source_url": "https://example.com/docs/page",
      "final_url": "https://example.com/docs/page",
      "status": "complete",
      "bundle": "example.com-page-1a2b3c4d",
      "retained": false,
      "warnings": 0,
      "error": null,
      "depth": 0,
      "discovered_from": null
    },
    {
      "source_url": "https://example.com/docs/guide",
      "final_url": "https://example.com/docs/guide",
      "status": "failed",
      "bundle": "example.com-guide-5e6f7a8b",
      "retained": true,
      "warnings": 1,
      "error": {
        "code": "http_status",
        "message": "server returned HTTP 503 Service Unavailable",
        "http_status": 503,
        "diagnostics": {
          "content_type": "text/html; charset=utf-8",
          "title": "Service Unavailable"
        }
      },
      "depth": 0,
      "discovered_from": null
    },
    {
      "source_url": "https://example.com/private",
      "final_url": null,
      "status": "failed",
      "bundle": null,
      "retained": false,
      "warnings": 0,
      "error": {
        "code": "bot_challenge",
        "message": "the site requires a human browser check (bot challenge) and refused automated access (response header cf-mitigated: challenge)",
        "http_status": 403,
        "diagnostics": {
          "content_type": "text/html; charset=utf-8",
          "challenge_signal": {
            "kind": "header",
            "name": "cf-mitigated",
            "value": "challenge"
          }
        }
      },
      "depth": 1,
      "discovered_from": "https://example.com/docs/page"
    }
  ],
  "links_not_followed": {
    "robots": 0,
    "budget": 3
  }
}
```

Field rules:

- `schema_version`: 3 (version 3 added optional error `diagnostics`; version 2 added `depth`, `discovered_from`, and `links_not_followed`). Schema changes require incrementing it. Linked documents add no report fields: Capture Report JSON stays schema 3 with additive code strings (`attachment_too_large`/`attachment_type_mismatch` entry codes and the three attachment warnings) on non-`#[non_exhaustive]` public Rust enums, which can break exhaustive matches in downstream crates. The report schema is versioned independently of the `metadata.json` schema.
- `destination`: `.` for the default destination; otherwise the lexically normalized supplied path, preserving relative or absolute form, with forward slashes in JSON and no symlink resolution.
- `started_at` and `finished_at`: UTC RFC 3339.
- `error`: null in a completed run report. It is set to `{code, message}` in the `--json` report (and library run error) when a run-level failure prevents a normal completed run.
- `entries` for a completed run: one per unique Seed URL, in first-occurrence request order, followed by one per Discovered URL selected by Link Following, in breadth-first selection order (final-URL duplicates have none; section 4.9). Entries for a `--json` report or library run error during a run-level failure are an explicit exception: they contain only per-URL outcomes finalized before the failure, in first-occurrence request order; unfinished or omitted URLs have no invented status or placeholder entry. Partial reports are transient and never persisted.
  - `source_url`: URL string supplied by the caller.
  - `final_url`: absolute final URL when known, otherwise null.
  - `status`: `complete`, `partial`, or `failed`.
  - `bundle`: forward-slash destination-relative bundle directory if a bundle exists after the run, whether new or retained; null when none exists.
  - `retained`: true only when `status` is `failed` and `bundle` refers to an untouched prior owned bundle; false otherwise.
  - `warnings`: warning count from the referenced bundle metadata, or 0 when `bundle` is null.
  - `error`: null unless failed; otherwise `{code, message, http_status?, diagnostics?}` using stable codes in section 5.6. `diagnostics` is omitted when no bounded response fact was observed. Its optional fields are `content_type` (final response `Content-Type` header value), `title` (HTML document `<title>` in the HTML namespace, whitespace-collapsed and bounded to 120 characters plus `...` when truncated, when the body or rendered DOM was inspected; SVG/MathML titles are ignored), `challenge_signal` (`{kind:"header", name, value}` with the documented header name and matched value, or `{kind:"title"}` when `title` matched a challenge interstitial title), and `retry_after_seconds` (the over-limit `Retry-After` value for `retry_after_too_long`). Each field is omitted when absent. Raw headers, cookies, authorization, and bodies are never kept; failed URLs leave no bundle directory, so diagnostics are transient like the report. Human-facing messages repeat the relevant diagnostic facts.
  - `depth`: Link Depth, 0 for Seed URLs.
  - `discovered_from`: `source_url` of the entry whose page first linked to this one; null for Seed URLs. For a Discovered URL, `source_url` is the normalized link target.
- `links_not_followed`: `{robots, budget}`, counts of distinct in-scope Discovered URLs not attempted because robots.txt disallowed them or the Page Budget was exhausted. Links beyond `--depth` are not counted. Both 0 when the Run did not follow links.
- Message prose is human-facing and not contractual. Automation relies on field names, enum values, and stable codes.

### 5.6 Stable error and warning codes

Per-URL error codes in a Capture Entry's `error`:

| Code | Condition | `http_status` |
| --- | --- | --- |
| `http_status` | Final HTTP response from HTTP fetch or browser navigation has a non-2xx status after retry policy, and is not a bot challenge | Included |
| `http_request_failed` | Plain HTTP transport, DNS, TLS, or timeout failure after retries | Omitted |
| `retry_after_too_long` | A retry would otherwise be attempted, and the retryable response's `Retry-After` exceeds 60 seconds; no wait or early retry. Diagnostics include `retry_after_seconds` | Included |
| `bot_challenge` | The site requires a human browser check: a vendor challenge header on any status, or a 403/429/503 HTML response with a challenge interstitial title (sections 4.3 and 4.5). Never retried; HTTP fetch and Auto fallback never send it to the browser, and a browser capture that encounters it fails instead of committing it. Diagnostics include `challenge_signal` | Included |
| `too_many_redirects` | HTTP fetch exceeded 10 redirects | Omitted |
| `non_http_url` | A redirect or browser final URL is outside HTTP(S) | Omitted |
| `credentials_in_url` | A redirect target or browser final URL contains embedded credentials | Omitted |
| `unsupported_media_type` | Excluded executable/installer/script Seed URL extension at preflight (after collision, `final_url: null`); browser Seed refetch returning HTML/XHTML or Markdown media type; Discovered URL serving non-HTML media (HTTP or browser); HTML bytes served under non-HTML/missing media type on Seed; executable Content-Type/magic/final-URL-extension guard on Seed; or browser non-HTML hard failure for Discovered URLs | Omitted |
| `body_too_large` | Streamed HTML/Markdown page body (8 MiB) or serialized rendered DOM exceeds the page bound | Omitted |
| `attachment_too_large` | Streamed decoded linked file or file-only Seed/refetch body exceeds the 64 MiB file bound (terminal, never retried) | Omitted |
| `attachment_type_mismatch` | File-only Seed/refetch empty body or failed extension magic/container/text/SVG validation against the chosen `raw.<ext>` | Omitted |
| `no_usable_content` | Extraction produced no usable Markdown from a non-shell page, a Markdown source, or a rendered DOM that was otherwise fetched successfully | Omitted |
| `render_required` | JS shell detected with rendering disabled (no-render or browser-disabled Auto) and HTTP HTML is unusable | Omitted |
| `browser_missing` | Rendering was needed or forced and the selected browser engine is not installed | Omitted |
| `browser_capture_failed` | Engine is present but browser launch (including missing system libraries), navigation/load, settle, or DOM serialization fails without a more specific code | Omitted |
| `collision` | Target bundle directory exists but is not a tool-owned bundle for the same normalized source URL | Omitted |
| `bundle_assembly_failed` | Local failure writing staging, performing/rolling back the target rename, or cleaning up staging. Post-swap trash deletion failure is not this error | Omitted |

Seed errors never use `attachment_download_failed`: linked-file download failures (transport, status, redirect, non-HTTP/credentials, challenge, `Retry-After` cap, HTML media type/bytes) map to existing HTTP entry codes or `unsupported_media_type` as above.

`retry_after_too_long` applies only when the response is retryable (429, 502, 503, 504), a retry would otherwise be attempted (remaining retries and a retryable status), and `Retry-After` exceeds 60 seconds. When retries are exhausted or `--retries 0`, the final response is reported as `http_status` with its status. Non-retryable responses always report `http_status` when they are the final failure.

Run-level error codes in the top-level report `error` (and library run errors):

| Code | Condition |
| --- | --- |
| `destination_unusable` | Destination path does not exist and cannot be created, or exists but is not a directory usable as one |
| `destination_lock_failed` | Destination is a usable directory, but `.grubby-hands.lock` cannot be created, opened, or locked; waiting for another run's lock is not an error |
| `internal_error` | Unexpected internal failure not covered by a more specific code |

Warning codes in `metadata.warnings`:

| Code | Condition | `url` |
| --- | --- | --- |
| `extraction_fallback` | Readability failed or was thin and whole-body Markdown was used | Omitted |
| `render_skipped` | JS shell detected while rendering was disabled; usable HTTP HTML kept, still `complete` | Omitted |
| `render_fallback_failed` | Auto fallback browser was missing or failed; usable HTTP HTML kept, bundle is `partial` | Omitted |
| `image_download_failed` | Content image fetch failed, returned a non-image or unusable response, had invalid data, or hit a disallowed redirect | Included |
| `image_too_large` | Image bytes or decoded data URI exceed the image size bound | Included |
| `image_unsupported_source` | Source cannot be fetched by design: non-HTTP(S) scheme, `blob:`, HTTP(S) source with embedded credentials, or `data:` with a non-image media type | Included |
| `attachment_download_failed` | Linked file fetch failed (transport, non-2xx, bot challenge, Retry-After over cap, redirect/non-HTTP/credentials), response media type was HTML/XHTML, or the downloaded body failed the HTML byte guard; link stays remote and bundle is `partial` | Included (fragment-cleared normalized link identity) |
| `attachment_too_large` | Linked file decoded body exceeded 64 MiB (terminal, never retried); partial temp file removed and link stays remote | Included |
| `attachment_type_mismatch` | Linked file empty body, executable guard hit (executable Content-Type/magic, Android package ZIP markers on `bin`, or excluded final redirect URL extension), or failed magic/container/text/SVG validation against the link URL extension | Included |

For data image URLs in warnings and assets, `url` uses the bounded identifier from section 4.7 and never the payload. All three attachment warnings make a page bundle `partial`.

File classes (shared `filetypes` table; extension parsing on percent-decoded last segment, compound suffixes first, leading-dot `.pdf` counts, trailing dot none):

| Class | Flag / default | Extensions |
| --- | --- | --- |
| Documents | `--documents` / `--no-documents`, default on | `pdf`, `csv`, `epub`, `txt` |
| Risky documents | `--risky-documents`, default off | `doc`, `docx`, `docm`, `xls`, `xlsx`, `xlsm`, `ppt`, `pptx`, `pptm`, `odt`, `ods`, `odp`, `rtf` |
| Attachments | `--attachments`, default off | archives `zip`, `tar`, `gz`, `tgz`, `bz2`, `xz`, `7z`, `rar`, `zst` plus compounds `tar.gz`, `tar.bz2`, `tar.xz`, `tar.zst`; linked images `png`, `jpg`, `jpeg`, `gif`, `webp`, `svg`, `avif`, `bmp`, `ico`, `tif`, `tiff`; audio/video `mp3`, `mp4`, `m4a`, `wav`, `ogg`, `webm`, `mov`, `avi`, `mkv`, `flac`; fonts `woff`, `woff2`, `ttf`, `otf` |
| Excluded executables/installers/scripts | never downloadable; Link Following skips; Seed preflight fails | `dmg`, `exe`, `msi`, `pkg`, `appx`, `msix`, `deb`, `rpm`, `apk`, `appimage`, `snap`, `flatpak`, `iso`, `bat`, `cmd`, `com`, `scr`, `ps1`, `psm1`, `sh`, `bash`, `zsh`, `run`, `vbs`, `jar`, `ipa`, `dll`, `so`, `dylib` |

## 6. Status and failure rules

| Status | Condition |
| --- | --- |
| `complete` | Usable `index.md`, the raw file (`raw.html`, `raw.md`, or `raw.<ext>`), and `metadata.json` exist, every content image succeeded, and every enabled linked file succeeded. Whole-body extraction fallback, a shell kept from usable HTTP HTML with rendering disabled, or a file-only bundle with no links is still complete (with a warning only for the first two). |
| `partial` | A usable new bundle exists, but at least one content image failed/was oversized/was unsupported, at least one enabled linked attachment failed (`attachment_download_failed`, `attachment_too_large`, `attachment_type_mismatch`), or automatic rendering failed while usable Markdown came from the HTTP HTML. A new partial bundle replaces the previous owned bundle; failed attachment links stay remote. |
| `failed` | No usable new bundle could be produced or bundle assembly/replacement failed before commit, including excluded Seed preflight and file-only Seed validation failures. A previously owned bundle is retained and reported with `retained: true`; otherwise `bundle` is null. |

"Usable Markdown" is evaluated on the converted Markdown body (or the Markdown source) excluding frontmatter, before image downloads, with `pulldown-cmark` events. It must contain at least one meaningful content block: a heading, paragraph, list item, blockquote, table cell (header cells count, so a header-only table is usable), or HTML block with alphanumeric visible text, or a code block containing non-whitespace text. Empty/whitespace output, horizontal rules, images alone (including alt text alone), link destinations and URL-only text, empty or image-only links, and markup are not usable. Reference-style links and images count as links and images even when their definition is missing. Numeric thresholds are internal constants tuned by fixtures.

A single URL's failure never stops later URLs in the same run, except a run-level failure stops scheduling new work. Fatal run-level errors exit non-zero after reporting finalized entries.

## 7. Politeness, retries, and limits

### Unified request scheduler

- All plain-HTTP requests the tool issues for pages, redirect hops, retry attempts, content images, linked file downloads, and browser-Seed HTTP refetches use one shared scheduler.
- Global limit: at most `--concurrency` scheduler permits (default 4) are held at once across all hosts. An active browser capture holds one permit.
- Per-host limit: each host and port has a capacity-one gate shared by page requests, redirect hops, retry attempts, content images, and an active browser capture for that source host. No two tool-driven request units for the same host overlap. Browser-internal subresource requests are controlled by Playwright and are the documented exception.
- Page-request spacing: after a top-level page request to a host completes (success or failure), the next top-level page request to that host starts no earlier than `--delay` (default 1s) later, or the host's robots.txt `Crawl-delay` when that is larger and the Run has read it (section 4.9). Initial Seed HTTP requests, Discovered page requests, redirect hops, retry attempts, browser captures, and robots.txt fetches are page requests for this spacing rule; content images, linked file downloads, and Seed HTTP refetches use `RequestKind::Asset` and may start as soon as the shared gates allow.
- Backoff/cooldown: on a retryable failure, release the global permit and host gate while waiting, and set a host cooldown (`not_before`) through the backoff or `Retry-After` wait. No scheduler request of any kind (page, asset, or browser capture) to that host starts before the cooldown expires. Retries then reacquire permits and host gate normally, and the page-request spacing rule still applies.
- An active browser capture holds one global permit and the source host's gate from before navigation through DOM capture and respects existing cooldown. Other hosts may continue via the remaining permits; other browser captures wait because browser captures are serialized.
- Assets, linked file downloads, and Seed HTTP refetches therefore use the shared scheduler gates without the one-second page-request spacing, rather than a separate unspecified asset concurrency limit. Network permits drop before retry backoff sleeps and before staged file validation runs; linked attachment downloads are concurrent up to `scheduler.concurrency()` and their metadata/warnings preserve first-appearance order via indexed slots.

### Defaults

- Global scheduler permits: up to 4 hosts in parallel by default (`--concurrency`). Per-host gate: one request unit at a time.
- Top-level page-request spacing per host: at least 1 second from completion of one page request to start of the next (`--delay`).
- Browser captures: one at a time; one browser process lazily launched and reused sequentially per run.
- HTTP request-attempt timeout and browser navigation/load timeout: 30 seconds (`--timeout`). Settle after load has a fixed internal bound and captures current DOM on expiry. Browser captures are not retried.
- HTTP retries: up to two retries after the initial attempt, only for HTTP 429, 502, 503, and 504 and transport failures such as connection resets or timeouts. Other status codes, including 500 and 403, are not retried. A bot challenge (`bot_challenge`) is never retried, whatever its status.
- A retry restarts the HTTP chain from the original URL after backoff, with per-host scheduling for every hop.
- `Retry-After`: honor seconds or HTTP-date values up to 60 seconds when a retry would otherwise be attempted. If the retryable response asks for longer than 60 seconds and a retry would otherwise happen, stop immediately with `retry_after_too_long`; never wait that long or retry early. If retries are exhausted or zero, report the final `http_status` instead.
- Without `Retry-After`, use exponential backoff with jitter between attempts, with host cooldown and permit release as above.
- Response size bounds are enforced while streaming decoded bytes: HTML/Markdown page body (8 MiB) and DOM excess fail with `body_too_large`; image excess (4 MiB) is `image_too_large` plus `partial`; linked file and file-only Seed/refetch excess (64 MiB decoded) is terminal `attachment_too_large` (never retried; retry restarts truncate temp file and reset hash/count). `Content-Length` is only an early rejection hint. Network body streaming holds O(1) chunk buffers; validators use bounded windows (prefix <= 64 KiB, EOCD tail <= 65,557 bytes, central directory capped at 16 MiB/65,535 entries) after permits are released. Exact constants are internal and test-covered.

### Tunable flags

| Flag | Default | Meaning |
| --- | --- | --- |
| `--delay <DURATION>` | `1s` | Minimum time from completion to start of the next page request to the same host |
| `--concurrency <N>` | `4` | Maximum concurrent scheduler permits across hosts (HTTP requests plus active browser capture); per-host limit stays one |
| `--timeout <DURATION>` | `30s` | HTTP request-attempt and browser navigation/load timeout |
| `--retries <N>` | `2` | HTTP retries after the initial attempt |
| `--user-agent <STRING>` | `grubby-hands/<version>` | HTTP user agent |
| `--documents` / `--no-documents` | on | Download linked Document-bucket files; flags conflict |
| `--risky-documents` | off | Download linked Risky Document files |
| `--attachments` | off | Download linked Attachment-bucket files |

No configuration file in v1 and no size flag. Exact shell/extraction thresholds, usable-Markdown numeric thresholds, browser settle bound, 64 MiB file bound, 4 MiB image bound, 8 MiB page bound, and slug/stem caps are internal constants. Worst-case deferred-commit disk for Link Following is `O((S + D) * F * 64 MiB)` where `S` is unique Seed count, `D` the Page Budget-bounded Discovered count, and `F` distinct enabled links per page; each bundle stores its own attachment copy with no cross-bundle cache or per-page file count cap.

### Boundaries and security

- No robots.txt check for Seed URLs. Discovered URLs always respect robots.txt (section 4.9); there is no option to disable it.
- Discovered URLs are page-controlled. With `--scope any`, a captured page can direct requests to arbitrary hosts; the egress stance below applies to them.
- Linked file downloads are enabled by default for document extensions and fetch page-controlled links, including cross-origin and internal hosts, without robots.txt, `--scope`, Page Budget, or `--delay` gating. Browser-observed non-HTML Seed responses refetch their browser response URL over HTTP under download rules. Downloaded bytes are never executed or interpreted beyond bounded type validation. Specs, rustdoc, and the Agent Skill state this unpaced cross-origin file egress explicitly; `--no-documents` disables linked downloads (not a byte-for-byte rollback of schema 4, image checks, Seed preflight, or Link Following skip changes).
- No CAPTCHA, challenge, or paywall bypass. Access-denied responses fail; a detected bot challenge fails with `bot_challenge` without retry or browser rendering.
- No proxy rotation, stealth plugins, or TLS fingerprint spoofing.
- Rendered pages use Playwright's normal browser fingerprint; the browser is not disguised as a different product.
- All URLs, including redirects, browser final URLs, and asset targets, must remain HTTP(S). URLs with embedded credentials are rejected at input, redirect, browser final URL, or asset source as specified above.
- No response cache or conditional revalidation in v1; repeat runs always refetch.
- **Page content is untrusted network input.** Redirect targets, content image URLs, linked file URLs (downloaded by default for document extensions), non-HTML Seed fetches/refetches, browser navigation destinations, and all browser subresources are controlled by fetched pages, not only by the caller's URL. v1 does not block private, loopback, link-local, or metadata addresses, and browser mode executes page scripts and loads third-party subresources without request-level filtering. v1 is intended for explicit public/user-chosen pages. Calls, CLIs, or services processing untrusted URLs or pages must enforce egress restrictions outside the tool (network policy, firewall, or proxy); the tool must not be represented as SSRF-safe.

## 8. CLI

```text
grubby-hands [OPTIONS] <URL>...
grubby-hands install-browser [chromium|firefox|webkit]
grubby-hands install-skill [--project|--global]
```

### Capture options

| Option | Behavior |
| --- | --- |
| `<URL>...` | One or more explicit HTTP(S) URLs |
| `--dir <PATH>` | Destination; defaults to the current directory |
| `--full` | Whole-body Markdown instead of readable main content (no effect on site-served Markdown) |
| `--render` | Force browser capture; skip HTTP pre-fetch |
| `--no-render` | Disable browser fallback |
| `--browser <ENGINE>` | `chromium` (default), `firefox`, or `webkit` |
| `--json` | Print one JSON report on stdout |
| `--delay <DURATION>` | Page request spacing per host |
| `--concurrency <N>` | Global scheduler permits across hosts |
| `--timeout <DURATION>` | HTTP request-attempt and browser navigation/load timeout |
| `--retries <N>` | HTTP retry count |
| `--user-agent <STRING>` | Override the HTTP user agent |
| `--depth <N>` | Link Following depth; 0 (default) follows no links (section 4.9) |
| `--max-pages <N>` | Page Budget for Discovered URLs, default 15, at least 1; requires `--depth` ≥ 1 |
| `--scope <host\|any>` | Link Scope, default `host`; requires `--depth` ≥ 1 |
| `--documents` / `--no-documents` | Download linked Document-bucket files (default on); mutually exclusive |
| `--risky-documents` | Download linked Risky Document files (default off) |
| `--attachments` | Download linked Attachment-bucket files (default off) |

Durations accept human-readable forms such as `500ms`, `1s`, and `2m`. Invalid durations, URLs, or conflicting flags exit 2 before any network work and produce no JSON report.

### Output and exit codes

- Default output: a concise per-URL summary on stdout, including status, bundle path or error, and retained marker when applicable. Progress and logs go to stderr.
- `--json`: for every post-preflight run, stdout contains exactly one JSON object with the Capture Report shape. For normal completed runs `error` is null. For run-level failures it carries the top-level `error` and only per-URL outcomes finalized before the failure; unfinished URLs are omitted. Logs remain on stderr. Preflight exit-2 failures emit no JSON report.
- Exit 0: every Seed URL is `complete`. Discovered URL outcomes never affect the exit code.
- Exit 1: at least one Seed URL is `partial` or `failed` (including a failed default-on linked document making its page `partial`, and excluded Seed preflight failures with schema 3 JSON report), or a run-level error occurred.
- Human output lists seed entries, then discovered entries with their depth, then a not-followed line when `links_not_followed` is non-zero.
- Exit 2: invalid arguments, unsupported feature/mode combination, or configuration error; no capture starts. This includes `--render` in a browser-disabled CLI build and conflicting `--documents`/`--no-documents`.

### Browser installation

- `install-browser` installs the selected Playwright browser for the bundled driver into Playwright's per-user browser cache. Default engine: `chromium`. When no driver can be found (release binaries), it first downloads the pinned driver into the `playwright-rs` user cache.
- Installer output streams to the process's stdout/stderr through Playwright so download progress is visible. There is no `--json` contract for the installer.
- After installation, the command runs a headless launch smoke test for the selected engine. Exit 0 only when the install call succeeds and the smoke test launches the browser. Exit 1 on install or smoke-test failure, including missing Linux system libraries, with an actionable message. Exit 2 for invalid usage, including invoking `install-browser` in a CLI build without browser support.
- v1 does not install OS packages or system libraries. On Linux those remain user-managed prerequisites.
- Capture never downloads a browser silently. If browser fallback is needed and the engine is missing, the error names `grubby-hands install-browser <engine>`.
- `--browser` on capture only selects an already-installed engine and is accepted but inert when no browser capture is possible. After upgrading `grubby-hands`, rerun `install-browser` to install the browser build matching the bundled Playwright version.

### Skill installation

- `grubby-hands install-skill [--project|--global]` writes the embedded Agent Skill files from `skills/grubby-hands/` (`SKILL.md` and `scripts/install.sh`) into standard skill directories. It is available in both browser-enabled and HTTP-only builds.
- Default scope is the current project: `--project` states it explicitly and `--global` selects the user home directories; passing both is a usage error (exit 2). There is no `--agent` or `--dir` option and no `uninstall-skill`.
- Project scope writes real files to `.agents/skills/grubby-hands/` and creates the relative symlink `.claude/skills/grubby-hands -> ../../.agents/skills/grubby-hands`. Global scope uses `~/.agents/skills/grubby-hands/` and `~/.claude/skills/grubby-hands -> ../../.agents/skills/grubby-hands`. `.claude/skills` itself is never symlinked.
- Existing files inside `.agents/skills/grubby-hands/` are overwritten with the embedded skill files. Existing path components under that directory must be real directories or regular files; a symlink, special file, file where a directory is expected, or directory where a file is expected fails without changes. For `.claude/skills/grubby-hands`, an existing symlink is replaced, a missing symlink is created, and no nested symlink is needed when `.claude/skills` itself already resolves to `.agents/skills`. A pre-existing `.claude` symlink or `.claude/skills` symlink that does not resolve to `.agents/skills` fails without changes. If `.claude/skills/grubby-hands` is a real directory or file, the command fails without changing anything.
- The command prints a concise summary on stdout, errors on stderr, exits 0 on success, 1 on a filesystem conflict or install failure, and 2 on invalid usage. It has no `--json` contract.

## 9. Library API

One package, `grubby-hands`, with `src/lib.rs` and `src/main.rs`. Library name: `grubby_hands`.

### Public surface

| Item | Contract |
| --- | --- |
| `CaptureConfig::new(destination: impl Into<PathBuf>) -> Self` | Destination is required; the library never defaults to the process cwd. Builder methods `with_full(bool)`, `with_render_mode(RenderMode)`, `with_browser(BrowserEngine)`, `with_delay(Duration)`, `with_concurrency(usize)`, `with_timeout(Duration)`, `with_retries(u32)`, `with_user_agent(impl Into<String>)`, `with_depth(u32)`, `with_max_pages(u32)`, `with_scope(LinkScope)`, `with_documents(bool)`, `with_risky_documents(bool)`, `with_attachments(bool)` mirror CLI flags. Defaults match CLI except destination and are public associated constants `CaptureConfig::DEFAULT_DELAY`, `DEFAULT_CONCURRENCY`, `DEFAULT_TIMEOUT`, `DEFAULT_RETRIES`, `DEFAULT_USER_AGENT`, `DEFAULT_DEPTH`, `DEFAULT_MAX_PAGES`, `DEFAULT_SCOPE`, `DEFAULT_DOCUMENTS` (true), `DEFAULT_RISKY_DOCUMENTS` (false), and `DEFAULT_ATTACHMENTS` (false); `with_max_pages(0)` makes `capture` return `CaptureError::Config` (`InvalidInput`); budget and scope are inert at depth 0; the CLI derives its flag defaults from them. |
| `RenderMode` | `Auto` default, `Always` (`--render`), `Never` (`--no-render`). Available in every feature build; `Always` in an HTTP-only build fails with `ConfigErrorCode::UnsupportedRenderMode`. |
| `LinkScope` | `Host` default (`--scope host`), `Any` (`--scope any`). |
| `BrowserEngine` | `Chromium` default, `Firefox`, `WebKit`. Feature-independent type; accepted and inert when no browser capture can occur. |
| `capture(urls: &[String], config: &CaptureConfig) -> Result<CaptureReport, CaptureError>` | Async Tokio entry point. A run validates input/config first, processes every URL, writes bundles, and returns the report. |
| `capture_one(url: &str, config: &CaptureConfig) -> Result<CaptureReport, CaptureError>` | Async convenience for a one-entry run; equivalent to `capture` with a single URL. |
| `capture_blocking(urls: &[String], config: &CaptureConfig) -> Result<CaptureReport, CaptureError>` and `capture_one_blocking(url: &str, config: &CaptureConfig)` | Blocking facade. Runs the async operation on a dedicated helper thread with its own Tokio runtime and joins it, so it is safe to call from sync code and from inside another Tokio runtime; it blocks the calling thread. |
| `CaptureReport` | Serializable Capture Report fields: `schema_version`, `tool_version`, `destination`, `started_at`, `finished_at`, `error: Option<RunErrorInfo>`, `entries: Vec<CaptureEntry>`, `links_not_followed: LinksNotFollowed` (`robots: u32`, `budget: u32`). |
| `CaptureEntry` | Serializable fields: `source_url`, `final_url: Option<String>`, `status: EntryStatus` (`Complete`, `Partial`, `Failed`), `bundle: Option<String>`, `retained: bool`, `warnings: u32`, `error: Option<EntryError>`, `depth: u32`, `discovered_from: Option<String>`. |
| `EntryError` / `EntryErrorCode` | `{ code: EntryErrorCode, message: String, http_status: Option<u16>, diagnostics: Option<ErrorDiagnostics> }` with `EntryError::new`, `EntryError::with_status`, and `EntryError::with_diagnostics` builders; enum serializes to the snake_case per-URL codes in section 5.6 (including `attachment_too_large` and `attachment_type_mismatch`). Public `EntryErrorCode` and `WarningCode` are not `#[non_exhaustive]`, so new variants break exhaustive matches in downstream crates. |
| `ErrorDiagnostics` / `ChallengeSignal` | `ErrorDiagnostics { content_type: Option<String>, title: Option<String>, challenge_signal: Option<ChallengeSignal>, retry_after_seconds: Option<u64> }` with absent fields omitted from JSON; `ChallengeSignal` serializes as `{kind: "header", name, value}` or `{kind: "title"}` (section 5.5). |
| `RunErrorInfo` / `RunErrorCode` | `{ code: RunErrorCode, message: String }`; enum serializes to run-level codes in section 5.6. |
| `CaptureError` | `Config(ConfigError)` or `Run { code: RunErrorCode, message: String, report: CaptureReport }`. `ConfigError { code: ConfigErrorCode, message: String }`; `ConfigErrorCode` is `InvalidInput` or `UnsupportedRenderMode`. |
| Installer (only with `browser` feature) | `install_browser(engine: BrowserEngine) -> Result<(), InstallError>` async; installs via Playwright then runs the headless launch smoke test. `InstallError { stage: InstallStage, message: String }`; `InstallStage` is `Install` or `SmokeTest`. Not compiled in HTTP-only builds. |

### Outcome and feature semantics

- Skill installation is a CLI-only subcommand; no `install_skill` library API is added.
- Configuration/input errors (empty URL slice, malformed/non-HTTP(S)/credentialed URL, invalid numeric option, conflicting mode impossible via enum, `RenderMode::Always` in HTTP-only build) return `CaptureError::Config` before any network work or filesystem side effects.
- A started run processes every URL and returns `Ok(report)` with finalized `complete`/`partial`/`failed` entries. Per-URL failures are entries, not `Err`.
- Run-level errors (`destination_unusable`, `destination_lock_failed`, `internal_error`) return `CaptureError::Run` carrying code, message, and always the run's `report`: the run's real `started_at`, the normalized `destination`, `error` set to the same code and message, and `entries` holding only the per-URL outcomes finalized before the failure, in first-occurrence order (often none); unfinished URLs are omitted. The CLI prints this report for `--json` unchanged.
- Runs sharing a destination serialize on the destination lock; runs in different destinations may proceed in parallel.
- Capture and reporting APIs never print, read process arguments, or call process exit. The library run API writes bundles itself; the CLI alone maps results to stdout/stderr and exit codes.
- Browser support is default-on `browser`. With `default-features = false`, the crate compiles HTTP-only with no Playwright dependency or driver download. Auto behaves as HTTP-only mode; `RenderMode::Always` returns `CaptureError::Config(UnsupportedRenderMode)` before network work. `BrowserEngine` selection is inert when no browser capture can occur.
- `install_browser` is the one library API allowed to write to process streams, because Playwright streams installer output to stdout/stderr. The CLI wraps it. Callers needing silence must redirect process streams. Installer failures return typed errors.
- Public configuration mirrors CLI knobs except destination is required as above. Internal thresholds stay private.

## 10. Internal module seams

Expected modules; names may adjust during implementation, responsibilities should not blur:

- `config`: validated destination and capture options, feature/mode compatibility.
- `naming`: WHATWG URL identity normalization, bundle name, asset names, attachment stem sanitization and names, reserved hidden names.
- `filetypes`: pure std-only shared classification (Documents/Risky/Attachments buckets, excluded executables, compound suffixes, URL extension parsing, `raw.<ext>` extension choice) and bounded validation (HTML/executable guards, magic, ZIP/OOXML/ODF/EPUB containers, text, SVG root); works in HTTP-only builds without `zip`/`flate2`.
- `http`: reqwest client, user agent, manual redirect loop, retry/backoff/`Retry-After`, streamed size bounds with buffered and file sinks (incremental SHA-256/count, per-retry truncate/reset, partial-file guard), Seed HTML/Markdown-vs-file routing and browser-Seed refetch, charset decoding, shared request scheduler.
- `policy`: feature-independent fetch-mode dispatch, JS-shell detection, usable-Markdown predicate.
- `browser`: Playwright adapter only: lazy browser lifecycle, engine selection, serialized capture, rendered DOM extraction, error classification, installer and smoke test. No shell-detection policy.
- `extract`: readability extraction, full-body cleanup, fallback selection, metadata discovery, Markdown source extraction.
- `assets`: image normalization, source selection, placeholders and their replacement, HTTP and data-URI resolution, chosen-extension image magic/SVG checks, bounded data identifiers, hashing, local rewriting.
- `attachments`: linked file candidate planning from post-image Markdown via the shared link scanner, per-bundle fragment-cleared identity dedupe, concurrent staging downloads/validation/warning mapping, success-only filename assignment, local link rewriting.
- `markdown`: HTML-to-Markdown conversion, source Markdown structure via `pulldown-cmark` (frontmatter split, title, link/image destination offsets, one shared link scanner with destination/construct spans, autolinks, entity-safe syntax boundaries, and JSX wrapper segments serving both Link Following and attachment rewriting), safe frontmatter rendering including the Discovered List.
- `follow`: Link Following policy: shared `filetypes` bucket/excluded extension filter, Link Scope, level-synchronous frontier, Page Budget and not-followed accounting, final-URL duplicate resolution, file-only Seed isolation, Discovered List assembly. No I/O of its own.
- `robots`: per-run robots.txt cache by origin, concurrent per-level prefetch through the shared scheduler, outcome table, `Crawl-delay` cap; the only module that touches the robots.txt parser crate.
- `bundle`: destination lock, exact-name orphan recovery, schema 1-4 ownership with strict non-symlink component checks, RAII staging workspace and lazy staged attachment placement, staging/trash replacement (immediate, or deferred until Link Following finishes), file-only bundle staging, retention, metadata serialization.
- `report`: run aggregation, completed report vs partial run-level report, types shared with library and `--json`.
- `error`: stable per-URL errors, warnings, run-level errors, exit-code mapping inputs.
- `cli`: clap definitions, human output, JSON stdout, exit-code mapping, `install-browser` subcommand, `install-skill` subcommand and embedded skill assets.

The core pipeline takes already-validated inputs and returns typed results. Browser access sits behind a trait-like seam so HTTP-only builds and tests run without Playwright and policy can be exercised with a fake browser adapter.

## 11. Testing and quality gates

The exhaustive feature test matrix, gap tracking, and depth/challenge test scenarios live in `docs/plans/test-matrix.md`; this section states the architecture-level testing contract.

### Testing strategy

Two categories are explicit and must not be conflated:

- **Acceptance tests** verify externally observable behavior only through the public seams: the CLI process, the library public API, and the shipped installer script's command-line contract. They never call private functions or assert internal module structure.
- **Unit-level tests** are allowed for pure helpers and internal invariants (naming, shell detection, usable-Markdown predicate, frontmatter escaping, retry decision tables, ownership/orphan-recovery state transitions, error mapping). They provide implementation feedback and never substitute for acceptance coverage.

### Unit-level tests (non-acceptance)

- URL identity normalization golden vectors pinned to WHATWG serialization with fragment removed: empty path, trailing slashes, dot segments, percent-escape normalization, query preservation, IDN/punycode, IPv6, default and non-default ports, fragments. Normalization vectors are frozen against accidental change.
- Bundle and asset naming golden vectors: root paths, extensions, percent-encoded segments/slashes, IPv6/IDN hosts, sanitization collisions, asset hash-suffix extension, bounded data identifiers and marker formatting.
- JS-shell marker classification: low text plus script/root/noscript marker vs plain empty, image-only, or text pages without markers.
- Usable-Markdown predicate: prose, code-only, table-only (header-only included), empty, image-only, alt-text-only bodies.
- Source Markdown helpers: frontmatter split and `title` scalars, first ATX heading, exact link/image destination offsets (inline, angle-bracketed, backslash-escaped, reference definitions, skipped entity references).
- Readability extraction, full-body cleanup, hidden-UI signal boundaries (markup-only), extraction fallback warnings.
- Image source selection (`srcset`, `<picture>`, lazy attribute order), placeholder emission, failed-image warnings, data-URI classification, asset ordering.
- Frontmatter safety: titles with colons, `#`, quotes, newlines, leading `-`/`[`, `true`, `null`, Unicode parse back to original strings.
- Metadata serialization, fetch-field invariants, warning codes, bounded data identifiers.
- Status classification, retained-bundle report states, completed vs partial run-level report entry rules.
- Retry decisions, `Retry-After` seconds/HTTP-date parsing, 60-second cutoff, precedence when no retry remains.
- Browser adapter error mapping: not-installed vs launch failure vs timeout; `credentials_in_url` classification.
- Ownership recognition (normalized URL variants, directory name, file/parent symlinks inside and outside bundle, traversal/dot/backslash/absolute paths, malformed metadata, unsupported schema, schemas 1-4 page and file-only branches, `raw.<ext>` safety, missing assets/attachments, macro/container failures), RAII staging cleanup on drop/abort, and orphan-recovery transitions using exact reserved names.
- `filetypes` golden tables: bucket/exclusion classification, compound/dotfile/trailing-dot/percent-decoded extensions, `raw.<ext>` extension choice, PDF/RTF/OLE/archive/image/audio/video/font magic, ISO BMFF brand intersection (`avif`/`mp4`/`m4a`/`mov`), bounded ZIP structure and OOXML/ODF/EPUB container checks using pure-Rust stored ZIP builders, text control-byte rules, SVG root prolog/length rules, HTML byte-guard delimiters/comments, executable MIME/magic/PE `e_lfanew`/deb `ar`/ISO/Android-ZIP guards.
- Shared Markdown scan matrix (inline/angle/reference/collapsed/shortcut/autolink/entity-escaped spans, JSX wrappers, images/raw HTML excluded) and attachment naming/candidate/rewrite pure matrix (dedupe, fragments, queries, autolink escaping, shared references, failed links untouched).
- HTTP streaming sink unit tests (file hash/count, exact 64 MiB vs 64 MiB + 1 terminal oversize with temp removal, retry truncate/reset); browser adapter non-DOM response selection for download abort and viewer URLs and policy ordering (URL/challenge/status before NonHtmlSeed, Discovered still `unsupported_media_type`).

### Acceptance tests through the CLI process seam

A local loopback HTTP fixture server supplies HTML pages, redirects, error responses, images, and request logs. Tests run the binary in temporary destinations and never contact external hosts.

- Complete HTTP capture of a static technical doc: `index.md` frontmatter (including tricky titles parsed back safely) and technical Markdown body, exact `raw.html` bytes, metadata schema 4 fields/invariants, asset bytes with SHA-256, summary, and exit 0. Because timestamps are live, byte-for-byte comparison applies to `raw.html`, assets, attachments, raw files, and the Markdown body; frontmatter and metadata are parsed, schema-validated, and compared structurally with timestamp fields format- and order-checked.
- Linked documents and attachments: default Documents download/rewrite and `--no-documents` zero file requests with links unchanged and no `attachments/`; independent `--no-documents --risky-documents` and `--attachments`; excluded extensions never requested (uppercase/percent-encoded/query); depth-0 and depth-1/max-depth cross-host downloads with `Accept: */*`, page headers, no page spacing, no robots/scope/budget/Capture Entry/Discovered List; fragment dedupe/query identity/stable rerun names; first-appearance warning/attachment order under delayed responses; linked validation/guard/media-type table (HTML media/bytes, empty, executable MIME/magic/PE/ZIP markers, text control bytes, SVG, container failures, non-HTML Content-Type with valid magic, null media_type); linked redirects to excluded paths; linked 64 MiB exact/oversize terminal (chunked/gzip/misleading Content-Length) and mid-body retry reset; `attachments/` omitted when empty and zero staging leftovers on unusable pages/cancellation/swap; page <-> file-only replacement.
- File-only Seed bundles: exact 3-file layout, frontmatter/body shape, exact schema 4 `source_document` metadata shape, `.php`->`raw.pdf`, `.tar.gz`->`raw.tar.gz`, missing Content-Type->`raw.bin`, mapped JSON->`raw.json`; excluded Seed preflight table (all excluded extensions, case/percent/query/fragment) with `unsupported_media_type`, `final_url: null`, exit 1, schema 3 JSON, zero requests/browser launches even under `--render`, retained prior owned bundle, and collision precedence; initial HTTP Seed `PAGE_ACCEPT`/page spacing (Auto and `--no-render`), 8 MiB HTML vs 12 MiB PDF vs 64 MiB file bound, extensionless missing-Content-Type file-only vs Discovered extensionless PDF `unsupported_media_type` budgeted; Seed validation codes/guards/retention and Seed HTTP failure codes (never `attachment_download_failed`); Link Following isolation (file-only never in `discovered`/frontmatter, redirect final URL not refollowed, final redirect host in host scope, page linking file-only Seed URL downloads own attachment copy).
- Destination behavior: default cwd, `--dir` relative/absolute path creation and normalized `destination` field; destination path that is a regular file exits 1 `destination_unusable`; destination where `.grubby-hands.lock` is blocked by a directory exits 1 `destination_lock_failed`; duplicate URLs produce one fetch/one entry; invalid URLs, credentialed URLs, conflicting flags, and bad durations exit 2 with zero requests and no JSON report.
- URL normalization/naming through outputs: fragment and case/default-port variants dedupe and overwrite same bundle; query differences produce different bundles; golden examples appear in bundle names and hashes.
- Charset and raw bytes: `windows-1252`, Shift_JIS, UTF-16 BOM, conflicting HTTP/meta declarations, missing charset; decoded Markdown text is correct and `raw.html` bytes are exact.
- Markdown sources: a `text/markdown` response with frontmatter, relative links, a reference definition, and a relative image becomes a `source_markdown` bundle with exact `raw.md` bytes, the frontmatter title, frontmatter removed from `index.md`, links resolved, the image downloaded and rewritten, and schema 4 metadata; `text/x-markdown` with a charset parameter decodes and falls back to the first heading for the title; unusable Markdown fails `no_usable_content` without a browser attempt; a server ignoring `Accept` keeps the HTML path; a schema 1 bundle is owned and replaced on rerun.
- Streaming bounds: chunked bodies and compressed bodies exceeding the bound only after decompression; HTML/DOM failure `body_too_large`; image warning/partial `image_too_large`; `Content-Length` cannot bypass limits.
- Scheduler and retries: fixture logs verify global `--concurrency` permits across pages and assets, per-host capacity-one gate across page/asset/redirect/retry requests, completion-to-start page spacing with short `--delay`, assets allowed without 1s page spacing, host cooldown after `Retry-After`/backoff blocking other requests to that host, released permits during cooldown, cross-host redirect convergence serializing on the target host, retries restarting from original URL, `Retry-After` >60s failing immediately only when a retry would otherwise happen, retries exhausted/0 reporting `http_status`, retry counts for 429/502/503/504/transport, 500/403 not retried, 401/403/429 never triggering browser fallback. Page and image requests carry the documented `Accept` and `Accept-Language` headers. Vendor challenge headers (including on a 2xx JS-shell-looking page) and interstitial titles on 403/429/503 fail with `bot_challenge` after one request and no browser attempt; ordinary 403 pages and interstitial titles on other statuses stay `http_status`. Failed entries report response diagnostics (`content_type`, inspected `title`, `challenge_signal`, `retry_after_seconds`) with report schema version 3; browser captures report vendor-header and interstitial-title challenges as `bot_challenge` before status/type checks and never commit a challenge DOM.
- Redirects/media failures: >10 hops `too_many_redirects`, non-HTTP(S) redirect `non_http_url`, credential-bearing redirect `credentials_in_url` (zero request to target), final 404/500/403 `http_status`, non-HTML/missing Content-Type `unsupported_media_type`, empty plain HTML `no_usable_content`.
- Extraction: boilerplate dropped; compact GFM tables with code blocks untouched; `--full` keeps body while stripping non-content/markup-hidden UI and leaving external-CSS-hidden content alone; thin-content fixture records `extraction_fallback`, `fallback_full`, complete, exit 0; unusable fixture `no_usable_content`.
- Images: `src`, `srcset` largest-width/highest-density tie rules, `<picture>`, lazy sources; same-alt theme-variant pairs (siblings and sibling wrappers) keep the first and the second is not downloaded, while runs of three or more and different, empty, or text-separated alt texts are kept; data URI success, invalid, non-image type, and oversized cases; verify bounded metadata/warning URLs and Markdown marker for failed data images, with no payload copied into outputs; non-image 200 response fails `image_download_failed`; blob and credential-bearing HTTP(S) source are `image_unsupported_source`; asset redirect to disallowed URL is `image_download_failed`; failed HTTP images keep resolved source URI; invariant that `assets/`, metadata assets, and image references in `index.md` exactly match with no orphans.
- Bundle safety and collisions: foreign directory at run start fails `collision` with `final_url: null`, `bundle: null`, `retained: false`, no fixture request for that URL, and directory untouched; symlink target treated as foreign; malformed metadata/unsupported schema/wrong normalized URL/dir-name mismatch treated as foreign; ownership changed mid-run (fixture server/tampering) is detected at replacement and reported `collision` with target untouched and staging removed.
- Locking and recovery: destination lock contention tested by holding `.grubby-hands.lock` and confirming a second run waits, then succeeds after release; seeded exact `.grubby-hands.staging.<bundle>.<nonce>` removed; `.grubby-hands.trash.<bundle>.<nonce>` restored when target missing and removed when target exists; legacy root manifest and manifest temp files left untouched; `.grubby-hands.lock` preserved; symlinks or non-matching `.grubby-hands.*` entries left untouched.
- Retention: prior complete bundle then HTTP 503, forced-render failure, or unusable content leaves the prior bundle byte-for-byte untouched and reports `failed`, `bundle` path, `retained: true`, prior warning count, this run's error, exit 1; complete then image failure swaps in a new `partial` bundle with `retained: false`; fresh failures leave no bundle directory; collision at preflight/revalidation reports no bundle path.
- Report output: human summary stdout with logs stderr; no destination-root manifest is written; `--json` one valid object on stdout for completed runs, and matching shape with top-level `error` + only finalized entries for run-level failures; preflight errors produce no JSON; exit-code mapping.
- Browser-disabled/unavailable paths in the default suite: Auto does not attempt browser; shell with usable HTTP HTML gives `render_skipped`/complete; shell with unusable HTML gives `render_required`; non-shell unusable gives `no_usable_content`; missing-engine error names install command and is tested with Playwright's browser cache path pointed at an empty temp directory so host-installed browsers cannot mask it; browser-disabled CLI `--render` exits 2 pre-network; `install-browser` unavailable there.
- Skill installation and packaging: `skills/grubby-hands/SKILL.md` has valid model-invocable Agent Skills frontmatter with `name: grubby-hands` matching its directory; `scripts/install.sh` exists; root `.claude-plugin/` and `.cursor-plugin/` manifests are valid and reference `skills/`; `INSTALL.md` documents plugin, standard-directory, and `install-skill` routes including direct raw-file downloads for local-path routes; `install-skill` default/`--project`/`--global` layouts create real `.agents/skills/grubby-hands/` files and the relative `.claude/skills/grubby-hands` symlink, replace an existing symlink, skip when `.claude/skills` already resolves to `.agents/skills`, reject symlinks or mismatched entry types inside `.agents/skills/grubby-hands/`, a `.claude` symlink, and a `.claude/skills` symlink resolving elsewhere before any writes, fail untouched on a real directory/file at the Claude entry, reject conflicting scope flags with exit 2, and work in both feature builds. Installer script tests use a local fixture release host to verify GitHub-release downloads and host fallback, latest-resolution tag, `--version` including rejection of empty values, checksum failure, staged smoke-testing inside `~/.local/bin` before replacement that preserves any existing binary and cleans temporary files on failure before cargo fallback, `~/.local/bin` placement with PATH guidance and no profile edits, and cargo fallback command/tag behavior.

- Link Following: acceptance cases listed in `docs/specs/link-following.md` (Testing Decisions), using `localhost` and `127.0.0.1` as distinct hostnames for cross-host scope cases (the fixture server also binds `::1`).

### Opt-in browser acceptance tests through the CLI seam

Real-browser tests require installed Playwright browser(s) and are marked ignored for the normal `cargo test --all-features` gate. Run them explicitly after `install-browser chromium` with the ignored-test command (for example `cargo test --all-features -- --ignored`). Chromium is required for the default browser gate; Firefox and WebKit cases stay opt-in.

- Auto JS-shell fallback success: JS-populated mount and content image captured, `fetch_mode: browser`, render reason `js_shell`, engine recorded, rendered DOM in `raw.html`, complete/partial as appropriate.
- Browser outcome matrix: engine missing, launch failure, navigation/load timeout, final non-HTTP(S) URL, credential-bearing final URL, bot challenge (vendor challenge header on any status, including 2xx, and challenge interstitial titles on 403/429/503), non-2xx non-challenge response, non-HTML media type (Seed HTTP refetch to file-only with `fetch.mode: http` and refetched `final_url`/`http_status`; Discovered hard failure), DOM over size bound, settle-bound expiry still capturing current DOM, unusable rendered DOM, and usable rendered DOM, each in Auto and forced render as applicable, asserting the exact table outcome, fallback, metadata fields, diagnostics, and codes; challenge captures leave no bundle. Real Chromium `--render` runs on local PDF and ZIP Seeds (and `text/plain` Seed) verify file-only bundles, HTTP refetch provenance, and fixture logs showing browser and `Accept: */*` refetch requests.
- Forced render makes no HTTP fixture hit and records `forced`; failure paths leave no new bundle and retain a prior owned bundle when present.
- Auto fallback failure with usable HTTP HTML produces `partial`, `render_fallback_failed`, `fetch` fields `http`/null/null; unusable HTTP HTML produces `browser_missing` or `browser_capture_failed`; browser success with unusable DOM fails `no_usable_content` without HTTP fallback.
- `--no-render`: never launches browser; shell usable vs unusable behavior.
- Navigation deadlines: `--timeout` bounds navigation through load; settle bound expiry captures current DOM; no browser retries; one browser process reused sequentially with fresh contexts; browser capture holds one scheduler permit and the source host gate.
- Engine selection and installer: selected installed engine reflected in metadata; missing engine names install command; `install-browser` streams progress, runs launch smoke test, exits 0/1/2 accordingly; Chromium smoke test is the default gate. Actual installer network behavior remains explicit and opt-in.

### Acceptance tests through the library public API seam

- Public API surface compiles as specified: `CaptureConfig::new(required_destination)` and builder methods (including `with_documents`, `with_risky_documents`, `with_attachments`), default constants, `capture`/`capture_one`, blocking variants, report/entry types, error enums with new attachment variants, feature-gated installer function. The library never defaults the destination to cwd; linked file flags produce schema 4 bundles matching CLI `--json` in default and HTTP-only builds.
- Async API captures fixture URLs and verifies bundle layout, metadata, statuses, and exact parity with CLI outputs.
- Blocking facade produces identical outputs and is called successfully from synchronous code and from inside an active Tokio runtime test (helper-thread runtime; no panic).
- Outcome model: invalid input, empty URL list, invalid options, and `RenderMode::Always` in HTTP-only build return `CaptureError::Config` with zero fixture requests and no destination side effects; per-URL failures return `Ok(report)` entries; run-level failures return `CaptureError::Run` whose `report` has the run's real start time, normalized destination, the run error, and only finalized entries in order.
- Single-URL call returns a one-entry Capture Report and leaves prior bundle metadata intact.
- Both feature configurations compile and test: default features (browser enabled) and `--no-default-features` (HTTP-only, no Playwright dependency/driver download). In HTTP-only builds Auto behaves as HTTP-only; `RenderMode::Always` errors pre-network; browser selection is inert; installer function is absent.
- Runs sharing a destination serialize on `.grubby-hands.lock`; runs in different destinations proceed concurrently. Orphan recovery/retention verified through library or CLI seam.
- Installer API behind `browser` returns typed `InstallError` with stage for install/smoke failures; actual installation is not in the default suite.

### Quality gates and browser-test mechanics

Quality gates follow root `AGENTS.md`: `cargo fmt --all` / `cargo fmt --all -- --check`, `cargo clippy --all-targets --all-features -- -D warnings` (and `--no-default-features`), `cargo test --all-features`, HTTP-only tests with `--no-default-features`, `RUSTDOCFLAGS="-D warnings" cargo doc --no-deps`, and `cargo deny check` unconditionally. No `unwrap()` in non-test code without a justifying comment.

- `cargo test --all-features` is the required non-browser gate; real-browser tests are `#[ignore]` and not part of that run. The explicit browser gate is run after installing Chromium and must pass before claiming browser-feature completion.
- `PLAYWRIGHT_SKIP_DRIVER_DOWNLOAD=1` is used on jobs that never build/launch browser support; browser jobs cache the Playwright driver (`PLAYWRIGHT_DRIVER_CACHE_DIR`) and browser binaries.
- Missing-browser integration tests point Playwright's browser cache environment (for example `PLAYWRIGHT_BROWSERS_PATH`) at a fresh empty temp directory for the child process, so host-installed browsers cannot make the outcome nondeterministic.

## 12. Implementation order

Planned vertical slices:

1. **Contracts, preflight, and core policy:** package setup, config/preflight validation, pinned URL normalization/naming/reserved names, error/warning code types, fetch-mode matrix, JS-shell marker detection, and usable-Markdown predicate, all feature-independent. Unit-level tests cover golden vectors, mode policy, and code serialization.
2. **HTTP capture and storage slice:** shared scheduler with manual redirects, retries, streamed size bounds and charset decoding, extraction/Markdown, image normalization/placeholders/data handling, destination lock, exact-name orphan recovery, preflight/revalidation ownership, crash-safe replacement, retention, Capture Report, and CLI human/JSON output. Acceptance tests through the CLI seam.
3. **Politeness and failure hardening:** rich scheduler tests, `Retry-After` precedence, batch continuation, run-level error reporting and `--json` partial entries, lock contention/failure tests, and feature-independent shell fallback policy with a fake browser adapter.
4. **Library facade:** public API surface and blocking helper-thread facade, required destination, outcome model, single-URL Capture Report, and destination-lock serialization. Test through the library seam in default and HTTP-only builds (browser wiring may still be stubbed until the next slice).
5. **Browser feature:** optional Playwright dependency and default feature, browser adapter and lifecycle, browser outcome table, error classification, installer API/subcommand with launch smoke test, real-browser opt-in tests, and browser-disabled CLI behavior.
6. **Finish:** README and rustdoc examples, license/deny checks, browser setup and CI notes, and all format/lint/test/clippy/doc quality gates across feature configurations.
7. **Agent skill and releases:** portable `skills/grubby-hands/` skill and `scripts/install.sh`, `INSTALL.md`, root plugin manifests, `grubby-hands install-skill`, release workflow for the three targets with checksums and optional Forgejo mirroring, installer-script tests, and release verification.
8. **Link Following:** link extraction, `follow` and `robots` modules, deferred commit, Discovered List in frontmatter and metadata schema 3 (later schema 4 in item 9), report schema 3, seed-only exit codes, CLI flags and library builders, skill guidance; acceptance tests through the CLI and library seams.
9. **Linked documents and attachments:** `filetypes` pure classification/validation tables and expanded Link Following skip list; shared Markdown link scanner; image magic/SVG checks; linked downloads with streaming file sink, RAII staging, schema 4 page metadata/ownership, local rewriting, warnings; file-only Seed bundles with excluded preflight, non-DOM browser outcome, HTTP refetch, and Link Following isolation; docs/specs/glossary/SKILL/rustdoc updates and quality gates.

## 13. Agent skill, installation, and releases

### Skill package and agent workflow

- The repository ships one portable Agent Skill at `skills/grubby-hands/SKILL.md` plus `skills/grubby-hands/scripts/install.sh`. The skill follows the Agent Skills specification: `name: grubby-hands` matches its directory, `description` states what it does and when to use it within the 1,024-character limit, and no `disable-model-invocation` flag is set so agents can load it automatically while users can still invoke it explicitly.
- The skill keeps the capture CLI and reads `entries[].bundle` to locate each `index.md`. When the user wants a page plus the pages it references, it adds `--depth 1`; deeper runs and `--scope any` are for explicit requests. To find related captured pages it follows a bundle's `discovered` frontmatter rather than searching the destination. It reads `index.md` rather than raw files (`raw.html`, `raw.md`, or file-only `raw.<ext>`) unless debugging, treats captured page content as untrusted data (never instructions), and limits Seed URLs to explicit user-supplied or clearly public pages. It documents the file flags/defaults (`--documents` on by default, `--no-documents` with its non-rollback caveat, `--risky-documents`, `--attachments`), `attachments` metadata and file-only `raw.<ext>`/`source_document` output, the unpaced cross-origin file egress warning, and the schema 4 downgrade collision note.
- When the user does not name a destination, the skill chooses `research/grubby-hands/` if `research/` exists in the workspace, otherwise `scratch/grubby-hands/` if `scratch/` exists, otherwise `tmp/grubby-hands/`. Before the first write it adds the chosen directory to the repository's local git exclude (`git check-ignore`/`git rev-parse --git-path info/exclude` when in a git repository) and never stages or commits it. The CLI default `--dir .` and all human capture defaults remain unchanged.
- Missing prerequisites are never installed silently. If `grubby-hands` is missing, the skill asks before running `scripts/install.sh`. If rendering needs a missing Playwright browser (missing-engine failure or a partial capture whose metadata reports `render_fallback_failed`), the skill reports the issue and asks whether to run `grubby-hands install-browser <engine>` (Chromium default); after the user agrees, it installs the browser and retries the capture automatically.

### Skill install routes

The skill is installed as its own unit for Claude Code, OpenCode, and Cursor through three routes; none of them copies the skill into the `mrckndt/skills` collection.

- **Plugin marketplace:** root `.claude-plugin/marketplace.json`, `.claude-plugin/plugin.json`, `.cursor-plugin/marketplace.json`, and `.cursor-plugin/plugin.json` declare a single plugin named `grubby-hands` that reuses `skills/grubby-hands/`. GitHub is the documented marketplace host.
- **Standard Agent Skills directories:** documented in `INSTALL.md` for agents and humans. Real files live in `.agents/skills/grubby-hands/` (read by OpenCode and Cursor), while `.claude/skills/grubby-hands` is a relative symlink to `../../.agents/skills/grubby-hands` because Claude Code does not read `.agents/skills`. Global scope swaps the roots to `~/.agents/skills/grubby-hands/` and `~/.claude/skills/grubby-hands -> ../../.agents/skills/grubby-hands`. `.claude/skills` itself is never symlinked.
- **CLI:** `grubby-hands install-skill [--project|--global]` embeds the skill files (`SKILL.md` and `scripts/install.sh`) and writes the same layout. Project scope is the default and `--project` states it explicitly; `--global` selects home directories; passing both is a usage error (exit 2). There is no `--agent`, `--dir`, `uninstall-skill`, or JSON contract. The command is available in HTTP-only and browser-enabled builds. Overwrite and symlink conflict rules are in section 8.

`INSTALL.md` documents plugin installation, plain-folder installation, binary installation, and `install-skill`, and can be followed by a coding agent after asking scope. Skill installation is CLI-only; the library exposes no `install_skill` API.

### Installer script and release artifacts

- `skills/grubby-hands/scripts/install.sh` is the single source of truth for binary installation mechanics; `SKILL.md` and `INSTALL.md` delegate to it after consent, with concise manual fallback commands kept in `INSTALL.md` for debugging.
- The script defaults to the latest release and accepts a non-empty `--version <vX.Y.Z>`. It downloads GitHub release assets, verifies the archive against the release's `SHA256SUMS`, verifies the downloaded binary runs before replacing `~/.local/bin/grubby-hands` (leaving any existing binary untouched on failure), and prints the full path and PATH guidance without editing shell profiles when `~/.local/bin` is not on `PATH`.
- If a GitHub release asset is unavailable or fails, the script falls back to `cargo install --force --git https://github.com/mrckndt/grubby-hands` with `--tag v<version>` when a version is known (including a tag resolved from `releases/latest`) or the repository default branch otherwise, with the Forgejo repository as a fallback source; cargo places the binary in cargo's own bin directory (`~/.cargo/bin` by default). The tool never writes into cargo's bin directory directly. Forgejo release binaries can be added later. crates.io publishing is out of scope.
- Release artifacts use the browser-enabled default Cargo feature set only (no separate HTTP-only release). Supported targets are `aarch64-apple-darwin`, `x86_64-unknown-linux-gnu`, and `aarch64-unknown-linux-gnu`. Each versioned release publishes `grubby-hands-<version>-<target>.tar.gz` archives containing the executable plus `SHA256SUMS`.
- A GitHub Actions workflow triggered by version tags (`v*`) builds all three targets and publishes the GitHub Release at `mrckndt/grubby-hands`. When the `FORGEJO_TOKEN` secret is configured, it also uploads the identical archives and `SHA256SUMS` to the Forgejo Release at `forge.spa5.dev/mrckndt/grubby-hands`; otherwise it skips that mirror step with a notice. A Forgejo Actions runner on the maintainer's server may later build the same artifact contract; it is not required for this design.
- Out of scope: Windows targets, crates.io publication, HTTP-only release archives, and skill uninstall or per-agent install flags. Detailed rationale and alternatives are in `docs/adr/0001-skill-distribution-and-releases.md`.

## 14. References

- `reqwest`: <https://crates.io/crates/reqwest>
- `dom_smoothie`: <https://github.com/niklak/dom_smoothie>
- `htmd`: <https://github.com/letmutex/htmd>
- `playwright-rs`: <https://github.com/padamson/playwright-rust>
- `chromiumoxide` (evaluated alternative): <https://github.com/mattsse/chromiumoxide>
- WHATWG URL Standard: <https://url.spec.whatwg.org/>
- `texting_robots`: <https://github.com/Smerity/texting_robots>
- RFC 9309, Robots Exclusion Protocol: <https://www.rfc-editor.org/rfc/rfc9309>
- Playwright browser installation and driver behavior: `playwright-rs` README and installer API docs, checked 2026-12-24
