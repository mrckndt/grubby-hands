# Exhaustive Test Matrix

> **TL;DR:** A risk-based end-to-end test matrix for every `grubby-hands` feature, with current automated coverage mapped to it, depth and challenge scenarios spelled out, and known gaps called out. The default suite already covers most contracts; this plan tracks the remaining gaps, the real-browser and Linux-container verification, and regression tests for the defects found during review.
> **Door:** One-way for the public contracts in `docs/specs/web-capture-v1.md` and `docs/specs/link-following.md`; two-way for internal test seams and the synthetic harness.
> **Source specs:** `docs/specs/web-capture-v1.md`, `docs/specs/link-following.md`, `DESIGN.md`

## Goals

- **G1:** Verify every externally observable contract through the CLI process, library public API, and installer script seams, with no external network dependencies in the default suite.
- **G2:** Exercise a realistic synthetic site end-to-end: static and JS-rendered pages, site-served Markdown, boilerplate, images, charsets, compression, redirects, retries, challenges, robots.txt, and link following.
- **G3:** Cover Link Following depth graphs, ordering, budgets, scope, robots.txt, duplicates, failures, deferred commits, and Discovered Lists.
- **G4:** Cover bot-challenge and error variants, including lookalikes, non-HTML responses, oversized bodies, SVG/MathML titles, diagnostics, and browser-only challenge paths.
- **G5:** Cover the browser feature in Chromium, Firefox, and WebKit, plus the release-like first-use browser installation path (`install-browser` downloading the pinned Playwright driver and engine, smoke test, no silent capture-time downloads).
- **G6:** Keep `DESIGN.md` and both specs in sync with tested behavior; record any remaining manual or out-of-scope checks.

## Test Seams

| Seam | What it proves | Where |
| --- | --- | --- |
| Unit-level tests | Pure helpers and internal invariants: naming, URL identity, shell detection, usable Markdown, image selection, frontmatter, retry decisions, browser error mapping, ownership/recovery transitions. | `#[cfg(test)]` modules in `src/` |
| Default acceptance suite | CLI process and fixture server: bundles, raw bytes, metadata, reports, request logs, exit codes, scheduler timing, storage safety, Link Following, library API, skill/installer script contracts. No live browser required. | `tests/*.rs` with `cargo test --all-features` and `--no-default-features` |
| Opt-in browser suite | Real Playwright engines through the CLI process seam: Auto fallback, forced render, hard failures, challenges, post-load navigation, history API, timeouts, settle expiry, context isolation, engine selection, installer CLI. | `tests/browser_ignored.rs`, run with `--ignored` after installing browsers |
| Linux container verification | Release-like binary without a bundled driver, fresh user cache, first-use `install-browser` download and smoke test, missing-driver classification, Linux system libraries, synthetic site end-to-end. | Podman container using the repository checkout and synthetic server |
| Synthetic end-to-end harness | Integrated multi-feature run against a loopback HTTP/1.1 server with realistic pages and server misbehavior; catches interactions the focused fixtures can miss. | `scratch/e2e/e2e.py` (ad hoc, not part of the default gate) |

## Test Matrix

Status legend: **Covered** = automated in the default suite; **Browser** = automated in the opt-in browser suite; **Verified** = exercised during this review with a container or synthetic harness; **Gap** = add a regression/acceptance test; **Ambiguous** = spec clarification needed; **Out of scope** = documented non-goal.

### 1. Input, CLI, destination, and storage

| ID | Scenario | Expected | Existing coverage | Status |
| --- | --- | --- | --- | --- |
| CLI-01 | Missing URL, malformed, non-HTTP(S), credential URL, bad duration/number, conflicting flags | Exit 2, no JSON, no network, destination not created; credentials never echoed | `tests/cli_http_errors.rs` preflight tests | Covered |
| CLI-02 | `--render` and `--no-render` conflict; feature-disabled `--render` and `install-browser` | Exit 2 before network; browser flags inert otherwise | `tests/cli_extraction.rs`, `tests/cli_bundles.rs` | Covered |
| CLI-03 | Default destination (cwd), `--dir` relative/absolute creation, normalized destination display | Bundle in expected path, destination field normalized with forward slashes | `tests/cli_http_errors.rs`, `tests/library.rs` | Covered |
| CLI-04 | Regular file destination, uncreatable destination, directory at lock path | Run-level `destination_unusable` / `destination_lock_failed`, exit 1, JSON report shape, zero requests | `tests/cli_http_errors.rs` | Covered |
| CLI-05 | Duplicate normalized URLs in one invocation | One fetch/entry, first source URL and position kept | `tests/cli_http_errors.rs` | Covered |
| CLI-06 | Human stdout vs stderr progress; `--json` one object; run-level failure report entries only finalized | Exact output contracts, no root manifest | `tests/cli.rs`, `tests/cli_http_errors.rs`, `tests/cli_link_following.rs` | Covered |
| CLI-07 | Lock contention; same/different destination concurrency | Same-destination runs wait then succeed; different destinations proceed | `tests/cli_bundles.rs`, `tests/library.rs` | Covered |
| CLI-08 | Orphan staging/trash recovery; symlink/non-matching reserved entries ignored; legacy manifest preserved | Exact reserved-name recovery only, no symlink following | `tests/cli_bundles.rs` | Covered |
| CLI-09 | Foreign target at preflight and changed at revalidation; symlink target; bad metadata variants | `collision`, zero/targeted requests, target untouched, staging removed | `tests/cli_bundles.rs` | Covered |
| CLI-10 | Retention on failure: prior complete/partial bundle byte-exact; partial replacement swaps in; fresh failure leaves none | `retained`/`warnings`/`bundle` fields exact | `tests/cli_bundles.rs` | Covered |
| CLI-11 | Read-only destination assembly failure | `bundle_assembly_failed`, no new bundle, legacy files untouched | `tests/cli_bundles.rs` | Covered |
| CLI-12 | Destination path is a symlink to a directory; lock path is a symlink | Deterministic destination behavior; no unintended outside writes | none | Gap |
| CLI-13 | Empty `--dir ""` | Run-level destination error, not preflight usage error | none | Gap |

### 2. HTTP fetch, transport, retries, encoding, bounds

| ID | Scenario | Expected | Existing coverage | Status |
| --- | --- | --- | --- | --- |
| HTTP-01 | User agent default/override; page/image/robots Accept and Accept-Language headers | Documented headers on every request including redirects and images | `tests/cli_http_errors.rs`, `tests/cli_scheduler.rs` | Covered |
| HTTP-02 | Redirects: 301/302/303/307/308, relative chains, exactly 10 hops, 11 hops | Follow valid chains, record source/final URL, `too_many_redirects` on 11th without requesting target | 302/10/11-hop tests plus `http_edge_statuses_and_redirect_codes` for 301/303/307/308 | Covered |
| HTTP-03 | Redirect to non-HTTP(S), credentialed target, empty Location loop | `non_http_url` / `credentials_in_url` / `too_many_redirects`; secrets never echoed; no target request | `tests/cli_http_errors.rs` | Covered |
| HTTP-04 | Final 401/403/404/500; 429 retry semantics; no browser fallback on 401/403/429 | `http_status` with status; 401/403/500 not retried; 429 retried then `http_status` | `tests/cli_http_errors.rs` | Covered |
| HTTP-05 | Retryable 429/502/503/504 and transport drop/timeout; retry restarts original URL; 403/500 not retried | Exact attempt counts and final status/codes | `tests/cli_http_errors.rs` | Covered |
| HTTP-06 | `Retry-After` seconds/HTTP-date/0/<=60/>60; retries exhausted or `--retries 0`; host cooldown | Wait honored, `retry_after_too_long` only when a retry would happen, cooldown blocks same-host requests | `tests/cli_http_errors.rs`, `tests/cli_scheduler.rs` | Covered |
| HTTP-07 | Compression: gzip, deflate, brotli, zstd; chunked transfer; raw bytes | Decoded body exceeds bound counted after decompression; `raw.html` is decompressed bytes exact | `gzip_deflate_and_chunked_bodies_keep_exact_decompressed_raw_bytes`; brotli/zstd verified in synthetic harness | Covered / Verified |
| HTTP-08 | Streamed HTML bound (chunked, compressed, Content-Length hint); Markdown bound; image bound | `body_too_large`; `image_too_large` + partial; no early header bypass | `tests/cli_http_errors.rs` | Covered |
| HTTP-09 | Charset precedence: BOM, HTTP charset, meta charset/http-equiv, comments, statistical detection, UTF-8 fallback; raw bytes exact | Decoded text correct and raw file bytes unchanged | `tests/cli_http_errors.rs`, charset fixture tests | Covered |
| HTTP-10 | Meta charset in script/noscript/comment byte prescan behavior | Matches browser HTML prescan for in-document meta; comments ignored | comment tested; script prescan verified against Chromium | Verified (add regression if changed) |
| HTTP-11 | Media types: HTML, XHTML, Markdown, X-Markdown, plain text, missing Content-Type | Accepted paths only; error diagnostics content type | `tests/cli_http_errors.rs`, `tests/cli_markdown.rs` | Covered |
| HTTP-12 | TLS self-signed certificate failure classification; TLS transport failure retries | `http_request_failed` after retries, no bundle | none | Gap |
| HTTP-13 | IPv6 loopback URL `http://[::1]:port/` and non-default port naming | Capture succeeds or clear transport error on hosts without IPv6; naming uses `2001-...`/`port` rules | IPv6 naming unit only; fixture binds `::1` for `localhost` | Partial: add CLI IPv6 case |
| HTTP-14 | 204 No Content; 304 Not Modified; 3xx without Location | Deterministic `no_usable_content`/`http_status` behavior, no artifact | `http_edge_statuses_and_redirect_codes` | Covered |
| HTTP-15 | Keep-alive HTTP/1.1 server and concurrent request reuse | Scheduler gate and client handle persistent connections cleanly | Fixture uses `Connection: close` | Verified by synthetic Python HTTP/1.1 server (add fixture if needed) |
| HTTP-16 | Request timeout during headers, body streaming, and retry | `http_request_failed` after retries; permits released | header/delay test covered | Covered |

### 3. Extraction, Markdown source, frontmatter, metadata, reports

| ID | Scenario | Expected | Existing coverage | Status |
| --- | --- | --- | --- | --- |
| EXT-01 | Main-content extraction drops nav/aside/footer/cookie banners, keeps article in layout wrappers | Clean Markdown, metadata title/byline/site/published | `tests/cli_extraction.rs`, `tests/cli.rs` | Covered |
| EXT-02 | `--full` keeps body chrome, strips script/style/noscript/template/hidden/inline CSS hidden, keeps external-CSS-hidden and aria-hidden | Exact markers present/absent | `tests/cli_extraction.rs` | Covered |
| EXT-03 | Readability failure or thin main content falls back to full body with `extraction_fallback`/`fallback_full` | Complete bundle, one warning | `tests/cli_extraction.rs` | Covered |
| EXT-04 | Technical Markdown fidelity: nested lists, GFM compact tables, code fences/language hints, headings, links, buttons/permalink cleanup | Compact table shape, code unchanged, generic language hints only | `tests/cli_extraction.rs`, `tests/cli_markdown.rs` | Covered |
| EXT-05 | `<base href>` resolution, first base wins, invalid/non-HTTP base falls back | Relative links/images resolved against base | `tests/cli_extraction.rs` | Covered |
| EXT-06 | Usable Markdown predicate: paragraphs, headings, lists, quotes, tables, code blocks, HTML blocks; images alone, URL-only text, linked images rejected | Deterministic `no_usable_content`/shell fallback | `tests/cli_extraction.rs`, unit tests | Covered |
| EXT-07 | Safe frontmatter: tricky titles, quotes, controls, Unicode, `true`/`null`, ordering; discovered list quoting | YAML parses back exactly | unit + CLI tests | Covered |
| EXT-08 | Markdown source: frontmatter split/title, exact `raw.md`, links/images/reference definitions, entities/raw HTML untouched, `--full` no effect, charset, unusable source | `source_markdown` bundle and assets | `tests/cli_markdown.rs` | Covered |
| EXT-09 | Metadata schema 3 / report schema 3 fields, invariants, timestamps, warnings ordering, no secrets | Exact JSON shape and values | many CLI/library tests | Covered |
| EXT-10 | Malformed HTML, huge title, missing head/body, XHTML namespace | Graceful extraction/diagnostics; title bounded to 120 chars + `...` | title truncation tested; malformed variants partial | Partial: add malformed HTML fixture |

### 4. Content images and assets

| ID | Scenario | Expected | Existing coverage | Status |
| --- | --- | --- | --- | --- |
| IMG-01 | Source selection: lazy attributes order, srcset width/density/tie/commas, `<picture>` type filtering, missing src dropped | Selected source fetched once; unused candidates never requested | `tests/cli_images.rs`, unit tests | Covered |
| IMG-02 | Theme-variant same-alt consecutive pairs (siblings and text-free wrappers), runs of 3+ kept, different/empty/text-separated kept | Second variant removed and never fetched until 3+ | `tests/cli_images.rs` | Covered |
| IMG-03 | `data:` images: base64 padded/unpadded/percent-encoded, SVG, invalid base64, non-image media type, oversized, bounded identifiers and short failure markers | Assets saved, no payload in index/metadata/warnings, warnings partial | `tests/cli_images.rs`, unit tests | Covered |
| IMG-04 | HTTP image acceptance: recognized media type, alias canonicalization, extension fallback for missing/octet-stream, non-image 200 failure | Correct extension/media type or `image_download_failed` | `tests/cli_images.rs` | Covered |
| IMG-05 | Image URLs: `blob:`, non-HTTP schemes, credentials, redirects to disallowed targets, redirect loops, retries | `image_unsupported_source` / `image_download_failed`; no secret/data leak | `tests/cli_images.rs` | Covered |
| IMG-06 | Image timeout/size/retry policy and scheduler gates | `image_too_large`/`image_download_failed`, bounded concurrency, no page-spacing requirement | `tests/cli_images.rs`, `tests/cli_scheduler.rs` | Covered |
| IMG-07 | Placeholder collision with page text, non-ASCII sources, dedupe, first-appearance order, hash collision suffix extension | No page-text rewriting; assets/metadata/index references match exactly | `tests/cli_images.rs`, unit tests | Covered |
| IMG-08 | Asset metadata bytes/hash/path and asset directory exact set | No orphan files or missing references | `tests/cli_images.rs` | Covered |

### 5. Politeness, scheduler, limits

| ID | Scenario | Expected | Existing coverage | Status |
| --- | --- | --- | --- | --- |
| SCH-01 | Global concurrency across hosts/pages/images/active browser | Never exceeds `--concurrency`; browser holds one permit | `tests/cli_scheduler.rs`, browser unit ignored test | Covered |
| SCH-02 | Per-host capacity-one gate across pages/images/redirect hops/retries/browser | No overlapping tool-driven requests to same host:port | `tests/cli_scheduler.rs`, browser unit test | Covered |
| SCH-03 | Page spacing completion-to-start, redirects/retries count, images exempt, Crawl-delay raises spacing | Timing assertions in request log | `tests/cli_scheduler.rs`, `tests/cli_link_following.rs` | Covered |
| SCH-04 | Retry cooldown releases permits and blocks all host requests; giving up keeps cooldown | Cooldown timing preserved; other hosts proceed | `tests/cli_scheduler.rs` | Covered |
| SCH-05 | Cross-host redirect convergence serialized on target host | No target-host overlap | `tests/cli_scheduler.rs` | Covered |
| SCH-06 | Browser captures serialized, one process reused, fresh context per page | Sequential captures; no cookie/local state carryover | `tests/browser_ignored.rs` | Browser |

### 6. Bot challenges and response diagnostics

| ID | Scenario | Expected | Existing coverage | Status |
| --- | --- | --- | --- | --- |
| CH-01 | Vendor challenge header `cf-mitigated: challenge` on 403/503 and on 2xx shell-looking page | `bot_challenge` with status, no retry, no browser, no script fetch | `tests/cli_http_errors.rs` | Covered |
| CH-02 | `x-amzn-waf-action: challenge` / `captcha` on any status | `bot_challenge` with canonical header/value diagnostics | `tests/cli_http_errors.rs` | Covered |
| CH-03 | Challenge interstitial titles exact (`Just a moment...`, `Attention Required! \| Cloudflare`), whitespace/case normalized | `bot_challenge` on 403/429/503 only, title signal | `tests/cli_http_errors.rs` | Covered |
| CH-04 | Ordinary 403/404 with non-challenge title; challenge title on 200/404 | `http_status`, not `bot_challenge` | `tests/cli_http_errors.rs` | Covered |
| CH-05 | Challenge signals on content image | Image warning `image_download_failed`, bundle partial | `tests/cli_edge_matrix.rs` `content_image_challenge_signals_warn_and_mark_bundle_partial` | Covered |
| CH-06 | Diagnostics shape: content type, bounded title, challenge signal, retry-after seconds; no raw headers/cookies/bodies | Exact report diagnostics, message facts, failed URL leaves no bundle | `tests/cli_http_errors.rs` | Covered |
| CH-07 | Foreign-namespace SVG/MathML `<title>` containing challenge phrase; diagnostics title from SVG only | Ignore non-HTML document title; ordinary `http_status`, no SVG title in diagnostics | `tests/cli_http_errors.rs` `foreign_namespace_titles_are_not_html_document_titles`; policy and browser-ignored unit/CLI tests | Fixed + regression tests |
| CH-08 | Oversized (over 8 MiB) HTTP 403/429/503 HTML body or rendered DOM with challenge interstitial title | `bot_challenge` with title signal before status/media/size rejection; memory stays bounded | `tests/cli_http_errors.rs` `oversized_challenge_titles_are_detected_before_status_and_size_rejection`; policy unit test | Fixed + regression tests |
| CH-09 | Challenge header on redirect response before following in HTTP path; challenge header on browser main response | HTTP fails immediately; browser never commits challenge DOM | HTTP header any status covered; browser header covered | Covered |
| CH-10 | Browser challenge matrix across Chromium, Firefox, WebKit | Same `bot_challenge`, diagnostics, no bundle in all engines | `tests/browser_ignored.rs` (Chromium); all three verified in synthetic harness | Partial: optional all-engine test |
| CH-11 | CAPTCHA/interactive login/JS challenge pages | No bypass, no clicking/typing; fail or capture only passive content | out of scope behavior documented | Out of scope |

### 7. Link Following and depth tests

| ID | Scenario | Expected | Existing coverage | Status |
| --- | --- | --- | --- | --- |
| LF-01 | Depth 0 default; `--max-pages`/`--scope` without depth; bad values | No robots/follow work; v1 report fields; usage exit 2 | `tests/cli_link_following.rs` | Covered |
| LF-02 | Depth 1 main-content links only; `--full` follows nav links; raw Markdown links/references/autolinks, images/raw HTML ignored | Exact request sets, depth 1 entries | `tests/cli_link_following.rs` | Covered |
| LF-03 | Link filters: self, fragment, query variants distinct, non-HTTP(S), credentials, non-page extensions | No requests/counts for filtered; query variants separate bundles | `tests/cli_link_following.rs` | Covered |
| LF-04 | Depth 2 level-synchronous order, deterministic document/run order, repeated links once; links beyond max depth not counted | Exact entry order, timing barrier, `links_not_followed` zeros beyond depth | `tests/cli_link_following.rs`; `link_following_cycles_and_depth_limit_do_not_count_beyond_depth` | Covered |
| LF-05 | Page Budget shared across seeds, seeds exempt, failed/collided attempts consume, robots/extension skipped do not | Exact attempt counts, not-followed budget | `tests/cli_link_following.rs` | Covered |
| LF-06 | Scope `host` vs `any`, cross-host seed redirect, out-of-scope redirect captured but not expanded, same hostname different port | Hostnames compared case-insensitively, scheme/port ignored for scope | cross-host tests plus `host_scope_follows_same_hostname_on_another_port` | Covered |
| LF-07 | robots.txt: grubby-hands group precedence, Allow/Disallow, 404/403/410 allow, 429/5xx/drop/invalid/oversized/redirect failure disallow, empty 200 allow | Allowed/disallowed requests and counts | existing robots tests plus `robots_txt_empty_allows_and_oversized_disallows_the_origin` | Covered |
| LF-08 | robots.txt fetched once per origin per level, prefetched concurrently under concurrency, panic fails run internal_error | Request log counts/overlap; internal error report | `tests/cli_link_following.rs` | Covered |
| LF-09 | `Crawl-delay` spacing from robots fetch to first followed page and between pages; >30s disallows; lower `--delay` wins max | Timing assertions | `tests/cli_link_following.rs` | Covered |
| LF-10 | Discovered List frontmatter + metadata: order, titles, normalized URLs, relative paths exist, duplicates collapse, self excluded, failed/retained excluded, seeds/parents included | Exact lists and resolvable paths | `tests/cli_link_following.rs` | Covered |
| LF-11 | Final-URL duplicate: no entry/bundle, budget consumed, alias links list earlier bundle; links at depth N not followed | Exact report/bundles/lists | `tests/cli_link_following.rs` | Covered |
| LF-12 | Deferred commit with depth >= 1: no visible bundle before last level, staging orphan recovery on next run, run-level error cleans staging and leaves prior bundles | Directory visibility snapshots, cleanup | `tests/cli_link_following.rs` | Covered |
| LF-13 | Discovered failure retains prior bundle; exit code seeds only; human output seeds/discovered/not-followed line | Exit 0 for discovered failures; exit 1 for seed failures; output lines | `tests/cli_link_following.rs` | Covered |
| LF-14 | Markdown-served seed with relative/reference links, images, `raw.md`, Discovered List | Followed targets and discovered metadata | `markdown_seed_follows_links_and_writes_discovered_list` | Covered |
| LF-15 | Browser-rendered seed (JS shell) followed by HTTP/browser pages, deferred commit, Discovered List | Seed `fetch.mode: browser`, discovered URLs listed, paths valid | `tests/browser_ignored.rs` `browser_rendered_seed_links_are_followed_with_discovered_list`; all engines verified in container synthetic run | Browser / Verified |
| LF-16 | Library API depth/scope/max_pages parity in default and HTTP-only builds | Same report fields and bundles as CLI | `tests/library.rs` | Covered |
| LF-17 | Link Following with discovered JS shell and missing browser cache | Failed discovered entry `browser_missing`, budget consumed, seed exit 0, no fallback warning on failed entry | `discovered_js_shell_fails_with_browser_missing_when_cache_is_empty` | Covered |
| LF-18 | Cycles/A-B-C graph, links discovered from multiple parents, budget exhausted at depth 2, robots-disallowed at depth 2 | Exact selection/order/counts | `link_following_cycles_and_depth_limit_do_not_count_beyond_depth` plus existing depth-2 tests | Covered |

#### Depth test scenarios (detailed)

1. **Chain with max depth:** seed -> A -> B -> C, `--depth 2`: captures seed, A, B; C not requested and not counted in `links_not_followed` (links beyond depth are not counted).
2. **Diamond with cycles:** seed -> A, B; A -> C, seed; B -> C, A; `--depth 2`: C fetched once, entries seed, A, B, C in run/document order; no infinite loop; discovered lists list C from A and seed from A if captured.
3. **Budget with seeds:** two seeds with 3 + 2 in-scope links, `--max-pages 3`: seeds always captured, 3 discovered attempts in seed/link order, remaining 2 counted as budget; failed/collided discovered count, robots-disallowed do not.
4. **Final-URL duplicates:** seed links X and alias-to-X; both selected (2 budget), one bundle for X, no alias entry, seed's list names alias URL with X's bundle path; links from later pages to alias resolve to X.
5. **Robots per level:** depth 1 candidates across two origins fetch robots concurrently once per origin; 404 allows, 503/429/drop disallows origin; Crawl-delay raises spacing for later page requests and first followed page; >30s disallows.
6. **Scope and redirects:** seed redirects from host A to host B, then B host links in scope; discovered page on A redirects to C (out of scope for `host`) captured but its links not followed; `--scope any` follows all HTTP(S) hosts; same hostname on different port is in scope for `host`.
7. **Site-served Markdown + browser seeds:** Markdown link/ref/autolink following and browser-rendered link following produce Discovered Lists with paths resolving to captured `index.md`.
8. **Interrupted follow run:** kill/run-level failure mid-follow leaves prior bundles untouched, no new bundles, staging leftovers removed by next run.

### 8. Browser feature and installation

| ID | Scenario | Expected | Existing coverage | Status |
| --- | --- | --- | --- | --- |
| BR-01 | Feature mode matrix in default and `--no-default-features` builds | HTTP-only Auto behaves HTTP-only; Always config error exit 2; browser flags inert; installer absent | `tests/cli_extraction.rs`, `tests/library.rs` | Covered |
| BR-02 | Auto JS-shell fallback success with dynamic DOM and image | `fetch.mode: browser`, engine/reason, raw rendered DOM, assets | `tests/browser_ignored.rs` | Browser |
| BR-03 | Forced render skips HTTP pre-fetch and records `forced`; retains prior bundle on failure | Zero grubby UA request; metadata fields | `tests/browser_ignored.rs` | Browser |
| BR-04 | `--no-render` never launches browser; shell usable -> `render_skipped` complete; unusable -> `render_required` | Warning/status/exit | `tests/cli_bundles.rs`, `tests/cli_extraction.rs` | Covered |
| BR-05 | Missing engine vs launch failure vs missing driver classification; Auto fallback partial/failed; forced failure; no install during capture | Exact codes/messages; empty cache forces missing; no browser download | default missing-cache tests; release-like Linux container missing-driver verified | Covered / Verified |
| BR-06 | Hard failures after navigation: final URL non-HTTP/credentials, challenge, non-2xx, non-HTML, oversized DOM, unusable DOM; no HTTP fallback in Auto | Exact outcome table, diagnostics, no bundle | `tests/browser_ignored.rs`, fake browser unit tests | Browser |
| BR-07 | Post-load navigation validates latest response status/media type; history API URL changes; meta refresh; alert dialog | Latest final document result; no stale status; page still captures if valid | post-load/history/alert covered; `forced_render_webkit_captures_landing_after_immediate_meta_refresh`; settle expiry unit tests | Browser / Fixed + Verified |
| BR-08 | Navigation timeout before load vs settle-bound expiry capturing current DOM | Failure vs complete with mutated DOM | `tests/browser_ignored.rs` | Browser |
| BR-09 | Fresh contexts/cookies, one browser process reused sequentially, serialized captures, scheduler permit/host gate | Isolation and scheduling assertions | `tests/browser_ignored.rs`, unit ignored test | Browser |
| BR-10 | Chromium/Firefox/WebKit selected engine metadata and captures | Engine recorded and works | individual tests + synthetic all-engine run | Browser / Verified |
| BR-11 | `install-browser chromium\|firefox\|webkit`: fresh cache downloads pinned driver when absent, installs engine, streams progress, smoke test; exit codes 0/1/2 | First-use installation works; smoke failure message with system libs; invalid usage 2 | Linux container fresh Chromium verified; host Firefox/WebKit install verified; existing ignored CLI tests | Verified / Browser |
| BR-12 | Release-like binary without driver in fresh container: no-network install fails cleanly at install stage with no partial cache; missing driver capture returns browser_missing before navigation; skill asks consent | No silent downloads, no false success, no leftover staging | Linux container verified | Verified |
| BR-13 | Browser redirects to non-HTTP(S) scheme blocked by engine (`Location: file:`/`ftp:`/`data:`) | Clarify whether `browser_capture_failed` (engine navigation error before final URL) or `non_http_url`; document exact behavior | probe: Chromium returns `browser_capture_failed` with ERR_UNSAFE_REDIRECT/ABORTED | Ambiguous: clarify spec/design |
| BR-14 | Browser install upgrade cache mismatch; driver present but engine missing; engine present but driver missing | Rerun `install-browser` installs matching build; capture never installs | only partially simulated | Gap: test partial-cache states |
| BR-15 | Browser engine missing for discovered page under Link Following | Discovered entry fails `browser_missing`, budget consumed, seed exit unaffected | `discovered_js_shell_fails_with_browser_missing_when_cache_is_empty` | Covered |
| BR-16 | Browser page with oversized main DOM and challenge title on blocking status | `bot_challenge` before body size rejection | policy browser unit test | Fixed + regression test |
| BR-17 | Browser page starts navigating during post-load settle (immediate meta refresh, JS redirect); network-idle wait consumes settle bound | Transient DOM serialization "page is navigating" race is tolerated/retried within settle bound; final landing/current DOM captured; no intermittent `browser_capture_failed` | `forced_render_webkit_captures_landing_after_immediate_meta_refresh`; unit tests for settle expiry DOM capture/failure | Fixed + regression tests |

### 9. Library API and feature builds

| ID | Scenario | Expected | Existing coverage | Status |
| --- | --- | --- | --- | --- |
| LIB-01 | `CaptureConfig` required destination and builder defaults/constants; public types and serialization | Matches CLI defaults; public types serialize as specified | `tests/library.rs` | Covered |
| LIB-02 | Async `capture`/`capture_one` bundle/report parity; blocking facade sync and inside Tokio runtime | Same artifacts/report; no panic | `tests/library.rs` | Covered |
| LIB-03 | Config/input errors typed and side-effect-free; run-level errors carry report with finalized entries | `CaptureError::Config`/`Run` shapes | `tests/library.rs` | Covered |
| LIB-04 | Default `browser` feature and `--no-default-features` HTTP-only; installer absent/feature-gated | Both builds compile/test; behavior matrix | `tests/library.rs`, CI matrix | Covered |
| LIB-05 | Link Following builders and report fields in both builds | CLI parity | `tests/library.rs` | Covered |
| LIB-06 | Installer API typed stages; capture/report APIs never print/read args/exit | Verified by tests and code review | `tests/library.rs` | Covered |

### 10. Agent skill, installer script, releases

| ID | Scenario | Expected | Existing coverage | Status |
| --- | --- | --- | --- | --- |
| SKL-01 | `SKILL.md` frontmatter valid, model-invocable, instructions match CLI/consent/capture workflow | Valid package and content | `tests/cli_skill.rs` | Covered |
| SKL-02 | `install-skill` project/global layouts, symlink replacement/conflict rejection, overwrite, usage errors, both feature builds | Exact filesystem layout and exit codes | `tests/cli_skill.rs` | Covered |
| SKL-03 | `install.sh` release latest/version, checksum mismatch, staged binary smoke test before replace, PATH guidance, cargo fallback/tag, missing curl/platform | Contract behavior | `tests/installer_script.rs` | Covered |
| SKL-04 | Plugin manifests and INSTALL.md routes | Valid JSON/references/docs | `tests/cli_skill.rs` | Covered |
| SKL-05 | Skill consent flow for missing browser/binary and automatic retry after install | Instructions only; agent behavior manual review | `skills/grubby-hands/SKILL.md`, `INSTALL.md` | Manual |
| SKL-06 | Release workflow on tags builds all three targets, checksums, GitHub release, optional Forgejo mirror | Workflow YAML correctness; live tag verification manual | `.github/workflows/release.yml` | Manual / out of default suite |

### 11. Security and privacy boundaries

| ID | Scenario | Expected | Existing coverage | Status |
| --- | --- | --- | --- | --- |
| SEC-01 | Credentialed input URLs and redirect targets never leak credentials in stdout/stderr/metadata/warnings | Redacted error messages, zero target request | `tests/cli_http_errors.rs` | Covered |
| SEC-02 | `data:` payloads never enter index/metadata/warnings; SVG inert bytes; no cookies/auth headers stored | Bounded identifiers/markers only | `tests/cli_images.rs` | Covered |
| SEC-03 | Reserved entries/symlinks; foreign directories untouched; no path traversal via asset metadata | Ownership and recovery refuse symlinks/escapes | `tests/cli_bundles.rs` | Covered |
| SEC-04 | Egress/SSRF boundary and browser subresources documented; no stealth/anti-detection | Docs consistent; normal UA/fingerprint | Docs + tests | Covered |
| SEC-05 | Destination lock symlink behavior and raw HTML provenance | No writing through unintended paths; raw exact | lock symlink not tested | Gap |

## Real-world synthetic verification performed

On 2026-12-28 the whole tool was exercised through a loopback synthetic HTTP/1.1 site and a Linux arm64 container:

- **Default suite:** `cargo test --all-features` (254 tests total: 234 default + 20 ignored browser tests) and `cargo test --no-default-features` (213 tests) pass; format, clippy, rustdoc gates pass. `cargo deny check` could not run because cargo-deny is not installed on this host.
- **Opt-in browser suite:** all 19 CLI browser tests plus the ignored browser unit test pass on host with Chromium, Firefox, and WebKit installed.
- **Linux container build:** `cargo build --locked` with `PLAYWRIGHT_SKIP_DRIVER_DOWNLOAD=1` produces a release-like binary with no bundled driver. `install-browser chromium` from a fresh empty user cache downloads the pinned Playwright driver and Chromium into the cache, runs installer output, and passes the headless smoke test (exit 0). Without network, the same command fails at the install stage (exit 1) with no leftover driver/browser cache files. On a container missing Linux shared libraries, install succeeds but the smoke test fails with an actionable `smoke test failed` message (exit 1).
- **Missing driver/browser capture paths:** with a fresh cache, Auto shell unusable returns `browser_missing` (names `install-browser chromium`) without requesting page scripts; Auto usable shell returns `partial` with `render_fallback_failed`; forced render returns `browser_missing` without any HTTP pre-fetch; plain HTTP pages stay complete.
- **Synthetic site:** rich article with boilerplate/table/code/nested lists/images/theme variants/data URI/broken images; `--full`; charsets (windows-1252, Shift_JIS, UTF-16 BOM, browser-prescan meta-in-script parity); gzip/deflate/brotli/zstd/chunked; HTML/image bounds; redirects/retries/Retry-After; challenge headers/titles; Link Following depth/budget/scope/robots/Markdown source/duplicates; browser Auto/forced/no-render/engine matrix/timeout/settle/post-load/history/alert/meta refresh/cookies/link following.
- **Container/synthetic runs:** the Linux arm64 container built with `PLAYWRIGHT_SKIP_DRIVER_DOWNLOAD=1` installed `chromium`, then `firefox` and `webkit`, all with exit 0 and headless smoke tests; the Linux binary passed the synthetic harness inside the container with all three engines and no external network (187 checks, 0 failed). The host binary passed the same synthetic harness (189 checks, 0 failed, adding host-only brotli/zstd compression routes).
- **Container cleanup:** all temporary containers, volumes, and test images created for this verification were removed after the run.

## Defects found and delegated

| Bug | Symptom | Status |
| --- | --- | --- |
| SVG/MathML `<title>` treated as HTML document title | HTTP 403 with only `<svg><title>Just a moment...</title></svg>` fails as `bot_challenge` with SVG title diagnostics instead of `http_status`; same shared inspector affects browser validation and ordinary failure diagnostics | Fixed with regression tests (`foreign_namespace_titles_are_not_html_document_titles`, policy and browser-ignored tests) |
| Oversized challenge response/DOM skips title inspection | HTTP 403 HTML and browser DOM over the 8 MiB bound with `<title>Just a moment...</title>` report `http_status` instead of `bot_challenge`, missing title diagnostics | Fixed with regression tests (`oversized_challenge_titles_are_detected_before_status_and_size_rejection`, policy browser unit test) |
| Immediate meta refresh navigation race | WebKit 15/15 and Chromium/Firefox 1-2/15 runs fail `browser_capture_failed` with `serialize rendered DOM: ... page is navigating and changing the content` instead of capturing `/landing` | Fixed with `forced_render_webkit_captures_landing_after_immediate_meta_refresh` and settle-expiry unit tests (also guarantees a final DOM attempt after network-idle consumes the settle bound) |

## Open gaps and next actions

1. Remaining default-suite gaps: TLS self-signed failure classification, IPv6 loopback CLI case, malformed HTML variants, destination/lock symlink behavior, brotli/zstd acceptance tests (currently synthetic-harness verified).
2. Remaining opt-in browser gaps: all-engine challenge matrix as a single automated test, browser install partial-cache/upgrade states, and alert/meta-refresh cross-engine assertions beyond the WebKit meta-refresh regression (all engines are covered by the container synthetic run).
3. Clarify in `DESIGN.md` and specs how an engine-blocked browser redirect to a non-HTTP(S) scheme is classified (`browser_capture_failed` before final URL vs `non_http_url`).
4. Keep live release workflow verification (tag build, GitHub/Forgejo publication) manual until a tagged release is cut, and run `cargo deny check` in an environment where cargo-deny is installed.
5. Out of scope: Windows targets, crates.io publication, CAPTCHA/WAF bypass, login/cookie import, whole-site mirroring, built-in private-address egress blocking.

## Gates

Run before claiming completion:

```sh
cargo fmt --all -- --check
cargo clippy --all-targets --all-features -- -D warnings
cargo test --all-features
cargo clippy --all-targets --no-default-features -- -D warnings
cargo test --no-default-features
RUSTDOCFLAGS="-D warnings" cargo doc --no-deps --all-features
RUSTDOCFLAGS="-D warnings" cargo doc --no-deps --no-default-features
cargo deny check
```

Opt-in browser gate (after `install-browser chromium`, and firefox/webkit for engine tests):

```sh
PLAYWRIGHT_BROWSERS_PATH="$PWD/.cache/ms-playwright" cargo test --all-features -- --ignored --test-threads=1
```
