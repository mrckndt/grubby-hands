# Spec: grubby-hands link following

Status: agreed 2026-12-26, amended 2026-12-28 for linked documents/attachments and schema 4
Amends: `docs/specs/web-capture-v1.md`. Where this spec and the v1 spec differ (Capture Report schema, `metadata.json` schema, frontmatter, exit codes, robots.txt, Link Following extension skips, file-only bundle isolation, out-of-scope list), this spec wins. Everything not mentioned here is unchanged.

## Problem Statement

v1 captures only the URLs the caller names. An article or doc page is often only half the context: the pages it links to (a referenced guide, a linked announcement on another site) are what an LLM needs next. Today an agent must find those links itself, capture them in a second run, and later guess which bundle in `./research` belongs to which link, because bundle names end in a hash it cannot compute.

## Solution

An opt-in **Link Following** mode. With `--depth N` (N ≥ 1), a Run also captures **Discovered URLs**: links in the Markdown body of pages it captured, breadth-first from the **Seed URLs**, up to **Link Depth** N, within a **Link Scope** (`host` by default, or `any`), and bounded by a **Page Budget** (`--max-pages`, default 15). Discovered fetches respect robots.txt.

Every page bundle captured by such a Run carries a **Discovered List** in its `index.md` frontmatter and `metadata.json`: the title, URL, and local path of each page its body links to that the Run captured. An LLM reading an article can open exactly the related pages that were captured, instead of searching the destination.

Link Following selects pages only. Linked files (documents, archives, media) are downloaded per page according to the independent file flags (`--documents`/`--no-documents`, `--risky-documents`, `--attachments`) and are never Discovered URLs: they ignore robots.txt, Link Scope, Page Budget, and page spacing, have no Capture Entry, and never appear in Discovered Lists. File-only Seed bundles are likewise isolated: they contribute no links and are never listed in any page's Discovered List. Without `--depth`, behavior is v1 behavior plus the file-only/attachment rules and the versioned report and metadata schema changes below.

## User Stories

### Turning it on

1. As a user, I want link following off by default (`--depth 0`), so that existing commands and scripts capture exactly what they did before.
2. As a user, I want `--depth N` to capture pages up to N links away from my Seed URLs, so that I control how far the run reaches.
3. As a user, I want `--max-pages N` (default 15) to cap how many Discovered URLs one Run attempts, shared by all Seed URLs, so that a link-heavy page cannot turn into a site mirror.
4. As a user, I want my Seed URLs always captured and never counted against the Page Budget, so that following links never drops a page I asked for.
5. As a user, I want `--scope host` (default) to follow only links to the hostnames of my Seed URLs, and `--scope any` to follow links to any host, so that I can capture a blog post together with the external pages it cites.
6. As a user, I want `--max-pages` or `--scope` without `--depth` of at least 1 to be a usage error, so that settings are never silently ignored.

### Which links are followed

7. As a user, I want links taken only from the Markdown body that becomes `index.md`, so that what is followed matches what was captured: main content by default, the whole body with `--full`, the source Markdown for site-served Markdown. Navigation dropped by extraction and sitemaps are never followed.
8. As a user, I want links whose path has a downloadable file-bucket extension (documents, risky documents, archives, images, audio/video, fonts) or an excluded executable/installer/script extension skipped before any request, robots check, or budget charge, regardless of the file flags, so that they waste neither requests nor budget. `.html`, `.php`, `.json`, and extensionless paths remain followable.
9. As a user, I want a link that differs only by fragment treated as the page itself, and links differing by query string treated as different pages, so that link identity matches v1 URL identity.
10. As a user, I want pages visited breadth-first in document order, one depth level at a time, so that the same site yields the same set of pages on every run and the nearest pages win when the budget runs out.

### Politeness

11. As a site owner, I want Discovered URLs checked against my robots.txt for the `grubby-hands` user agent token, so that link following honors my crawl rules. Seed URLs stay exempt, as in v1.
12. As a site owner, I want a `Crawl-delay` honored as a longer per-host page spacing, so that the tool slows down when I ask it to.
13. As a user, I want the existing `--delay`, `--concurrency`, `--timeout`, and `--retries` to govern followed pages exactly as they govern seeds, so that there is one set of politeness knobs.

### Output

14. As an LLM reading a captured article, I want a Discovered List in its frontmatter naming each captured page it links to, with title, URL, and a relative path to that page's `index.md`, so that I can open related context directly.
15. As an automation agent, I want the same Discovered List in `metadata.json`, so that tools can walk captured pages without parsing Markdown.
16. As a user, I want followed pages stored as ordinary bundles side by side in the destination, one level deep, so that the layout does not change.
17. As an automation agent, I want each Capture Entry to carry its Link Depth and the page that first linked to it, and the report to count in-scope links not followed because of robots.txt or the Page Budget, so that I know whether more context was available.
18. As a user, I want the exit code to reflect only my Seed URLs, so that a broken link on someone else's site does not make my run look failed.
19. As a user, I want a Link Following Run to commit its bundles only when it finishes, so that every committed bundle's Discovered List is accurate, and an interrupted run leaves my previous bundles untouched.
20. As a user, I want linked documents/attachments downloaded from every committed page at any depth (including depth 0 and the maximum depth) according to the file flags, without becoming Discovered URLs, robots checks, scope filters, Page Budget charges, Capture Entries, Discovered List entries, or page-delay waits, so that file gathering and page following stay independent.
21. As a user, I want file-only Seed bundles committed with the run (deferred at depth ≥ 1), skipped from link extraction and `CapturedIndex`, never named in any page's Discovered List, still marking their final URL seen and contributing a Seed's final redirect host to `host` scope, so that redirects and links never re-follow a file as a page while Seed host scope stays accurate. A page linking a file-only Seed URL still downloads its own attachment copy when the link extension is an enabled bucket.

## Implementation Decisions

`DESIGN.md` section 4.9 holds the architecture. The deferred commit is recorded in `docs/adr/0002-deferred-commit-for-link-following.md`.

### CLI and library configuration

- New capture options: `--depth <N>` (default 0, no upper bound), `--max-pages <N>` (default 15, at least 1), `--scope <host|any>` (default `host`).
- `--max-pages` or `--scope` given while depth is 0 is a usage error: exit 2, no network work, no JSON report. `--max-pages 0` is a usage error.
- Library: `CaptureConfig::with_depth(u32)`, `with_max_pages(u32)`, `with_scope(LinkScope)`; `LinkScope { Host, Any }` with `Host` default; constants `CaptureConfig::DEFAULT_DEPTH` (0), `DEFAULT_MAX_PAGES` (15), `DEFAULT_SCOPE` (`LinkScope::Host`). The CLI derives its defaults from them. `with_max_pages(0)` returns `CaptureError::Config` with `InvalidInput` before network work. The library does not reject budget or scope settings at depth 0; they are inert there (the usage rule is a CLI concern).

### Link extraction

- Source: the final Markdown body of a page captured as `complete` or `partial`, after links are resolved to absolute URLs, through the same shared `markdown` link scanner used by attachment rewriting. Links are inline links, reference/collapsed/shortcut links with definitions, and autolinks parsed with `pulldown-cmark`, including Markdown lines inside a standalone JSX/MDX component wrapper block (a capitalized tag such as `<Frame>` followed by Markdown before the next blank line), in document order. Image destinations are never links. Raw HTML inside the body (including `<a>` in a Markdown source), code, and reference labels without a definition are not links. Entity-escaped destinations are included with parser-decoded URLs and syntax-boundary spans.
- Each link is resolved, must be HTTP(S) without embedded credentials, and is reduced to its normalized identity (v1 section 4.8, fragment removed). A link to the page itself is ignored.
- Followability uses the shared `filetypes` classification on the percent-decoded last path segment (compound suffixes `.tar.gz`/`.tar.bz2`/`.tar.xz`/`.tar.zst` first; otherwise text after the last dot when non-empty, so leading-dot `.pdf` counts as `pdf` and trailing-dot `file.` has no extension; ASCII lowercase). Followable iff the classification is neither a downloadable file bucket nor an excluded executable/installer/script extension, independent of `--documents`/`--risky-documents`/`--attachments`. Skipped extensions:
  - Documents: `pdf`, `csv`, `epub`, `txt`.
  - Risky documents: `doc`, `docx`, `docm`, `xls`, `xlsx`, `xlsm`, `ppt`, `pptx`, `pptm`, `odt`, `ods`, `odp`, `rtf`.
  - Attachments: archives `zip`, `tar`, `gz`, `tgz`, `bz2`, `xz`, `7z`, `rar`, `zst`, `tar.gz`, `tar.bz2`, `tar.xz`, `tar.zst`; images `png`, `jpg`, `jpeg`, `gif`, `webp`, `svg`, `avif`, `bmp`, `ico`, `tif`, `tiff`; audio/video `mp3`, `mp4`, `m4a`, `wav`, `ogg`, `webm`, `mov`, `avi`, `mkv`, `flac`; fonts `woff`, `woff2`, `ttf`, `otf`.
  - Excluded executables/installers/scripts: `dmg`, `exe`, `msi`, `pkg`, `appx`, `msix`, `deb`, `rpm`, `apk`, `appimage`, `snap`, `flatpak`, `iso`, `bat`, `cmd`, `com`, `scr`, `ps1`, `psm1`, `sh`, `bash`, `zsh`, `run`, `vbs`, `jar`, `ipa`, `dll`, `so`, `dylib`.
  - `.html`, `.php`, `.json`, and extensionless paths remain followable and are tested as such.
- A Discovered URL that still turns out not to be a page (non-HTML response over HTTP or browser) fails with the existing `unsupported_media_type` error and consumes Page Budget.
- Linked file Attachments are not discovered by Link Following; the attachment pipeline (v1 spec) runs on every committed page at any depth according to the file flags.

### File-only Seed bundles

- Explicit Seed URLs bypass bucket flags: an excluded executable/installer/script URL extension fails preflight after collision with `unsupported_media_type`, `final_url: null`, exit 1, zero requests/browser launches, and prior owned bundle retention when present (v1 spec). Non-excluded non-HTML Seed responses become file-only bundles (`raw.<ext>`, `extraction.mode: source_document`, `index.md` stub `[raw.<ext>](raw.<ext>)`).
- File-only bundles contribute no links (`links: []`): `settle_level` skips link extraction and `CapturedIndex` registration, but still adds a Seed's final URL host to `host` scope (`add_seed_host`) and marks the final URL seen (`mark_seen(final_url)`) so it is never re-followed as a page.
- No page's `metadata.discovered` or `index.md` frontmatter names a file-only bundle. File-only Seed entries are `depth: 0`, `discovered_from: null`, `status: complete` (or failed/retained per v1 rules).
- At depth ≥ 1, file-only Seed bundles stage and commit at run end with the rest of the run through the crash-safe swap; at depth 0 they commit as soon as ready. A file-only Seed's final redirect host is added to Seed host scope for Link Following, while pages linking a file-only Seed URL still download their own attachment copy when the link extension qualifies.

### Scope

- `host`: a link is in scope when its hostname (case-insensitive, any scheme, any port) equals the hostname of any Seed URL's source URL or final URL. Including final hostnames keeps `http://x.dev` → `https://www.x.dev` seeds useful.
- `any`: every HTTP(S) link is in scope.
- A Discovered URL whose final URL (after redirects or browser navigation) is out of scope is still captured, but links in its body are not followed. Its own Discovered List is still written.

### Traversal and Page Budget

- Breadth-first and level-synchronous: every capture at depth k finishes before depth k+1 is selected. Candidates for depth k+1 are ordered by their discovering page's position in the run order, then by first appearance in that page's body. A URL already seen in the run (as a seed, a queued URL, or a capture at any depth) is not queued again.
- Selection walks candidates in that order: out-of-scope links are dropped; robots.txt is checked (below); each remaining URL consumes one unit of Page Budget and is captured. When the budget is exhausted, the remaining in-scope candidates of every later level are counted as `budget` and not fetched.
- The budget counts every selected Discovered URL whatever its outcome, including a preflight `collision` and a final-URL duplicate.
- Pages at depth N have no links followed; they still run the per-page attachment pipeline for enabled file links. Links in them still appear in Discovered Lists when the target was captured in the run.
- Final-URL duplicates: when a Discovered URL's final URL equals the normalized final URL of a page that comes earlier in the run order (any seed, or a discovered page earlier in breadth-first order), no bundle is written and no Capture Entry is emitted for it; Discovered Lists linking to it point to the earlier page's bundle.

### robots.txt

- Applies to Discovered URLs only; Seed URLs are never checked.
- Fetched once per origin (scheme, host, port) per Run, from `/robots.txt`, through the shared scheduler as a page request (spacing, retries, `Retry-After`, redirects, size bound all as v1). Parsed with `texting_robots`, matching the `grubby-hands` product token.
- Fetched per level, before selection walks the candidates: when Page Budget remains, the robots.txt of every origin among the level's unseen in-scope candidates that the Run has not read yet is fetched concurrently, up to `--concurrency` at a time, so slow or unreachable origins wait on one another only when there are more of them than `--concurrency`. A robots.txt fetch that fails unexpectedly (an internal panic) fails the Run with `internal_error`. The walk then checks each candidate against the known outcomes, so the selected URLs and counts are the same as checking one candidate at a time. Accepted trade-off: a Run may fetch robots.txt from origins whose candidates the Page Budget never reaches.
- Outcomes: 2xx parses the rules; 404, 410 and other 4xx except 429 allow everything; 429, 5xx after retries, transport failure, or a bound or redirect failure disallow every Discovered URL of that origin for the Run.
- `Crawl-delay` of at most 30 seconds raises the page spacing of every later page request to that host in the Run to the larger of `--delay` and the crawl delay. A larger `Crawl-delay` disallows that origin's Discovered URLs for the Run. A robots.txt that cannot be parsed also disallows the origin.
- Disallowed URLs consume no budget, get no Capture Entry, and are counted as `robots`. Redirect hops of an allowed Discovered URL are not rechecked against the target origin's robots.txt.
- No option disables the check.

### Discovered List

- Present on bundles committed by a Run with depth ≥ 1. It lists, in order of first appearance in the bundle's Markdown body, each distinct linked page captured in the same Run as `complete` or `partial`: seeds and discovered pages alike, at any depth, excluding the bundle itself. Retained bundles of failed pages and pages captured by other Runs are never listed. When two links resolve to the same bundle, the first link's entry is kept.
- `index.md` frontmatter field `discovered`, omitted when the list is empty or the Run has depth 0:

  ```yaml
  discovered:
    - title: "Getting started"
      url: "https://x.dev/docs/start"
      path: "../x.dev-start-1a2b3c4d/index.md"
  ```

  `title` is omitted when the linked page has none. `url` is the normalized link target as it appears in this page. `path` is relative to the bundle directory. Every scalar is a safely double-quoted YAML string, as for the other frontmatter fields; `discovered` is the only non-scalar field.
- `metadata.json` field `discovered`: array of `{ url, title, bundle }`, `title` null when undiscovered, `bundle` the destination-relative linked bundle directory; an empty array when there is nothing to list.
- The list is fixed at commit time. Later reruns or deletions of linked bundles can leave it stale; it changes only when its own bundle is recommitted.

### Commit timing

- Runs with depth 0 commit each bundle as soon as it is assembled, as in v1.
- With depth ≥ 1, each usable bundle is assembled into its staging directory and held there. After the last level finishes, each staged bundle's Discovered List is written into its `index.md` and `metadata.json`, and bundles are committed in run order with the v1 revalidation and crash-safe swap. Lists are computed from staged bundles before commits, so a rare commit failure (`collision` at revalidation, `bundle_assembly_failed`) can leave another bundle's entry pointing at a retained or missing bundle.
- A `failed` entry is finalized when the page fails; a `complete` or `partial` entry is finalized at its commit. On a run-level error, staged bundles are removed best-effort and the report holds only finalized entries, as in v1. Staging left by a crash is removed by orphan recovery at the next Run in that destination.

### Output contracts

- `metadata.json` `schema_version` becomes 4 (this spec originally introduced schema 3 with `discovered`; schema 4 adds ordered `attachments[]` and file-only `source_document` bundles as specified in the v1 spec). Ownership recognizes schemas 1 through 4 with strict non-symlink path checks, so existing owned page and file-only bundles are replaced on rerun; page <-> file-only reruns swap through the crash-safe protocol. Older binaries treat schema 4 bundles as foreign collisions on downgrade.
- Capture Report `schema_version` becomes 3 (link following added the fields below in schema 2; response diagnostics added optional `error.diagnostics` in schema 3, specified in `docs/specs/web-capture-v1.md`):
  - Entries gain `depth` (integer, 0 for seeds) and `discovered_from` (the `source_url` of the entry whose page first linked to this one, null for seeds). For a discovered entry, `source_url` is the normalized link target.
  - Entry order: seeds in first-occurrence request order, then discovered entries in breadth-first selection order.
  - The report gains `links_not_followed: { robots, budget }`, counts of distinct in-scope Discovered URLs not attempted for each reason. Both are 0 at depth 0. Links beyond `--depth` are not counted.
- Exit codes: exit 0 when every seed entry is `complete`; exit 1 when a seed entry is `partial` or `failed`, or on a run-level error. Discovered entries never affect the exit code. Exit 2 is unchanged.
- Human output lists seed entries, then discovered entries with their depth, then one line with the not-followed counts when either is non-zero.
- Error and warning codes: schema 4 adds per-URL error codes `attachment_too_large` and `attachment_type_mismatch` (file-only Seeds/refetch) and warning codes `attachment_download_failed`, `attachment_too_large`, and `attachment_type_mismatch` (linked files), specified in the v1 spec. Run-level error codes are unchanged. Capture Report JSON stays schema 3 with additive code strings; public Rust `EntryErrorCode` and `WarningCode` enums are not `#[non_exhaustive]`, so downstream exhaustive matches may need new arms.

### Agent skill

- `SKILL.md` drops "no crawling". It uses `--depth 1` when the user wants a page plus the pages it references, keeps `--depth` above 1 or `--scope any` for explicit requests, and tells the agent to follow a bundle's `discovered` frontmatter rather than search the destination. It documents the file flags/defaults (`--documents` default on, `--no-documents` to skip linked downloads and its non-rollback caveat, `--risky-documents`, `--attachments`), `attachments` metadata and file-only `raw.<ext>`/`source_document` bundles, the unpaced cross-origin file egress warning, and the schema 4 downgrade collision note. Captured content stays untrusted data.

### Dependencies

- Add `texting_robots` 0.2.2 (MIT OR Apache-2.0) for robots.txt parsing and `Crawl-delay`; it brings `anyhow`, `bstr` 0.2, `nom` 7, `regex`, `thiserror` 1, and `lazy_static`. Verify it against `cargo deny check` when that gate runs. Its last release is from 2023; the parser sits behind the `robots` module seam so it can be replaced.

## Testing Decisions

All acceptance tests use the local loopback fixture server and never contact external hosts. Cross-host cases use `localhost` and `127.0.0.1` as distinct hostnames; the fixture server also binds `::1` so `localhost` reaches it whichever address resolves first. No public API exists for DNS overrides.

### Acceptance coverage through the CLI process seam

- Default depth 0 makes no requests beyond v1 plus enabled linked-file downloads (no robots.txt fetch); reports carry `depth: 0`, `discovered_from: null`, zero `links_not_followed`; bundles have no `discovered` frontmatter and an empty `discovered` metadata array; linked files download per flags and never become Discovered URLs.
- `--depth 1` on a fixture page with links in main content and in navigation captures only the main-content targets; `--full` also follows the navigation links.
- `--depth 2` visits level by level in document order; a link seen twice is fetched once; self-links and fragment variants are ignored; query variants are distinct.
- Page Budget: seeds never counted; budget shared across seeds; exhaustion counted in `links_not_followed.budget`; failed and collided discovered URLs consume budget; robots-disallowed and extension-skipped ones do not.
- Scope: `host` rejects other hosts and accepts the seed's final host after a cross-host seed redirect; `any` follows other hosts; an out-of-scope redirect target is captured but its links are not followed.
- robots.txt: disallow and allow rules for the `grubby-hands` token; 404 allows; 503 after retries and 429 disallow the origin; `Crawl-delay` spacing in the request log; `Crawl-delay` above 30 disallows; robots.txt fetched once per origin; a level's robots.txt requests to different origins overlap; seeds on a disallowed path are still captured.
- Discovered List: frontmatter parses back with title, URL, and paths that resolve to existing `index.md` files; links to seeds and pages found via other parents are listed; failed and retained targets are not; final-URL duplicates point to the earlier bundle and produce no entry or bundle.
- Exit codes: failed discovered page with complete seeds exits 0; failed seed exits 1; excluded Seed preflight exits 1 with schema 3 JSON; a failed default-on linked document makes its page `partial` (so a Seed partial exits 1, a Discovered partial leaves exit 0).
- Usage errors: `--max-pages` or `--scope` without `--depth`, `--max-pages 0`, bad `--scope` value exit 2 with zero requests and no JSON.
- Deferred commit: a run-level failure mid-follow leaves prior bundles byte-for-byte untouched and no new bundle directories; seeded staging from an interrupted follow run is removed by the next run.
- Schema: metadata schema 4 written; schema 1, 2, 3, and 4 page/file-only bundles are owned and replaced on rerun (including page <-> file-only); report schema 3 fields present with additive error/warning code strings.
- Extension skips: with all new file flags off at `--depth 1`, bucket links (`.pdf`, `.csv`, `.epub`, `.txt`, `.docx`, `.zst`, `.zip`, `.png`) and excluded links (`.exe`, `.sh`) are never selected as pages, consume zero robots fetches or Page Budget, and yield zero `links_not_followed` counts, while `/page.html`, `/page.php`, `/data.json`, and extensionless paths stay followable; dotfile `.pdf`, trailing-dot `file.`, percent-encoded `setup%2Eexe`, and compound `.tar.gz`/`.tar.bz2`/`.tar.xz`/`.tar.zst` vectors are pinned; the legacy `/doc.pdf` filter test runs with explicit `--no-documents`.
- Attachments and file-only isolation: at `--depth 1` linked documents download into page bundles with zero budget/robots/Discovered List effect (including cross-host under `--scope host` and at max depth); file-only Seeds (extensionless plus redirecting final PDF) commit at run end with `depth: 0`, never appear in any page's `discovered`/frontmatter, are not re-followed via redirect final URL, add final redirect host to `host` scope, and a page linking a file-only Seed URL downloads its own attachment copy when the link extension qualifies; zero extra PDF requests from link selection.

### Acceptance coverage through the library public API seam

- `with_depth`, `with_max_pages`, `with_scope`, `LinkScope`, file flag builders (`with_documents`, `with_risky_documents`, `with_attachments`) and default constants compile and match CLI behavior; `with_max_pages(0)` returns `CaptureError::Config` with no requests; report fields `depth`, `discovered_from`, `links_not_followed` and schema 4 bundle metadata match CLI `--json` output in default and HTTP-only builds.

### Unit-level tests

- Shared Markdown link scanner (inline, angle, reference/collapsed/shortcut, autolinks, entity-escaped spans, JSX wrappers, images/raw HTML/code excluded), `filetypes` bucket/excluded classification and extension vectors (compound/dotfile/trailing-dot/percent-decoded), scope predicate, candidate ordering and budget accounting, robots.txt outcome table and crawl-delay cap, Discovered List assembly and frontmatter serialization, and file-only `settle_level` isolation.

## Out of Scope

- Sitemap (`sitemap.xml`) discovery and links outside the captured Markdown body.
- Registrable-domain scope (`docs.x.dev` and `x.dev` as one site); use `--scope any`.
- Include/exclude URL patterns, per-host page limits, and separate politeness settings for followed pages.
- Rewriting page links to other bundle `index.md` paths (ADR 0002 stays in force for page links; only successful same-bundle attachment links become relative `attachments/...` paths).
- Link Following robots.txt, Link Scope, Page Budget, Capture Entries, or Discovered List entries for linked file Attachments; recursive link discovery inside downloaded files; treating file-only Seed URLs as pages.
- A flag to ignore robots.txt; robots.txt checks for Seed URLs.
- Rechecking robots.txt for redirect hops of a Discovered URL.
- Whole-site mirroring and persistent crawl state across Runs.

## Further Notes

- Vocabulary: Seed URL, Discovered URL, Link Following, Link Depth, Link Scope, Page Budget, and Discovered List are defined in `GLOSSARY.md`.
- The v1 security stance is unchanged and matters more here: Discovered URLs are page-controlled, `--scope any` lets pages direct requests to arbitrary hosts, and linked document downloads (on by default for document extensions) fetch page-controlled links including cross-origin/internal hosts without robots.txt, scope, budget, or page-delay gating. Deployments handling untrusted pages must enforce egress controls outside the tool.
