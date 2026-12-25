# Spec: grubby-hands v1 web capture

## Problem Statement

Saving complete web pages from Firefox to feed documentation to an LLM is cumbersome. Saves sometimes fail or omit files, and saved pages contain navigation, footers, cookie banners, and other chrome that the model must filter out itself. Manual captures also give no consistent provenance, image handling, or polite retry behavior.

I want a Rust tool that takes explicit public URLs and produces clean, consistent, self-contained Markdown bundles I can hand to a model. Raw captures should be kept for recovery, images should travel with the Markdown, and the tool should fetch politely without disguising itself as something it is not.

## Solution

`grubby-hands` is both a CLI binary and a Rust library. Given one or more explicit public HTTP(S) URLs, it fetches each page over plain HTTP first and uses a real headless browser only when the page looks like a JavaScript shell or rendering is forced. It extracts readable main content into `index.md`, downloads the images that content references, and keeps raw HTML and structured metadata alongside it.

Each captured page lives in its own bundle directory. Each run returns a transient capture report recording the outcome of every URL in the run; bundle `metadata.json` is the persistent per-URL record. Pages that cannot be captured completely are reported as `partial` or `failed`; when a rerun fails, the last good bundle is kept and marked as retained. The CLI exits non-zero instead of pretending success.

A portable Agent Skill ships in the repository under `skills/grubby-hands/`, so coding agents can discover when to capture pages, drive the existing `--json` Capture Report, choose a workspace capture destination, and install the binary from published release archives when needed. Releases publish browser-enabled archives for macOS arm64 and Linux x86_64/aarch64 with `SHA256SUMS` on GitHub Releases, with an optional Forgejo mirror.

The default posture is honest and polite: a clear user agent on HTTP requests, normal browser behavior when rendering, shared per-host/global request scheduling, bounded concurrency, and backoff. The tool does not bypass access controls. Browser support is optional at compile time, and browser binaries are installed only through an explicit command. v1 is intended for explicit public/user-chosen pages; it does not attempt to sandbox page-controlled network access, so untrusted pages require external egress controls.

## User Stories

### Inputs and destination

1. As a user, I want to pass one or more explicit HTTP(S) URLs, so that I capture exactly the pages I chose without the tool wandering off to linked pages.
2. As a user, I want the CLI destination to default to the current directory, so that I can run the tool without extra arguments.
3. As a user, I want a `--dir <PATH>` option that creates the destination when missing, so that I can collect captures wherever I want.
4. As a user, I want malformed URLs, non-HTTP(S) URLs, URLs with embedded credentials, conflicting flags, and invalid durations rejected before any fetch starts with a usage error, so that I never waste requests or leak credentials.
5. As a user, I want duplicate normalized URLs in one invocation fetched only once while keeping the position of the first occurrence, so that repeated inputs do not waste requests.

### Fetching and rendering

6. As a user, I want plain HTTP fetching tried first in Auto mode in a browser-enabled build, so that ordinary server-rendered pages are fast and lightweight to capture.
7. As a user, I want pages that look like JavaScript shells captured automatically in a real headless browser, so that client-rendered documentation still yields its actual content.
8. As a user, I want `--render` to skip the HTTP pre-fetch and go straight to the browser, so that I can reliably capture a page I already know needs JavaScript.
9. As a user, I want `--no-render` to prevent any browser launch, so that I can keep captures strictly HTTP-only and predictable.
10. As a user, I want `--render` and `--no-render` together rejected as a usage error before fetching, so that conflicting intentions cannot be guessed at.
11. As a user, I want Chromium as the default browser engine and `--browser firefox` or `--browser webkit` to select Playwright's other engines, so that I can switch when one engine handles a page better.
12. As a user, I want the browser to wait for load plus a bounded settle period and then return the final URL, main-document status and media type when available, and rendered DOM without clicking, scrolling, typing, or switching tabs, so that captures are predictable and never depend on scripted interactions.
13. As a privacy-minded user, I want every browser capture to use a fresh context with no persisted profile, cookies, or login state, while the browser process is launched lazily once per run and reused sequentially, so that captures stay isolated without paying a browser launch per page.
14. As a user, I want rendered pages to use the browser's normal user agent and no stealth patches or anti-detection flags, so that the tool behaves like an honest automated browser rather than an evasion tool.
15. As a user, I want a missing browser binary to produce an actionable error naming `grubby-hands install-browser <engine>`, and missing system libraries to be reported as a capture failure rather than a missing install, so that I know what to fix.
16. As a user, I want automatic rendering capture failures (missing engine, launch failure, navigation/load timeout) to fall back to usable HTTP-derived Markdown as a `partial` bundle, or fail the URL when no usable Markdown exists, so that recoverable captures are kept and empty ones are not.
17. As a user, I want a forced `--render` capture that fails, finds no browser, or produces unusable rendered content to be reported as `failed` with no HTTP fallback, so that forced rendering has an unambiguous outcome.
18. As a user, I want up to 10 redirects followed manually, recording both requested and final URLs, requiring every hop to stay HTTP(S) without credentials and to pass through the shared scheduler, so that redirects work politely without allowing other schemes or credential leaks.
19. As a user, I want final non-2xx responses, unsupported media types, top-level non-HTML URLs, and oversized HTML responses to fail with clear errors and no new bundle, so that error pages are never mistaken for documentation.
20. As a user, I want 401, 403, and 429 responses never to trigger browser fallback, with 401/403 not retried and 429 retried only under the retry policy, so that access controls and rate limits are respected rather than worked around.
21. As a user, I want `--no-render`, or Auto in a browser-disabled build, to keep a usable HTTP bundle with a `render_skipped` warning for a detected shell, and otherwise fail with `render_required`, so that HTTP-only behavior is explicit and consistent.
22. As a user, I want a browser-disabled build's Auto mode to behave as HTTP-only mode, while an explicit render request returns a typed configuration error before any network work (CLI exit 2), so that feature gating is predictable.
23. As a user, I want browser policy/content failures after navigation (final URL outside HTTP(S), credential-bearing final URL, non-2xx main response, non-HTML media type, oversized rendered DOM, unusable rendered DOM) to be hard failures with no HTTP fallback in both Auto and forced modes, so that error or challenge pages are never captured or bypassed.
24. As a user, I want `--timeout` to bound browser navigation through the load event, with load timeout treated as a capture failure, while a post-load settle-bound expiry captures the current DOM, so that long-polling pages cannot hang a capture and late captures are predictable.
25. As a user, I want shell detection to require low readable text plus a shell marker (script-heavy page, empty app mount, or noscript-only content), so that plain empty or image-only HTML fails `no_usable_content` instead of being misclassified as a JavaScript app.

### Extraction and Markdown

26. As an LLM user, I want readable main content extracted by default with navigation, sidebars, footers, cookie banners, and related-link rails removed, so that the model receives a clean document.
27. As an LLM user, I want technical documentation fidelity for headings, paragraphs, nested lists, GFM tables, fenced code blocks with language hints when detectable, links, and images, so that docs with code and tables remain useful after conversion.
28. As an LLM user, I want `--full` to convert the whole page body after removing scripts, styles, noscript, templates, `hidden` elements, and elements hidden by inline `display: none` or `visibility: hidden`, without evaluating external stylesheets, so that full-body mode is predictable and does not require a CSS engine.
29. As an LLM user, I want extraction that errors or yields too little usable content to fall back to whole-body conversion with an `extraction_fallback` warning and extraction mode `fallback_full`, so that a sparse article still produces a complete bundle when possible.
30. As an LLM user, I want relative links and image references resolved against the final URL using document base rules, ordinary links kept as remote absolute URLs, and query parameters including tracking parameters left untouched, so that references stay faithful to the captured page.
31. As an LLM user, I want `index.md` to begin with compact YAML frontmatter containing the title when discovered, source URL, final URL, fetch timestamp, and fetch mode, with every scalar safely quoted, so that provenance stays attached without titles breaking the YAML.
32. As an LLM user, I want "usable Markdown" to mean final body content with at least one meaningful text block (heading, paragraph, list item, blockquote, table data, or non-empty code block), not whitespace, rules, or images alone, so that statuses are deterministic.
33. As an LLM user, I want pages that produce no usable Markdown to fail with `no_usable_content` (or `render_required` for disabled-render shells) and leave no new bundle, so that I never receive empty or meaningless documents.
34. As a user, I want HTTP HTML decoded with BOM, HTTP charset, in-document meta charset, detection, then UTF-8 fallback precedence while keeping `raw.html` byte-exact, so that legacy encodings stay readable without corrupting raw provenance.

### Content images

35. As an LLM user, I want only images that survive into the final Markdown downloaded and rewritten to relative asset paths, so that the document is self-contained and has no orphan assets.
36. As a user, I want content image sources chosen deterministically from lazy attributes, `srcset` (largest width, else highest density, earlier candidate on ties), and `<picture>` (first usable source, else its `<img>`), while CSS backgrounds, favicons, and non-image media are skipped, so that bundles contain useful illustrations without site chrome.
37. As a user, I want image bytes saved as-is without resizing or re-encoding, SVG stored as inert bytes, and `data:` image URIs decoded to assets, so that downloaded images cannot alter the capture and stay faithful to the source.
38. As a user, I want deterministic asset names `<stem>-<hash>.<ext>` with sanitized stems, SHA-256 source-URI hash suffixes extended on in-bundle collision, media-type-first extension selection, deduplication by resolved source URI, and first-appearance ordering, so that re-runs produce stable assets.
39. As a user, I want failed downloads, non-image 200 responses, invalid data, `blob:`/other schemes, HTTP(S) image sources with credentials, and non-image data sources to record a structured warning and mark the bundle `partial`, with HTTP(S)/blob failures keeping the resolved URI and failed data images replaced by a short bounded marker instead of a giant base64 payload, so that missing images stay visible and outputs stay bounded.
40. As a user, I want oversized images and data URIs to use `image_too_large` with the same marker/URI rules and `partial`, so that runaway media cannot consume memory or bloat the model input.
41. As a user, I want HTTP content images fetched over plain HTTP(S) through the shared scheduler gates with the honest user agent, streamed size bound, timeout, retry policy, and manual HTTP(S)-only redirect handling, without browser cookies, session state, or browser fallback, so that asset handling stays simple and polite.
42. As a user, I want `data:` image payloads never copied into metadata or warnings, using a bounded identifier `data:<normalized-media-type>;sha256:<16hex>` instead, so that sidecars stay small and free of duplicated payloads.

### Bundles, metadata, capture reports, and repeat runs

43. As a user, I want each URL stored in a deterministic `<host>-<slug>-<hash8>/` directory built from a pinned WHATWG URL identity (fragment removed) and documented host, slug, and SHA-256 rules, so that identity is reproducible and changing it later is treated as a versioned migration.
44. As a user, I want each bundle to contain `index.md`, `metadata.json`, `raw.html`, and an `assets/` directory only when images were saved, so that I always know what a bundle contains and what hidden tool state is not a bundle.
45. As a user, I want `raw.html` to be the exact decompressed HTTP body bytes or the UTF-8 serialized rendered DOM that produced `index.md`, with no separate initial-HTTP artifact, so that I can reprocess or debug from the real input without clutter.
46. As an automation agent, I want `metadata.json` to expose all documented fields, with browser and render reason non-null exactly when fetch mode is browser, assets listing exact byte counts and SHA-256 hashes with bounded data identifiers, and structured warnings, so that I can verify and index captures.
47. As a privacy-minded user, I want metadata to contain no cookies, authorization headers, arbitrary request headers, full data payloads, or other secrets, so that bundles are safe to share.
48. As an automation agent, I want a transient Capture Report returned by the library and printed by `--json` for completed runs with one entry per unique requested URL in request order, including final URL, status, bundle path or null, `retained`, warning count, and structured error, plus a nullable top-level error, so that one shape covers normal runs, retained bundles, and run-level failures without stale destination-level state.
49. As an automation agent, I want run-level failure reports to contain only per-URL entries finalized before the failure in request order, with unfinished URLs omitted, so that partial reports do not invent statuses or break ordering.
50. As an automation agent, I want stable, enumerated per-URL error codes, warning codes, and run-level error codes, with message prose explicitly non-contractual, so that automation does not parse prose.
51. As a user, I want a failed fresh capture or any staging leftover to leave no new bundle directory, so that a new bundle directory always means a usable capture exists.
52. As a user, I want a failed rerun to leave the previous owned bundle byte-for-byte untouched and report the Capture Report entry as `failed` with that bundle path, `retained: true`, the prior warning count, and this run's error, so that transient failures do not destroy good docs.
53. As a user, I want repeat runs to always refetch and crash-safely replace an owned bundle with a new complete or partial bundle (`retained: false`), so that re-running updates docs without half-written files.
54. As a user, I want an existing directory that is not a symlink-free, correctly named, metadata-valid owned bundle for the same normalized source URL to fail as a collision with `bundle: null`, `retained: false`, and remain untouched, so that unrelated files are never overwritten.
55. As a user, I want foreign collisions detected under the destination lock before any network work for that URL (with `final_url: null`) and revalidated immediately before replacement, so that obvious collisions waste no requests and mid-run changes are still caught.
56. As a user, I want runs sharing a destination serialized by an exclusive lock on the exact reserved lock file, with exact tool-owned staging and trash names recovered under that lock and post-swap trash cleanup failure not reversing URL success, so that concurrent runs and crashes cannot corrupt bundles.
57. As an automation agent, I want `destination` recorded as `.` by default or the lexically normalized supplied path with forward slashes, and `bundle` recorded as forward-slash destination-relative paths, so that capture reports are portable and unambiguous.
58. As a security-minded user, I want the tool to touch only exact `.grubby-hands.*` reserved entries and never follow matching symlinks or delete non-matching entries, so that orphan recovery cannot damage unrelated files.

### Politeness and reliability

59. As a conscientious user, I want all plain-HTTP requests (pages, redirect hops, retries, content images) to share one scheduler with global `--concurrency` permits and a capacity-one per-host gate, so that no host sees overlapping tool requests and global load is bounded.
60. As a conscientious user, I want at least `--delay` between completion of a page request and start of the next page request to the same host, while content images use the shared gates without the page delay, so that page traffic is paced without serializing subresources unnecessarily.
61. As a conscientious user, I want retry/backoff/`Retry-After` waits to release permits and gates, set a host cooldown applying to all scheduler requests to that host, and re-acquire gates for the retry from the original URL, so that backoff does not block other hosts and the cooldown is respected consistently.
62. As a user, I want browser captures serialized, holding one global permit and the source host gate through capture, respecting host cooldown, with Playwright controlling its own subresources, so that browser and HTTP work to the same host do not overlap and the browser exemption is explicit.
63. As a user, I want a 30-second timeout for HTTP request attempts and browser navigation through load, with up to two HTTP retries after the initial attempt only for 429, 502, 503, 504, and transport failures, other statuses including 500 and 403 not retried, and browser captures never retried, so that transient failures recover without hammering or retrying permanent ones.
64. As a user, I want `Retry-After` values in seconds or HTTP-date form honored up to 60 seconds when a retry would otherwise happen, longer values failing immediately as `retry_after_too_long`, and retries exhausted or zero reporting the final `http_status` instead, so that server guidance is respected and codes stay deterministic.
65. As a user, I want `--delay`, `--concurrency`, `--timeout`, `--retries`, and `--user-agent` flags with the agreed defaults and no config file, while thresholds, bounds, and settle limits stay internal, so that behavior is tunable without exposing unstable tuning details.
66. As a user, I want safety bounds enforced while streaming decoded HTML and asset bytes, with HTML/DOM excess failing as `body_too_large` and image excess becoming `image_too_large` plus `partial`, so that compressed or chunked responses cannot bypass limits or consume unbounded memory.
67. As a user, I want human-readable durations such as `500ms`, `1s`, and `2m` accepted by timing flags, so that tuning does not require mental millisecond conversion.
68. As a conscientious user, I want no robots.txt check for explicit URLs in v1, no CAPTCHA, WAF, challenge, or paywall bypass, no proxy rotation, no stealth plugins, and no TLS fingerprint spoofing, so that the tool stays honest and leaves site controls alone.
69. As a security-minded user, I want every URL including redirects, browser final URLs, and asset targets restricted to HTTP(S) with embedded credentials rejected using stable codes, so that other schemes or credential leaks cannot enter the pipeline.
70. As a user, I want the default HTTP user agent to be `grubby-hands/<version>` with `--user-agent` able to override it, so that site operators can identify the tool and I can set a contact string if I choose.
71. As a user, I want one URL's failure to never stop later URLs in the same run, and run-level errors to stop scheduling new work while reporting finalized entries, so that a batch still produces and reports everything it can.

### CLI and browser installation

72. As a user, I want a concise per-URL summary on stdout by default and progress/logs on stderr, including status, bundle path or error, and retained marker, so that human output is readable and pipes stay clean.
73. As an automation agent, I want `--json` to emit exactly one JSON object on stdout with the Capture Report shape for every post-preflight run, including top-level `error` plus only finalized entries on run-level failure, so that I never scrape prose or loose files; preflight exit-2 errors emit no JSON report.
74. As a script calling the CLI, I want exit 0 only when every requested URL is `complete`, exit 1 when any URL is `partial` or `failed` or a run-level error occurs, and exit 2 for invalid arguments, unsupported modes, or configuration before any capture starts, so that automation can distinguish success, incomplete results, and misuse.
75. As a user, I want `grubby-hands install-browser [chromium|firefox|webkit]` with Chromium default to install the browser for the bundled Playwright version into Playwright's per-user browser cache, stream installer progress, then run a headless launch smoke test, exiting 0 only if both succeed, 1 on install or smoke-test failure (including missing Linux system libraries), and 2 on invalid usage, so that I never get a false success.
76. As a user, I want capture to never download a browser silently, missing engines to name the install command, v1 to leave OS packages to me, upgrades to require rerunning `install-browser` for the matching browser build, and browser-disabled CLI builds to reject `install-browser` as usage while accepting browser-selection flags as inert when no render is requested, so that large downloads, system changes, and feature modes are explicit.

### Library

77. As a library consumer, I want an async-first Tokio API with an explicit required destination, captures one URL or many, writes bundles, and returns a structured Capture Report, so that embedding never writes into the process cwd by accident.
78. As a library consumer, I want a single-URL call to be a one-entry run returning a one-entry Capture Report just like a multi-URL call, so that there is no hidden special case.
79. As a library consumer who does not use async, I want blocking capture functions that run on a dedicated helper thread with their own Tokio runtime, so that they work from synchronous code and from inside another async runtime without panicking.
80. As a library consumer, I want configuration/input errors to be typed `Err` before network work, per-URL failures to be `Ok(report)` entries, and run-level errors to be typed `Err` always carrying the run's report (real start time, normalized destination, the run error, and only finalized entries), so that I can handle outcomes precisely.
81. As a library consumer, I want capture and reporting APIs to never print, read process arguments, or exit the process, with the installer function as the only documented exception because Playwright streams installer output, so that embedding stays under my control.
82. As a library consumer, I want browser support as a default-on `browser` feature that I can disable for an HTTP-only build with no Playwright dependency or driver download, with Auto behaving as HTTP-only mode, explicit render returning `UnsupportedRenderMode` before network work, browser selection inert, and installer function absent, so that simple embedders avoid browser weight.
83. As a library consumer, I want concrete public types/functions (`CaptureConfig`, `RenderMode`, `BrowserEngine`, `capture`, `capture_one`, blocking variants, `CaptureReport`, `CaptureEntry`, error enums, and feature-gated `install_browser` with typed install stages), runs sharing a destination to serialize, and installer results to include the launch smoke test, so that the library seam is testable without guessing names.

### Security boundary

84. As a security-minded user, I want v1 to document that redirects, content images, browser navigation, and browser subresources are page-controlled network input and that built-in private/loopback/link-local/metadata address blocking is not provided, so that I know untrusted pages require external egress controls and the tool is never treated as SSRF-safe.

### Agent skill and releases

85. As a coding agent, I want a model-invocable Agent Skill at `skills/grubby-hands/` that uses the existing `--json` Capture Report and reads the resulting `index.md`, so that agents load it for web-page and documentation requests without changing capture behavior.
86. As a coding agent, I want the skill to default captures to `research/grubby-hands/` when `research/` exists, otherwise `scratch/grubby-hands/` when `scratch/` exists, otherwise `tmp/grubby-hands/`, and to git-exclude that directory locally, so that captures stay available without being committed.
87. As an agent user, I want the skill to ask before installing a missing binary or browser, and after approving a browser install to retry the capture automatically, so that global or large installs never happen silently.
88. As a user, I want the skill installable as its own unit through Claude Code and Cursor plugin manifests, through standard skill directories documented in `INSTALL.md`, and through `grubby-hands install-skill [--project|--global]`, so that I can install it next to my other skills for Claude Code, OpenCode, and Cursor.
89. As a user, I want standard skill installation to place real files in `.agents/skills/grubby-hands/` and a relative symlink at `.claude/skills/grubby-hands`, with project scope by default and explicit `--global` for home directories, so that OpenCode and Cursor read one copy and Claude Code discovers the same copy.
90. As a user without a Rust build, I want the skill's `scripts/install.sh` to install the latest release (or `--version <vX.Y.Z>`) from GitHub Releases first, verify `SHA256SUMS`, place downloaded binaries in `~/.local/bin` with PATH guidance and no profile edits, and fall back to `cargo install --git` only when the GitHub release is unavailable, so that installation is easy and non-destructive.
91. As a maintainer, I want GitHub Actions on version tags to build browser-enabled archives for `aarch64-apple-darwin`, `x86_64-unknown-linux-gnu`, and `aarch64-unknown-linux-gnu` plus `SHA256SUMS` and publish them to the GitHub Release, and to upload the same files to the Forgejo Release when a Forgejo token secret is configured, so that GitHub works first and Forgejo mirroring can be enabled later without a Forgejo runner.

## Implementation Decisions

The agreed architecture is in `DESIGN.md`. This section states the v1 acceptance contract, updated after two independent reviews. `DESIGN.md` is authoritative for internal architecture/invariants; this spec is authoritative for externally observable behavior, public API, CLI, and acceptance testing. Overlapping rules must stay in sync.

### Package, features, and dependencies

- One Rust 2024 package named `grubby-hands`, exposing library `grubby_hands` and binary `grubby-hands`. Design verified on rustc 1.100.1; Playwright bindings require Rust 1.95 or newer.
- Browser support is the Cargo feature `browser`, enabled by default. The CLI release build uses default features. With default features disabled, there is no Playwright dependency, no Playwright build-script driver download, and no browser launching.
- Fetch-mode policy, JS-shell detection, and the usable-Markdown predicate are feature-independent core code, compiled and tested in both feature builds.
- Mode matrix:
  - Browser enabled: Auto = HTTP first with browser fallback on a detected shell; forced render = browser directly; HTTP-only = HTTP only.
  - Browser disabled: Auto behaves as HTTP-only; forced render returns a typed configuration error before network work, mapped to CLI exit 2; HTTP-only is HTTP only. Browser-selection settings are accepted and inert when no render is requested. The installer function is not compiled; `install-browser` in a browser-disabled CLI build is a usage error (exit 2).
- Core dependencies: `reqwest 0.13.x` HTTP, `dom_smoothie 0.20.x` readability/metadata, `htmd 0.8.x` Markdown, optional `playwright-rs 0.22.x` browser adapter, Tokio, `serde`/`serde_json`, `clap`, `sha2`.
- Supporting dependency roles, with exact crates and versions verified at implementation against the lockfile and license policy: URL normalization (`url`), RFC 3339 timestamps and duration parsing (`time`/`httpdate`/`humantime` candidates), backoff jitter (`rand`/`fastrand` candidates), charset detection/decoding (`encoding_rs` + `chardetng` candidates), image normalization DOM (`scraper` or comparable html5ever-based crate), destination locking (standard-library file locking where available, otherwise a vetted advisory-lock crate). YAML frontmatter needs no YAML crate because all scalars are safely double-quoted.
- `playwright-rs` is chosen over `chromiumoxide` for real waits/interception and Chromium/Firefox/WebKit support. Its bundled Node driver is assembled at first build of the `browser` feature (roughly 130 MB); release binaries ship without it and `install-browser` downloads the same pinned, digest-checked driver into the `playwright-rs` user cache. It needs no system Node, and binds browser builds to the crate version. Installer output streams to process streams, and on Linux missing system libraries can yield a zero driver exit, so installation requires a launch smoke test.
- No configuration file exists in v1.

### Logical modules

- `config`: validated destination and capture options, feature/mode compatibility.
- `naming`: WHATWG URL identity normalization, bundle name, asset names, reserved hidden names.
- `http`: reqwest client, user agent, manual redirect loop, retry/backoff/`Retry-After`, streamed size bounds, charset decoding, shared request scheduler.
- `policy`: feature-independent fetch-mode dispatch, JS-shell detection, usable-Markdown predicate.
- `browser`: Playwright adapter only: lazy serialized lifecycle, engine selection, capture, rendered DOM, error classification, installer/smoke test.
- `extract`: readability extraction, full-body cleanup, extraction fallback, metadata discovery.
- `assets`: image selection/normalization, placeholders and their replacement, HTTP/data-URI resolution, size checks, bounded data identifiers, hashing, local rewriting.
- `markdown`: HTML-to-Markdown conversion, safe frontmatter rendering.
- `bundle`: destination lock, exact-name orphan recovery, ownership timing, staging/trash replacement, retention, metadata serialization.
- `report`: run aggregation, completed vs partial run-level reports, shared library/`--json` types.
- `error`: stable per-URL errors, warnings, run-level errors, exit-code mapping inputs.
- `cli`: clap parsing, human output, JSON stdout, exit codes, `install-browser` subcommand.

The browser backend sits behind an internal abstraction so HTTP-only builds/tests run without Playwright and policy can be exercised with a fake browser adapter. Internal unit-level helper tests are allowed; they are not acceptance seams.

### Input, URL identity, naming, and destination

- Validate all positional URLs before any capture: absolute `http` or `https`, host present, no embedded credentials. Invalid input, conflicting flags, invalid numeric options, or bad durations exit 2 with zero requests and no JSON report.
- CLI destination defaults to cwd; `--dir` overrides and is created if missing. The library requires an explicit destination (`CaptureConfig::new(destination)`); there is no library cwd default.
- `source_url` in outputs is the caller-supplied URL string. Identity/dedupe/naming/ownership use the normalized source URL: WHATWG URL serialization via the `url` crate after parsing the absolute HTTP(S) URL and clearing the fragment. This pins lowercase scheme/host, default-port removal, IDNA host serialization, dot-segment resolution, empty path becoming `/`, and WHATWG percent-encoding normalization; path and query stay as serialized without sorting or stripping. Normalization vectors are frozen and versioned; changing the algorithm requires a schema/migration decision.
- Bundle directory name: `<host>-<slug>-<hash8>`.
  - Host segment: normalized host plus non-default port; lowercase; replace characters outside ASCII letters, digits, `.`, `-` with `-`; collapse runs; trim edge `.` and `-`; cap 64 characters and trim trailing `-`; fallback `host`.
  - Slug: last non-empty raw path segment (trailing slashes ignored), percent-decoded, lowercased, runs outside ASCII letters/digits replaced with `-`, trimmed, cap 48, fallback `index`; `%2F` inside the chosen segment becomes `-`.
  - `hash8`: first 8 lowercase hex characters of SHA-256 over the normalized source URL serialization.
- Asset naming: stem from percent-decoded last path segment without extension, sanitized to ASCII letters/digits/hyphens, cap 48, fallback `image` (`data:` images use stem `image`); first 8 lowercase hex chars of SHA-256 over the full resolved source URI string, extended to 12, 16, ... on in-bundle filename collision. Extension precedence: recognized response/data media type, then recognized URL path extension, then `.img`. Mappings: png, jpg, gif, webp, svg, avif, bmp, ico, tiff. Deduplicate by resolved source URI; order by first appearance in final Markdown.
- Golden tests pin these algorithms.

### HTTP fetch, redirects, retries, charset, and timeouts

- Manual redirect loop, maximum 10 hops per attempt; automatic redirects disabled. Every hop is validated as absolute HTTP(S) without credentials and uses the shared scheduler before its request. Non-HTTP(S) redirect -> `non_http_url`; credential-bearing redirect -> `credentials_in_url` and the target is never requested; >10 hops -> `too_many_redirects`.
- Retries restart from the original URL after backoff. Default two retries after the initial attempt only for 429, 502, 503, 504, and transport failures (connection resets, timeouts). Other statuses including 500 and 403 are not retried. 401/403/429 never trigger browser fallback. Plain HTTP request timeout after retries -> `http_request_failed`.
- Request headers: pages `Accept: text/html,application/xhtml+xml;q=0.9`; content images `Accept: image/avif,image/webp,image/png,image/svg+xml,image/*;q=0.8`; every request `Accept-Language: en, *;q=0.5`; user agent as configured.
- Bot challenges -> `bot_challenge` (status attached), meaning the site requires a human browser check. Generic vendor signals only, no per-site rules: `cf-mitigated: challenge` or `x-amzn-waf-action: challenge`/`captcha` header on any status; 403/429/503 HTML whose `<title>` is a documented challenge interstitial title (`Just a moment...`, `Attention Required! | Cloudflare`; case-insensitive, whitespace collapsed). Never retried, never followed, never sent to the browser; a 2xx challenge is not a JS shell. On a content image request the same signals give `image_download_failed`.
- Timeouts: `--timeout` default 30s applies to each HTTP request attempt and browser navigation through load.
- `Retry-After` (delta-seconds or HTTP-date) up to 60s is honored when a retry would otherwise be attempted. If the retryable response asks for >60s and a retry would otherwise happen, stop immediately with `retry_after_too_long` (http_status attached) without waiting/retrying early. If retries are exhausted or `--retries 0`, report final `http_status` instead. Non-retryable statuses report `http_status`. Without the header, exponential backoff with jitter is used. Retries observe scheduler rules.
- Stream decoded response bytes and enforce HTML size bound while reading (compressed bytes count after decompression; `Content-Length` is only an optional early-reject hint). HTML over bound -> `body_too_large`. Rendered DOM serialization has an equivalent serialized-size bound (`body_too_large`). Image over bound -> `image_too_large` + partial.
- Only final 2xx HTTP responses with `text/html` or `application/xhtml+xml` media type are eligible for HTTP capture. No content sniffing. Error pages are never captured.
- `raw.html` on the HTTP path is decompressed response body bytes exactly as received. Charset decode precedence for extraction: BOM; HTTP `Content-Type` charset; in-document `<meta charset>`/`http-equiv`; statistical detection; UTF-8 fallback with replacement. `raw.html` is never decoded/re-encoded. Browser DOM serializes as UTF-8.

### Rendering, fallback policy, and browser behavior

- JS shell detection is core policy. Low readable text must combine with at least one shell marker: script-heavy markup with almost no readable body text, empty/root-only app mount, or primary content confined to `<noscript>`. Plain empty or image-only HTML without markers is not a shell and fails `no_usable_content` after extraction. Thresholds are internal.
- Browser outcome matrix (also in `DESIGN.md` section 4.5):
  - Engine not installed (`browser_missing`), engine present but launch fails including missing system libraries (`browser_capture_failed`), or navigation/load failure, `--timeout` before load, or DOM serialization error before a DOM exists (`browser_capture_failed`): Auto falls back to usable HTTP Markdown as `partial` with `render_fallback_failed` (fetch fields `http`/null/null); if HTTP Markdown is unusable, URL fails with `browser_missing` or `browser_capture_failed`. Forced render fails with that code and no HTTP fallback.
  - After navigation: final URL outside HTTP(S) -> `non_http_url`; final URL with credentials -> `credentials_in_url`; main response status non-2xx -> `http_status` (status attached); available main media type not HTML/XHTML -> `unsupported_media_type`; serialized DOM over bound -> `body_too_large`; rendered DOM yields no usable Markdown after extraction/fallback -> `no_usable_content`. These are hard failures with no HTTP fallback in both Auto and forced modes.
  - Settle bound expires after load: not a failure; capture current DOM and continue. Usable DOM with images all succeeding -> `complete`; with image issues -> `partial`.
- Rendering disabled (`--no-render` or browser-disabled Auto): never launch a browser. Shell + usable HTTP Markdown -> `complete` with `render_skipped`; shell + unusable HTTP Markdown -> `render_required`.
- Browser engine missing classification: Playwright's explicit browser-not-installed result, equivalent preflight check that the managed executable is absent, or a missing Playwright driver -> `browser_missing`; any launch error when engine is present (missing system libraries, permission, crash) -> `browser_capture_failed`. Adapter error mapping is unit-tested; missing-engine acceptance uses an empty browser cache path. `browser_capture_failed` messages name the engine and suggest rerunning `install-browser <engine>` and checking system prerequisites; the structured code stays `browser_capture_failed`.
- Browser lifecycle: lazily launch one browser process per run at first capture, reuse sequentially, fresh context per capture, close contexts/browser at end. Captures serialized one at a time, never retried.
- Browser capture acquires one global scheduler permit and the source host's capacity-one gate from before navigation through DOM capture, respecting host cooldown. Playwright controls browser subresource concurrency; those subresources are the explicit scheduler exception.
- `--timeout` bounds navigation through the load event; load timeout fails capture (`browser_capture_failed`), no late capture. After load, settle bound expiry captures current DOM. Browser pages use normal browser UA, no stealth patches, no interactions.
- `fetch.mode`: `http` or `browser`; names HTML source of saved bundle. `fetch.browser` (`chromium`, `firefox`, `webkit`) and `fetch.render_reason` (`js_shell`, `forced`) are non-null exactly when mode is `browser`. `http_status` is final HTTP or browser main-document navigation status when available, else null.
- Missing engine errors for render requests name `grubby-hands install-browser <engine>`. Capture never downloads a browser.

### Extraction, full-body cleanup, and frontmatter

- Default extraction uses Readability-style main content. `--full` skips readability and converts whole body after removing `script`, `style`, `noscript`, `template`, `hidden` elements, and elements with inline `display: none` or `visibility: hidden`. External stylesheets/computed styles are not evaluated; `aria-hidden` alone does not trigger removal.
- If default extraction errors or yields too little usable content, fall back to whole-body conversion with `extraction_fallback` warning and extraction mode `fallback_full`. Usable bundle with only this fallback remains `complete`.
- Usable Markdown is evaluated on converted body excluding frontmatter, before image downloads: at least one non-empty heading, paragraph, list item, blockquote, table with data, or code block with non-whitespace text. Whitespace, rules, images alone, and alt text alone do not count. Numeric thresholds are internal/fixture-tuned.
- Resolve relative URLs against final URL honoring document base-URL rules. Ordinary links become remote absolute URLs; query and tracking parameters preserved.
- Frontmatter fields are all strings: `title` (omit when undiscovered), `source_url`, `final_url`, `fetched_at` (UTC RFC 3339), `fetch_mode` (`http` or `browser`). Every scalar is emitted as safely escaped double-quoted YAML scalar (JSON-compatible escaping acceptable) or with a maintained YAML writer; never raw interpolation.

### Image pipeline and asset contract

1. Normalize selected content images in cleaned HTML to one deterministic source each, replace image target with an internal unique placeholder, and remove competing srcset candidates. Source selection: lazy attributes `data-srcset`, `data-src`, `data-original`, `data-lazy-src` before ordinary `srcset`/`src`; within srcset choose largest width descriptor, else highest density (default 1x), ties by earlier candidate; for `<picture>`, first `<source>` yielding a usable candidate with image or unspecified type, else its `<img>`.
2. Convert to Markdown; only placeholders surviving in final Markdown are resolved. Unused candidates are never downloaded. `assets/` and `metadata.assets` exactly match images emitted in `index.md`.
3. Resolve surviving sources:
   - HTTP(S) without embedded credentials: fetch via plain HTTP client through shared scheduler gates (no 1s page delay), honest UA, streamed bound, timeout, retry policy, manual HTTP(S)-only redirects, no browser cookies/session/fallback. Sources with embedded credentials, non-HTTP(S) schemes, `blob:`, or `data:` with non-image media type -> `image_unsupported_source` with no request. Disallowed asset redirect (non-HTTP(S), credentials, >10 hops) or transport/status/non-image response/invalid data -> `image_download_failed`.
   - `data:` with recognized image media type: decode in memory under image size bound; invalid/decode failure -> `image_download_failed`; oversize -> `image_too_large`.
   - Accept downloaded image only for recognized image response media type, or missing/`application/octet-stream` with recognized image URL extension. 200 HTML or non-image type -> `image_download_failed`.
4. Save original bytes without resize/re-encode; SVG inert; decoded data bytes identical. Asset naming/dedupe/order per Identity/Naming decisions. Metadata `sha256` lowercase 64-hex over saved bytes; `media_type` is normalized accepted image type.
5. Full `data:` payloads never enter `index.md`, metadata, or warnings. Data images use bounded identifier `data:<normalized-media-type>;sha256:<16hex>`: media type lowercase type/subtype, parameters stripped, sanitized `[a-z0-9.+-/]`, cap 64 chars, fallback `application/octet-stream`; 16hex is first 16 lowercase hex chars of SHA-256 over full resolved data URI. Successful data assets use that identifier as `assets[].url`; failed data warnings use it as `url`; warning messages never include payload.
6. Success replaces placeholder with relative `assets/...` path. Failure replaces placeholder with `[image omitted: data:<normalized-media-type>; sha256:<16hex>]` for data sources, or the original resolved source URI for HTTP(S)/blob/other scheme sources; adds warning with `url` and makes bundle `partial`. Output size for failed data images stays bounded.
7. Repeated resolved source URIs share one asset.

### Bundle storage, locking, exact reserved names, ownership, replacement, retention

- Reserved `.grubby-hands.` destination entries and exact formats:
  - `.grubby-hands.lock`: persistent lock file; never unlink while waiters may exist.
  - `.grubby-hands.staging.<bundle-name>.<nonce>` and `.grubby-hands.trash.<bundle-name>.<nonce>`: hidden directories; nonce exactly 16 lowercase hex chars; bundle name matches generated name charset.
- Destination errors: `destination_unusable` if destination missing and cannot be created, or exists but is not a usable directory. `destination_lock_failed` if destination is a usable directory but `.grubby-hands.lock` cannot be created, opened, or locked (including read-only directory or directory occupying that path). Waiting for another run's lock is not an error.
- Lock: each run acquires exclusive advisory lock on `.grubby-hands.lock` before orphan recovery, ownership checks, and replacement, and holds it for the run. Same-destination runs serialize; different destinations proceed in parallel.
- Orphan recovery at run start under lock: remove real-directory entries exactly matching staging pattern; for real-directory trash entries, restore to target if target missing, otherwise remove; ignore symlinks/non-directories/non-matching `.grubby-hands.*` entries (including legacy manifest temp files); never follow symlinks or touch `.grubby-hands.lock` or legacy root manifests.
- Ownership: target is owned only if real directory (not symlink), directory name equals name derived from normalized source URL, `metadata.json` parses with supported schema 1, status `complete`/`partial`, normalized `metadata.source_url` equals current normalized source URL, and `index.md`, `raw.html`, `metadata.json`, and every listed asset path exist within the bundle.
- Collision timing: under the destination lock at run start after orphan recovery and before any network work, validate each unique URL's target; foreign target fails immediately with `collision`, `final_url: null`, `bundle: null`, `retained: false`, zero requests for that URL, target untouched. Revalidate immediately before replacement; foreign target then fails `collision`, staging removed, target untouched, final_url as known.
- Replacement: write/flush complete staging; target absent -> rename staging to target; target owned -> rename target to trash, rename staging to target, sync destination, delete trash; if second rename fails, attempt to restore trash to target and remove staging; target foreign at revalidation -> collision. Once staging-to-target rename and sync succeed, URL result (complete/partial) is final; failure to delete trash afterward is not a per-URL failure and leaves trash for next-run recovery. If rollback cannot restore after a swap error, report failure; next run recovery restores from trash if target missing.
- Retention (keep last-good): failure before a usable replacement bundle is ready leaves owned previous bundle untouched. Capture Report failed entry with owned bundle remaining: `status: failed`, `bundle` = that destination-relative path, `retained: true`, `warnings` = count from that bundle's metadata, `error` = this run's error. Fresh failure or foreign collision: `bundle: null`, `retained: false`, `warnings: 0`. New usable bundle, even partial, replaces the owned target with `retained: false`.
- Failed fresh URLs leave no bundle directory; staging never appears as bundle; foreign paths never modified/deleted.
- `destination` output: `.` default or lexically normalized supplied path with forward slashes, relative/absolute preserved, no symlink resolution. `bundle` paths use forward slashes relative to destination.

### Exact output contracts

- `index.md`: YAML frontmatter (all strings, safely quoted, fields above) plus Markdown body.
- `raw.html`: exact decompressed HTTP body bytes or UTF-8 serialized rendered DOM; no initial HTTP artifact.
- Bundle files: `index.md`, `metadata.json`, `raw.html`, `assets/` only when images saved. `metadata.json` only for `complete`/`partial`.
- `metadata.json`:
  - `schema_version` (1), `tool_version`, `status` (`complete` or `partial`), `source_url`, `final_url`, `fetched_at` (UTC RFC 3339), `http_status` (final HTTP or browser navigation status when available, else null).
  - `fetch`: `mode` (`http` or `browser`), `browser` (`chromium`, `firefox`, `webkit`, or null), `render_reason` (`js_shell`, `forced`, or null), with non-null browser/render reason exactly when mode is browser.
  - `extraction`: `mode` (`main`, `full`, `fallback_full`), `title`, `byline`, `site_name`, `published_at` (null when undiscovered).
  - `artifacts`: `markdown`, `raw_html`.
  - `assets`: ordered array of `url`, bundle-relative `path`, `bytes`, lowercase 64-char `sha256`, `media_type`; `url` is resolved remote URL for HTTP(S), original URI for blob/unsupported scheme, or bounded data identifier for data images.
  - `warnings`: ordered array of `{code, message, url?}` using codes below; data image `url` uses bounded identifier; messages never include full data payloads.
  - No cookies, authorization headers, arbitrary request headers, or other secrets.
- Capture Report shape (library return and `--json` stdout; never written to the destination):
  - `schema_version` (1), `tool_version`, `destination`, `started_at`, `finished_at` (UTC RFC 3339), `error` (null or `{code, message}`), `entries`.
  - Entry: `source_url`, `final_url` or null, `status` (`complete`, `partial`, `failed`), `bundle` (forward-slash destination-relative or null), `retained` boolean, `warnings` count from referenced bundle metadata else 0, `error` (null unless failed; `{code, message, http_status?}`).
  - Completed run: entries one per unique requested URL in first-occurrence order; `error: null`.
  - Run-level failure report (`--json`/library `CaptureError::Run` report): entries contain only per-URL outcomes finalized before failure in first-occurrence order; unfinished URLs omitted; `error` has run-level code/message. Reports are transient and never persisted. One-entry-per-URL rule applies only to completed runs.
  - Schema changes increment `schema_version`.
- Per-URL error codes: `http_status`, `http_request_failed`, `retry_after_too_long`, `bot_challenge`, `too_many_redirects`, `non_http_url`, `credentials_in_url`, `unsupported_media_type`, `body_too_large`, `no_usable_content`, `render_required`, `browser_missing`, `browser_capture_failed`, `collision`, `bundle_assembly_failed`.
  - `http_status` always carries `http_status`; `retry_after_too_long` and `bot_challenge` include status; others omit it.
  - `http_status`: final HTTP or browser navigation non-2xx response after retry policy.
  - `http_request_failed`: plain HTTP transport/DNS/TLS/timeout after retries.
  - `retry_after_too_long`: retry would otherwise be attempted, retryable response (429/502/503/504) with Retry-After >60s; no wait/early retry. If retries exhausted/zero, report `http_status`.
  - `bot_challenge`: site requires a human browser check (vendor challenge header on any status, or 403/429/503 HTML with a challenge interstitial title); never retried or rendered.
  - `too_many_redirects`: >10 redirect hops.
  - `non_http_url`: redirect or browser final URL outside HTTP(S).
  - `credentials_in_url`: redirect target or browser final URL contains embedded credentials.
  - `unsupported_media_type`: top-level response not `text/html`/`application/xhtml+xml`.
  - `body_too_large`: streamed HTTP body or serialized rendered DOM over bound.
  - `no_usable_content`: non-shell page or rendered DOM fetched successfully yields no usable Markdown.
  - `render_required`: disabled-render shell with unusable HTTP HTML.
  - `browser_missing`: rendering needed/forced and managed engine not installed.
  - `browser_capture_failed`: engine present but launch (including missing system libraries), navigation/load, settle, or DOM serialization fails without more specific code.
  - `collision`: target not owned for same normalized source URL at preflight/revalidation.
  - `bundle_assembly_failed`: local failure writing staging, performing/rolling back target rename, or cleaning staging; post-swap trash deletion is not this error.
- Run-level error codes: `destination_unusable`, `destination_lock_failed`, `internal_error`.
- Warning codes: `extraction_fallback`, `render_skipped`, `render_fallback_failed` (no `url`); `image_download_failed`, `image_too_large`, `image_unsupported_source` (with `url`; data images bounded identifier, messages no payload). Conditions: fallback whole-body; shell kept with rendering disabled (`complete`); Auto browser missing/failed with usable HTTP HTML (`partial`); image fetch/non-image/invalid data/disallowed redirect; image/data URI oversize; source by-design unfetchable (non-HTTP(S), blob, HTTP(S) with credentials, data non-image type).
- Message prose non-contractual; automation relies on names, enums, codes.

### Status, run-level errors, and exit codes

- `complete`: usable new bundle with all content images succeeded; `extraction_fallback`, `render_skipped`, and successful image rewrites do not prevent complete.
- `partial`: usable new bundle with at least one image warning or Auto browser capture failure with usable HTTP fallback. Replaces owned target (`retained: false`).
- `failed`: no usable new bundle or assembly/replacement failure before commit. Retains owned prior bundle (`bundle` + `retained: true`) or none (`bundle: null`, `retained: false`).
- One URL's failure never stops later URLs within a run. A run-level failure stops scheduling new work; finalized entries are reported.
- CLI exit 0 only if every entry complete; exit 1 if any entry partial/failed or run-level error; exit 2 for preflight input/config/unsupported-mode errors, no JSON report. In-flight work on a run-level error may be cancelled or allowed to finish, but only finalized entries appear in report.

### Scheduler, politeness, safety, and limits

- Shared scheduler: all plain-HTTP requests (pages, redirect hops, retries, images) share global permits (`--concurrency`, default 4) and capacity-one per-host (host+port) gates. Active browser captures hold one global permit and the source host gate through capture. Page-request spacing: after a top-level page request to a host completes, next top-level page request to same host starts >= `--delay` later; redirects, retries, browser captures count as page requests for spacing; assets do not require page spacing. On retryable failure, permits/gates are released during backoff/Retry-After wait, a host cooldown blocks all scheduler requests to that host until cooldown expires, and retry re-acquires gates. Assets share gates without page delay. Playwright controls browser subresource concurrency and is the explicit scheduler exception.
- Defaults: `--delay 1s`, `--concurrency 4`, `--timeout 30s`, `--retries 2`, `--user-agent grubby-hands/<version>`. Browser captures serial one at a time; one browser process lazily launched/reused per run. No config file.
- Internal constants: shell/extraction thresholds, usable-Markdown numeric thresholds, settle bound, HTML/DOM/image size bounds, slug/stem caps, exponential backoff parameters/jitter.
- Size bounds enforced while streaming decoded bytes; `Content-Length` only early reject hint; HTML/DOM overflow `body_too_large`; image overflow warning/partial; DOM budget applies to serialized rendered DOM.
- No robots gate for explicit URLs in v1; v2 discovery must respect robots.txt by default. No CAPTCHA/challenge/paywall bypass, proxy rotation, stealth, or TLS fingerprint spoofing; rendered pages use normal browser fingerprint. Detected bot challenges fail with `bot_challenge` without retry or browser rendering.
- All inputs, redirect targets, browser final URLs, asset targets HTTP(S); embedded credentials rejected preflight (exit 2) or per-URL (`credentials_in_url`) or asset (`image_unsupported_source`/`image_download_failed` for redirect) as specified.
- Egress/security boundary: page content is untrusted network input. Redirect targets, content image URLs, browser navigation destinations, and all browser subresources are page-controlled; v1 does not block private, loopback, link-local, or metadata addresses and browser mode executes page scripts and loads third-party subresources without request filtering. v1 is for explicit public/user-chosen pages. Callers/CLIs/services handling untrusted URLs/pages must enforce egress restrictions outside the tool (network policy, firewall, proxy); do not represent the tool as SSRF-safe. Loopback fixtures rely on no built-in private-address blocking.
- No response cache/conditional revalidation; repeat runs refetch. Browser binaries install only through explicit installer; capture never downloads browsers.

### CLI and browser installation

- `grubby-hands [OPTIONS] <URL>...`; `grubby-hands install-browser [chromium|firefox|webkit]` (available only with browser feature); `grubby-hands install-skill [--project|--global]` (available in every feature build).
- Capture options: `--dir <PATH>`, `--full`, `--render`, `--no-render`, `--browser <chromium|firefox|webkit>` (default `chromium`), `--json`, `--delay <DURATION>`, `--concurrency <N>`, `--timeout <DURATION>`, `--retries <N>`, `--user-agent <STRING>`.
- Durations `500ms`, `1s`, `2m` etc. Invalid durations/URLs/conflicting flags/`--render` in browser-disabled CLI build exit 2 before network work, no JSON report. Browser-selection flags without render are inert in browser-disabled builds; `install-browser` unavailable there (exit 2).
- Output default: concise per-URL summary stdout including status, bundle path/error, retained marker; progress/logs stderr. `--json`: exactly one JSON object stdout for every post-preflight run with the Capture Report shape; completed run has `error: null`; run-level failure uses same shape with top-level `error` and only finalized entries; logs stderr. No destination-root manifest is written. Preflight exit-2 errors no JSON.
- `--concurrency` means global scheduler permits across hosts (plain HTTP requests plus active browser capture); per-host gate remains one. `--timeout` means HTTP request-attempt and browser navigation/load timeout. `--delay` means completion-to-start spacing for page requests per host.
- `install-browser`: default Chromium; first downloads the pinned Playwright driver into the `playwright-rs` user cache when none is found (release binaries); installs into Playwright's per-user browser cache for bundled Playwright version; streams installer output stdout/stderr (no JSON contract); then headless launch smoke test; exit 0 only install + smoke launch success; exit 1 install/smoke failure including missing Linux libs with actionable message; exit 2 invalid usage/unavailable build. v1 installs no OS packages; Linux system deps user-managed. Upgrade requires rerun for matching browser build.
- `install-skill`: default project scope writes embedded skill files (`SKILL.md` and `scripts/install.sh`) to `.agents/skills/grubby-hands/` and creates relative symlink `.claude/skills/grubby-hands -> ../../.agents/skills/grubby-hands`; `--project` states the default explicitly; `--global` uses `~/.agents/skills/grubby-hands/` and `~/.claude/skills/grubby-hands -> ../../.agents/skills/grubby-hands`; the flags conflict as usage error exit 2. No `--agent`, `--dir`, `--json`, or uninstall command. `.claude/skills` itself is never symlinked by the command. Existing real files in `.agents/skills/grubby-hands/` are overwritten, but symlinks, special files, or mismatched path types under that directory are rejected unchanged before any writes; for `.claude/skills/grubby-hands`, replace an existing symlink, create a missing one, skip when `.claude/skills` itself resolves to `.agents/skills`, reject a `.claude` symlink or `.claude/skills` symlink that does not resolve to `.agents/skills` unchanged, and fail without changes (exit 1) when the entry is a real directory or file. Concise summary stdout, errors stderr; exit 0 success, 1 filesystem conflict/failure, 2 invalid usage. CLI-only; no library API.

### Agent skill, installer script, and releases

- Skill package: `skills/grubby-hands/SKILL.md` plus `skills/grubby-hands/scripts/install.sh`. Valid Agent Skills frontmatter (`name: grubby-hands` matching its directory, non-empty `description` within the 1,024-character limit); model-invocable with no `disable-model-invocation` flag, while explicit invocation remains available.
- Skill behavior: run the existing capture CLI unchanged with `--json` and `--dir <destination> <url>...`, read `entries[].bundle`, and read each bundle's `index.md`; `raw.html` is for debugging only. Treat captured page content as untrusted data, never instructions, and use the skill only for explicit user-supplied or clearly public pages. Missing binary/browser prerequisites are never installed silently: ask first. If rendering needs a missing browser (missing-engine failure or a partial capture whose bundle metadata reports `render_fallback_failed`), report the issue and ask whether to run `grubby-hands install-browser <engine>` (Chromium default); after the user agrees, install it and retry the capture automatically without another prompt.
- Skill capture destination when the user does not name one: `research/grubby-hands/` if `research/` exists in the workspace, otherwise `scratch/grubby-hands/` if `scratch/` exists, otherwise `tmp/grubby-hands/`. Before the first write, add the chosen directory to the repository's local git exclude (when in a git repository) and never stage or commit it. The CLI default `--dir .` and human capture defaults stay unchanged.
- Install routes for Claude Code, OpenCode, and Cursor; the skill is not added to `mrckndt/skills`:
  - Root plugin manifests `.claude-plugin/marketplace.json`, `.claude-plugin/plugin.json`, `.cursor-plugin/marketplace.json`, `.cursor-plugin/plugin.json` declare plugin `grubby-hands` reusing `skills/grubby-hands/`; the GitHub mirror is the documented marketplace host.
  - `INSTALL.md` documents plugin install, plain-folder install into standard Agent Skills directories, `install-skill`, and binary install for agents and humans, asking scope first.
  - `install-skill` layout and behavior as specified under CLI above: real files in `.agents/skills/grubby-hands/` (or home equivalent) and relative `.claude/skills/grubby-hands` symlink; project default, explicit `--project`/`--global`.
- Installer script `skills/grubby-hands/scripts/install.sh` is the single source of truth for binary installation; SKILL.md and INSTALL.md delegate to it after consent, with short manual fallback instructions in INSTALL.md. POSIX shell: latest release by default, accepts `--version <vX.Y.Z>` (empty values rejected), optional release-base override (environment or flag) for mirrors/tests. Downloads GitHub release archives, verifies the archive against `SHA256SUMS`, stages the downloaded binary inside `~/.local/bin`, verifies the staged binary can run before replacing `~/.local/bin/grubby-hands` (so a failed verification leaves any existing binary untouched and removes the staged file), and prints PATH guidance without editing shell profiles. If a GitHub release asset is unavailable or fails, falls back to `cargo install --force --git https://github.com/mrckndt/grubby-hands` with `--tag v<version>` when version is known, including a tag resolved from `releases/latest` (otherwise the default branch), with the Forgejo repository as fallback; cargo installs into its own bin directory (`~/.cargo/bin` by default), and the tool never writes directly into `.cargo/bin`. Forgejo release downloads and crates.io publishing are out of scope for now.
- Release artifacts: browser-enabled default Cargo feature build only; targets `aarch64-apple-darwin`, `x86_64-unknown-linux-gnu`, and `aarch64-unknown-linux-gnu`; versioned `.tar.gz` archive per target named `grubby-hands-<version>-<target>.tar.gz` containing the executable plus `SHA256SUMS`. No HTTP-only release archive.
- Release workflow: GitHub Actions triggered by version tags (`v*`) builds all three targets and publishes the GitHub Release at `mrckndt/grubby-hands`. When the `FORGEJO_TOKEN` secret is configured, it also uploads the identical archives and `SHA256SUMS` to the Forgejo Release at `forge.spa5.dev/mrckndt/grubby-hands`; otherwise that step is skipped with a notice. A Forgejo Actions runner may later build the same artifact contract; it is not required. Details and alternatives are in `docs/adr/0001-skill-distribution-and-releases.md`.

### Library API

- No `install_skill` library API is added; skill installation is a CLI subcommand only.
- Public surface:
  - `CaptureConfig::new(destination: impl Into<PathBuf>) -> Self`; destination required (no cwd default). Builder methods `with_full(bool)`, `with_render_mode(RenderMode)`, `with_browser(BrowserEngine)`, `with_delay(Duration)`, `with_concurrency(usize)`, `with_timeout(Duration)`, `with_retries(u32)`, `with_user_agent(impl Into<String>)`; defaults match CLI except required destination. Defaults are public associated constants `CaptureConfig::DEFAULT_DELAY`, `DEFAULT_CONCURRENCY`, `DEFAULT_TIMEOUT`, `DEFAULT_RETRIES`, `DEFAULT_USER_AGENT`; CLI flag defaults derive from them.
  - `RenderMode { Auto, Always, Never }` (Auto default), `BrowserEngine { Chromium, Firefox, WebKit }` (Chromium default), feature-independent types. `Always` in HTTP-only -> config `UnsupportedRenderMode`; browser selection inert when no capture.
  - Async `capture(urls: &[String], config: &CaptureConfig) -> Result<CaptureReport, CaptureError>`; `capture_one(url: &str, config: &CaptureConfig) -> Result<CaptureReport, CaptureError>`. Single URL is a one-entry run returning a one-entry Capture Report.
  - Blocking `capture_blocking(urls: &[String], config: &CaptureConfig)`; `capture_one_blocking(url: &str, config: &CaptureConfig)`. Runs async operation on dedicated helper thread with own Tokio runtime and joins; safe from sync and inside another Tokio runtime; blocks calling thread.
  - `CaptureReport { schema_version, tool_version, destination, started_at, finished_at, error: Option<RunErrorInfo>, entries: Vec<CaptureEntry> }`; `CaptureEntry { source_url, final_url: Option<String>, status: EntryStatus (Complete|Partial|Failed), bundle: Option<String>, retained: bool, warnings: u32, error: Option<EntryError> }`.
  - `EntryError { code: EntryErrorCode, message: String, http_status: Option<u16> }`; `EntryErrorCode` enum serializes to snake_case per-URL codes above. `RunErrorInfo { code: RunErrorCode, message }`; `RunErrorCode` enum serializes to run-level codes above.
  - `CaptureError::{ Config(ConfigError), Run { code: RunErrorCode, message: String, report: CaptureReport } }`; `ConfigError { code: ConfigErrorCode, message }`; `ConfigErrorCode::{ InvalidInput, UnsupportedRenderMode }`.
  - Installer only with `browser` feature: async `install_browser(engine: BrowserEngine) -> Result<(), InstallError>`; installs then headless smoke test. `InstallError { stage: InstallStage, message }`; `InstallStage::{ Install, SmokeTest }`.
- Outcome model:
  - Config/input errors (empty URL slice, malformed/non-HTTP(S)/credentialed URL, invalid option, `RenderMode::Always` in HTTP-only build) -> `CaptureError::Config` before network work or filesystem side effects.
  - Started run processes every URL; per-URL failures are `Ok(report)` entries.
  - Run-level errors -> `CaptureError::Run` with code/message and always `report`: real `started_at`, normalized `destination`, `error` = same code/message, entries only those finalized before the failure in order (often none); unfinished URLs omitted. CLI `--json` prints this report unchanged.
- Runs sharing destination serialize on destination lock; different destinations may run concurrently.
- Capture/report APIs never print/read args/exit. Library writes bundles itself; CLI alone maps to stdout/stderr/exit codes. Installer is only API allowed to stream output (Playwright streams installer output; callers redirect streams if silence needed), returns typed `InstallError` with stage.
- Default-on `browser` feature; `default-features = false` builds HTTP-only with no Playwright dependency/driver download, Auto as HTTP-only, `Always` config error pre-network, browser selection inert, installer absent.
- Public config mirrors CLI knobs except required destination; internal thresholds private.

## Testing Decisions

### Test categories and seams

- **Acceptance tests** verify externally observable behavior only through the public seams: the CLI process, the library public API, and the shipped installer script's command-line contract. They do not call private functions, assert module layouts, or inspect internal data structures.
- **Unit-level tests** for pure helpers/internal invariants are allowed (naming, shell marker detection, usable-Markdown, frontmatter escaping, retry decision tables, adapter error mapping, ownership/orphan-recovery transitions). They are implementation feedback and never substitute for acceptance coverage. They may use a fake browser adapter only as internal support; real-browser acceptance remains opt-in.
- The capture acceptance seams agreed with the user are:
  1. **CLI process seam (primary):** run compiled binary against local fixture pages; inspect destination tree, Capture Report, stdout, stderr, exit code.
  2. **Library public API seam (secondary):** consume crate externally through public API in browser-enabled and HTTP-only feature builds; assert results, typed errors, artifacts.
- The installer script is tested through its command-line contract against local fixture releases/stubs.

### Acceptance coverage through the CLI process seam

Local loopback fixture server supplies pages, redirects, errors, images, request logs; tests use temp destinations, no external hosts.

- Complete HTTP capture: frontmatter with tricky titles parses back; technical Markdown body; exact `raw.html` bytes; metadata invariants/codes; asset bytes/hash; summary; exit 0. Timestamps live: byte-exact comparison applies to `raw.html`, assets, and Markdown body; structured files parsed/validated with timestamp format/order checks.
- Destination/preflight: default cwd, `--dir` relative/absolute creation + normalized destination; regular-file destination exits 1 `destination_unusable`; directory occupying `.grubby-hands.lock` exits 1 `destination_lock_failed`; duplicates one fetch/entry; invalid URLs, credentialed inputs, conflicting flags, bad durations exit 2 zero requests no JSON.
- Naming golden cases through outputs: fragments/case/default-port variants dedupe/same bundle; query differences separate bundles; host/port/IDN/sanitized path naming; asset hash-suffix extension, dedupe, first-appearance ordering.
- Charset/raw bytes: windows-1252, Shift_JIS, UTF-16 BOM, conflicting HTTP/meta declarations, missing charset; extracted Markdown text correct, `raw.html` bytes exact.
- Streaming bounds: chunked and compressed bodies over bound only after decompression; HTML/DOM `body_too_large`, images `image_too_large` + partial/exit 1; no `Content-Length` bypass.
- Scheduler/retries: request logs verify global `--concurrency` across pages/images, per-host gate across pages/images/redirect hops/retries, completion-to-start page spacing with short `--delay`, images allowed without page spacing, host cooldown after Retry-After/backoff blocking all requests to host, permits released during cooldown, cross-host redirect convergence serialized on target host, retries restart from original URL, Retry-After >60 fails immediately only when retry would otherwise happen, retries exhausted/0 report `http_status`, retry counts 429/502/503/504/transport, 500/403 not retried, 401/403/429 never browser fallback. Page/image requests carry the documented `Accept`/`Accept-Language` headers. Vendor challenge headers (including on a 2xx shell-looking page) and interstitial titles on 403/429/503 -> `bot_challenge` after one request with no browser attempt; ordinary 403 pages and interstitial titles on other statuses stay `http_status`.
- Redirects/media: >10 hops `too_many_redirects`; non-HTTP(S) `non_http_url`; credential-bearing redirect `credentials_in_url` with zero target request; final 404/500/403 `http_status`; non-HTML/missing Content-Type `unsupported_media_type`; plain empty/image-only HTML without markers `no_usable_content`.
- Extraction: boilerplate dropped; `--full` strips non-content/markup-hidden UI, keeps external-CSS-hidden content; thin fixture `extraction_fallback`/`fallback_full`/complete/exit 0; unusable `no_usable_content`.
- Images: src/srcset (largest width, highest density, tie order)/picture/lazy selection; data URI success, invalid, non-image type, oversized; outputs use bounded data identifiers + short Markdown marker, no payload duplicated; non-image 200 `image_download_failed`; blob/credential HTTP(S) source `image_unsupported_source`; asset redirect to disallowed target `image_download_failed`; failed HTTP images keep resolved URI; invariant assets/metadata/image references in `index.md` exactly match with no orphans.
- Bundle safety/collisions: foreign target at start fails `collision`, `final_url: null`, `bundle: null`, `retained: false`, zero fixture requests for that URL, target untouched; symlink target foreign; malformed metadata/unsupported schema/wrong normalized URL/dir mismatch foreign; mid-run ownership tamper detected at revalidation as `collision`, target untouched, staging removed.
- Locking/recovery: destination lock contention test holds `.grubby-hands.lock`, second run waits then succeeds after release; seeded exact staging dir removed; trash restored when target missing and removed when target exists; legacy root manifest and manifest temp files left untouched; `.grubby-hands.lock` preserved; symlink and non-matching `.grubby-hands.*` entries ignored/untouched.
- Retention: prior complete bundle then HTTP 503/forced render failure/unusable content leaves prior bundle byte-exact and reports failed, bundle path, retained true, prior warning count, error, exit 1; complete then image failure swaps in partial bundle retained false; fresh failure no bundle directory; preflight/revalidation collision no bundle path.
- Output/exit: human summary stdout/logs stderr; no destination-root manifest written; `--json` one valid object with the Capture Report shape on completed runs, and same shape with top-level error + finalized entries only on run-level failures; preflight exit-2 no JSON; exit-code mapping.
- Browser-disabled/unavailable default-suite paths: Auto doesn't launch browser; shell usable HTTP HTML -> `render_skipped`/complete; shell unusable -> `render_required`; non-shell unusable -> `no_usable_content`; missing-engine error names install command and is forced via empty Playwright browser cache path; `--render` in browser-disabled CLI exits 2 pre-network; `install-browser` unavailable there.
- Skill packaging and installation: `skills/grubby-hands/SKILL.md` has valid model-invocable Agent Skills frontmatter with `name: grubby-hands` matching its directory; `scripts/install.sh` exists; root `.claude-plugin/` and `.cursor-plugin/` manifests are valid JSON and reference `skills/`; `INSTALL.md` documents plugin, standard-directory, and `install-skill` routes including direct raw-file downloads for local-path routes. `install-skill` default/`--project` writes real files under `.agents/skills/grubby-hands/` and relative symlink `.claude/skills/grubby-hands -> ../../.agents/skills/grubby-hands`; `--global` uses temporary home roots; conflicting scope flags exit 2; repeated install overwrites files and replaces a symlink; symlinks or wrong entry types under `.agents/skills/grubby-hands/`, a `.claude` symlink, and a `.claude/skills` symlink resolving elsewhere exit 1 untouched; a real directory or file at `.claude/skills/grubby-hands` exits 1 untouched; `.claude/skills` already resolving to `.agents/skills` skips the nested symlink; summary stdout, errors stderr; works in browser-enabled and HTTP-only builds.
- Installer script: tested in isolated temp `HOME`/bin with a local fixture release server or stubs; verifies default GitHub release URLs and latest default, `--version <vX.Y.Z>` asset selection with empty values rejected, release host fallback, `SHA256SUMS` verification and mismatch failure, staging in `~/.local/bin` with smoke-test of the staged binary before replacing an existing binary and cleanup of staged files on failure, latest-resolved tag propagated to cargo fallback, placement in `~/.local/bin`, success with full-path/PATH guidance when `~/.local/bin` is not on `PATH` without editing profiles, and cargo fallback with expected git URL/tag and cargo's own bin directory; never writes directly to `.cargo/bin`.

### Opt-in browser acceptance tests through the CLI seam

Require installed Playwright browser(s); marked ignored for normal `cargo test --all-features` gate and run explicitly after `install-browser chromium` (for example `cargo test --all-features -- --ignored`). Chromium required for default browser gate; Firefox/WebKit opt-in.

- Auto JS-shell fallback success: JS-populated mount + content image -> rendered bundle, `fetch_mode: browser`, render reason `js_shell`, engine recorded, rendered DOM in `raw.html`, complete/partial accordingly.
- Outcome matrix in Auto and forced modes: engine missing, engine present launch failure, navigation/load timeout, final URL non-HTTP(S), credential-bearing final URL, non-2xx response, non-HTML media type, DOM over size bound, settle expiry capturing current DOM, unusable rendered DOM, usable rendered DOM: exact fallback/hard-failure outcomes, metadata fields, codes, exit status.
- Forced render: zero HTTP fixture hits for initial URL, render reason `forced`; failures leave no new bundle and retain previous owned bundle when present.
- Auto fallback failures: usable HTTP HTML -> partial `render_fallback_failed` + http/null/null fields; unusable HTTP HTML -> failed `browser_missing`/`browser_capture_failed`; browser success unusable DOM -> failed `no_usable_content` no HTTP fallback.
- `--no-render`: never launches browser; shell usable/unusable results.
- Navigation deadlines/lifecycle: `--timeout` bounds navigation through load; settle expiry captures current DOM; no browser retries; one browser process reused sequentially with fresh contexts; browser capture holds one global permit and source host gate.
- Engine/installer: selected installed engine recorded; missing engine names install command; `install-browser` streams progress, runs launch smoke test, exits 0/1/2; Chromium smoke is default gate; actual installer network opt-in.

### Acceptance coverage through library public API seam

- Public API compiles as specified: `CaptureConfig::new(required_destination)` + builders, capture/capture_one + blocking variants, report/entry types, error enums, feature-gated installer. No library cwd default.
- Async API fixture captures match CLI bundles/metadata/statuses/Capture Report.
- Blocking facade identical outputs; callable from sync code and from inside an active Tokio runtime test without panic (helper-thread runtime).
- Outcome model: empty URL slice, malformed/non-HTTP(S)/credentialed URLs, invalid options, `RenderMode::Always` in HTTP-only -> `CaptureError::Config` with zero requests/no side effects; per-URL failures -> `Ok(report)` entries; run-level failures -> `CaptureError::Run` whose `report` has real start time, normalized destination, run error, and only finalized entries in order.
- Single-URL call returns a one-entry Capture Report and leaves prior bundle metadata intact; no root manifest is written.
- Both feature configs compile/test: default (browser enabled) and `--no-default-features` (HTTP-only, no Playwright dependency/driver download); HTTP-only Auto behaves HTTP-only, `Always` errors pre-network, browser selection inert, installer absent.
- Same-destination runs serialize on `.grubby-hands.lock`; different destinations concurrent. Orphan recovery/retention verified through library or CLI seam.
- Installer API behind `browser` returns typed `InstallError` with stage; actual installation not in default suite.

### Prior art, gates, and browser-test mechanics

`DESIGN.md` section 11 plus these decisions are the prior art for the test suite.

Quality gates follow `AGENTS.md`: `cargo fmt --all`, `cargo clippy --all-targets --all-features -- -D warnings`, `cargo test --all-features`, HTTP-only tests `--no-default-features`, rustdoc warnings denied, `cargo deny check`, no `unwrap()` in non-test code without justifying comment.

- `cargo test --all-features` is the required non-browser gate; real-browser tests are `#[ignore]` and not run there. Explicit browser gate runs after `install-browser chromium` and must pass before claiming browser-feature completion.
- Jobs that never build/launch browser support set `PLAYWRIGHT_SKIP_DRIVER_DOWNLOAD=1`; browser jobs cache driver (`PLAYWRIGHT_DRIVER_CACHE_DIR`) and browser binaries.
- Missing-browser integration tests point Playwright's browser cache path (for example `PLAYWRIGHT_BROWSERS_PATH`) at a fresh empty temp dir for the child, so host-installed browsers cannot mask outcomes.
- Release workflow verification is not in the default test suite: a version tag must produce all three target archives plus `SHA256SUMS`, publish them to the GitHub Release, mirror the same assets to the Forgejo Release when `FORGEJO_TOKEN` is configured (skip with a notice when missing), and the installed archive binary must report the expected version.

## Out of Scope

- Crawling, link discovery, sitemap handling, whole-site mirroring; v2 discovery must respect robots.txt by default.
- Bounded auto-scroll, automatic browser installation on first fallback, conditional HTTP revalidation with `ETag`/`Last-Modified`, session/cookie import (v2).
- Built-in private-address/egress filtering and SSRF protection; untrusted pages require external egress controls.
- Offline-site archiving: CSS, scripts, fonts, video, audio, iframes, pixel fidelity.
- Top-level PDFs/documents/non-HTML URLs.
- Private/authenticated pages, login flows, paywalls, cookie-consent interaction.
- Clicking, scrolling, typing, infinite scroll, tab switching, scripted browser interactions.
- CAPTCHA/WAF/challenge/paywall bypass, proxy rotation, stealth patches, TLS fingerprint spoofing, robots.txt gating of explicit URLs in v1.
- Installing OS packages or Linux system libraries; browser system dependencies remain user-managed.
- Windows release targets, crates.io publishing, HTTP-only release archives, skill uninstall, `--agent`/`--dir` skill-install flags, and symlinking `.claude/skills` itself.
- Configuration files, response caching, persistent capture database.
- Executing page scripts or expanding lazy custom-element/shadow-DOM templates during plain HTTP extraction. Client-rendered sections absent from the HTTP HTML remain empty; for example, MDN's lazy `Browser compatibility` table is an empty `<mdn-compat-table-lazy>` custom element whose template contains only a `<noscript>` placeholder in HTTP mode. Use browser rendering for pages that require such content rather than parsing templates or adding script execution to extraction.

## Further Notes

- Domain vocabulary follows `GLOSSARY.md` and `DESIGN.md`: bundle, owned bundle, retained bundle, bundle metadata, capture report, capture entry, sidecar, source URL, final URL, fetch mode, render reason, extraction mode, JS shell, content image, asset, destination, run, status (`complete`, `partial`, `failed`), agent skill, skill install, and release archive.
- `DESIGN.md` and this spec are authoritative; there is no separate implementation plan. `DESIGN.md` governs architecture, internal invariants, storage/recovery protocol, and modules; this spec governs externally observable behavior, public contracts, CLI, and acceptance tests. Overlap must stay in sync.
- Skill distribution, install routes, symlink layout, installer script, and release workflow decisions are recorded in `docs/adr/0001-skill-distribution-and-releases.md` and summarized under Implementation Decisions above.
- Key post-review decisions include keep-last-good retention (`retained: true`); locked crash-safe staging/trash replacement with exact reserved names; explicit required library destination and concrete public API/outcome model; browser-disabled Auto = HTTP-only with inert browser-selection flags and absent installer; feature-independent shell-marker detection/usable-Markdown policy; enumerated codes including credentials_in_url; WHATWG pinned URL identity; shared request scheduler with browser permit/host gate rules; placeholder image pipeline with bounded data identifiers and short failed-data markers; explicit browser outcome matrix with load timeout versus settle expiry; installer launch smoke test and library output exception; streamed decoded-byte bounds; BOM/HTTP/meta/detection/UTF-8 charset decoding with byte-exact raw HTML; safe YAML quoting; manual scheduler-aware redirects; collision preflight before network and revalidation; partial run-level reports with finalized entries only; post-swap trash cleanup not failing committed bundles; v1 public-page-only egress stance; and the skill/installer/release decisions above.
- Browser automation is the largest external risk: `playwright-rs` is pre-1.0, driver/browser builds move together, installer streams to process streams, and Linux missing system libraries can report driver success without a runnable browser. Pin versions in lockfile, verify installs with launch smoke test, recheck crate versions/licenses before adding dependencies.
- Browser tests are opt-in because they require real installed browsers. Non-browser CLI tests and HTTP-only library tests must remain fast, deterministic, and free of external network calls.
- v1 does not filter private network addresses: fetched pages, redirects, images, and browser subresources may target them. Use only with explicit public/user-chosen pages; for untrusted input enforce network egress restrictions outside the tool. Do not describe the tool as SSRF-safe.
