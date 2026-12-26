# Link Following

> **TL;DR:** v1 captures only the URLs the caller names, so an LLM reading an article cannot reach the captured pages it links to without searching the destination. Add opt-in Link Following (`--depth`, `--max-pages`, `--scope`): breadth-first capture of links in the captured Markdown body, bounded by a Page Budget, respecting robots.txt, with a Discovered List in every committed bundle. The main trade-off is a deferred commit: a Link Following Run holds its bundles in staging until it finishes, so lists are accurate but an interrupted Run commits nothing.
> **Door:** One-way for the public contracts (Capture Report schema 2, `metadata.json` schema 3, `discovered` frontmatter, seed-only exit codes); two-way for traversal internals behind the `follow` and `robots` seams.
> **Task:** `link-following` on `link-following`
> **Source spec:** `docs/specs/link-following.md` (with `DESIGN.md` section 4.9 and `docs/adr/0002-deferred-commit-for-link-following.md`)

## Goals

- G1: Depth 0 stays v1 behavior: no extra requests, no robots.txt fetch, immediate commits; only the versioned schema additions change.
- G2: `--depth N` captures Discovered URLs taken only from the captured Markdown body, breadth-first, level by level, in document order, deterministically.
- G3: The Page Budget (`--max-pages`, default 15) bounds Discovered URL attempts per Run; Seed URLs are always captured and never counted.
- G4: Link Scope `host` (default) limits Discovered URLs to the Seed URLs' hostnames; `any` follows every host.
- G5: Discovered URLs respect robots.txt for the `grubby-hands` token, including `Crawl-delay`; Seed URLs stay exempt.
- G6: Every bundle committed by a Link Following Run carries an accurate Discovered List in `index.md` frontmatter and `metadata.json`.
- G7: The Capture Report shows each entry's Link Depth and discovering page, and how many in-scope links were not followed and why.
- G8: Exit codes reflect Seed URLs only.
- G9: Prior bundles are never damaged: an interrupted or failed Link Following Run leaves them untouched, and leftovers are recovered.
- G10: CLI, library, and Agent Skill expose the feature consistently; invalid combinations fail before any network work.

## Behavior, States & Edge Cases

Run flow with `--depth N` ≥ 1:

```text
 preflight (flags, URLs, lock, orphan recovery, seed collisions)
   |
   v
 level 0: capture seeds --> stage usable bundles (failed: finalize entry)
   |
   v
 level k+1 selection (k < N):
   candidates = links of staged level-k pages, in run order then body order
   for each: skip seen | drop out-of-scope | robots.txt check (fetch per origin once)
             | budget left? -> select (budget-1) : count as budget
   |
   v
 capture selected concurrently --> stage | fail | discard final-URL duplicate
   |
   +--> more levels and budget? loop
   |
   v
 compute Discovered Lists -> rewrite staged index.md + metadata.json
   |
   v
 commit in run order (revalidate + crash-safe swap) -> finalize entries -> report
```

| State / Case | Trigger / Condition | Expected Behavior |
|---|---|---|
| Default run | No `--depth` | v1 pipeline; report entries `depth: 0`, `discovered_from: null`; `links_not_followed` zeros; metadata `discovered: []`; no frontmatter `discovered` |
| Flag misuse | `--max-pages` or `--scope` at depth 0; `--max-pages 0`; bad `--scope` | Exit 2, no requests, no JSON |
| Library budget 0 | `with_max_pages(0)` | `CaptureError::Config(InvalidInput)` before network work |
| Library inert settings | Budget or scope set at depth 0 | Ignored; v1 behavior |
| Link in navigation | Default extraction drops nav | Not followed |
| `--full` | Nav kept in body | Nav links followed |
| Site-served Markdown | `source_markdown` page | Its inline, reference, and autolinks are candidates; raw HTML `<a>` ignored |
| Image destination | `![..](x)` | Never a link |
| Self-link / fragment | `#section`, same normalized URL | Ignored |
| Query variant | `?page=2` | Distinct Discovered URL |
| Non-page extension | `.pdf`, `.zip`, image, media, font path | Dropped before request; counted nowhere |
| Non-HTTP(S) or credentialed link | `mailto:`, `user@host` | Dropped |
| Already seen | Link to a seed, queued, or captured URL | Not queued again; still listed in Discovered Lists if captured |
| Out of scope (`host`) | Other hostname | Dropped, not counted |
| Seed redirects across hosts | `http://x.dev` -> `https://www.x.dev` | Both hostnames in scope |
| Discovered URL redirects out of scope | Final host outside scope | Captured; its links not followed; its own list still written |
| Final-URL duplicate | Final URL equals an earlier page's final URL | Staging discarded; no entry; budget consumed; links resolve to earlier bundle |
| Budget exhausted | No budget left | Remaining in-scope candidates of this and later levels counted as `budget`, not fetched |
| Max depth reached | Page at depth N | Contributes no candidates; links beyond depth not counted |
| robots.txt 2xx | Rules parsed | Allowed/disallowed per `grubby-hands` token |
| robots.txt 4xx (not 429) | 404, 410, 403 ... | Allow all for origin |
| robots.txt 429 / 5xx / transport / bound or redirect failure | After v1 retries | Disallow origin for Run |
| `Crawl-delay` ≤ 30s | Present | Spacing before discovered page requests to that host = max(`--delay`, crawl delay) |
| `Crawl-delay` > 30s | Present | Origin disallowed for Run |
| Disallowed by robots | Any reason above | No entry, no budget, counted as `robots` |
| Seed on disallowed path | Seed URL | Captured (seeds exempt) |
| Discovered URL fails | Any per-URL error | `failed` entry finalized; budget consumed; prior bundle retained; never in Discovered Lists; exit code unaffected |
| Discovered preflight collision | Foreign directory at target | `collision` entry, no request, budget consumed |
| Commit failure at end | Revalidation `collision` or `bundle_assembly_failed` | Entry `failed`; another bundle's list may point at it (documented) |
| Run-level error mid-follow | Destination or internal failure | Staged bundles removed best-effort; prior bundles untouched; report holds finalized entries only |
| Crash / kill mid-follow | Process dies | Staging leftovers removed by next Run's orphan recovery |
| Seed `partial`/`failed` | Any seed | Exit 1 |
| Only discovered failures | Seeds `complete` | Exit 0 |
| Rerun of old bundle | Schema 1, 2, or 3 metadata | Owned; replaced on rerun |

## Design & Key Decisions

| Area / Decision | Choice | Why (Trade-off) |
|---|---|---|
| Opt-in | `--depth` default 0 | Zero behavior change for existing users; no robots fetch at depth 0 |
| Link source | Final Markdown body only | What is captured is what is followed; no second extractor; `--full` follows nav by user choice |
| Traversal | Level-synchronous breadth-first | Deterministic selection independent of fetch timing; nearest pages win the budget; slight loss of cross-level parallelism |
| Budget | Shared per Run, counts every selected Discovered URL | Bounds network work, not only successes; seeds never dropped |
| Scope | `host` (any Seed URL's source or final hostname, port and scheme ignored) or `any` | Matches the "blog links to another site" case without a public-suffix dependency |
| robots.txt | Discovered URLs only; per-origin lazy cache; RFC 9309 outcome table; no override | v1 already exempts explicit URLs; following page-controlled links needs site consent |
| Parser | `texting_robots` behind the `robots` module | Handles `Crawl-delay`, simple API, widely used; unmaintained since 2023, so isolated for replacement |
| Discovered List | Frontmatter (`title`, `url`, `path`) and metadata (`url`, `title`, `bundle`) | Hash-suffixed bundle names are not computable by an LLM; titles let it choose what to open |
| List contents | Direct links captured `complete`/`partial` in this Run, first-appearance order | Accurate and composable: deeper pages reached through each bundle's own list |
| Commit timing | Deferred until Link Following finishes (ADR 0002) | Each bundle written once with an accurate list; interrupted Run commits nothing |
| Body links | Stay remote absolute | Bundles remain independent; the list carries local paths |
| Exit code | Seeds only | Broken links on third-party sites do not fail the user's run |
| Schemas | Report 2, metadata 3; ownership accepts 1 to 3 | Versioned contract change, existing bundles stay replaceable |
| Politeness knobs | Existing `--delay`, `--concurrency`, `--timeout`, `--retries` | One set of controls; no new per-follow settings |
| Final-URL duplicates | No entry, no bundle, budget consumed; links resolve to the earlier bundle | Rare; result on disk is correct; avoids a report field for it, at the cost of an attempt invisible in entries |
| Scope across seeds | Any Seed URL's hostname, not only the lineage seed's | Simpler and deterministic; a user passing both seeds wants both sites |
| Commit failure vs lists | Lists computed before commits; a rare commit failure can leave a dangling entry | Keeps each bundle written once (ADR 0002); recomputing would rewrite committed bundles |

Contract details:

- CLI: `--depth <N>` (u32, default 0), `--max-pages <N>` (u32 ≥ 1, default 15, requires depth ≥ 1), `--scope <host|any>` (default `host`, requires depth ≥ 1).
- Library: `CaptureConfig::with_depth(u32)`, `with_max_pages(u32)`, `with_scope(LinkScope)`; `LinkScope { Host, Any }`; `DEFAULT_DEPTH`, `DEFAULT_MAX_PAGES`, `DEFAULT_SCOPE`. `CaptureEntry` gains `depth: u32`, `discovered_from: Option<String>`; `CaptureReport` gains `links_not_followed: LinksNotFollowed { robots: u32, budget: u32 }`.
- Report: entries are seeds in request order, then discovered entries in selection order. A discovered entry's `source_url` is the normalized link target; `discovered_from` is the `source_url` of the first page that linked to it.
- Frontmatter `discovered`: list of maps, every scalar double-quoted, `title` omitted when none, `path` = `../<bundle>/index.md`; field omitted when empty or at depth 0.
- Metadata `discovered`: array of `{url, title|null, bundle}`, `[]` when nothing qualifies.
- Module responsibilities: `markdown` extracts links and renders the list; `follow` is pure policy (extension filter, scope, frontier ordering, budget and not-followed accounting, duplicate resolution, list assembly); `robots` owns the cache, fetch, outcome table, and the parser crate; `bundle` gains hold-then-commit; the pipeline drives levels; the scheduler takes a per-host spacing override for discovered page requests.

## Build Sequence

1. **Contracts at depth 0:** CLI flags and validation, library builders and constants, `LinkScope`, report schema 2 fields with depth-0 values, metadata schema 3 with empty `discovered`, ownership of schemas 1 to 3, seed-only exit-code mapping. Existing suites pass with updated schema expectations.
2. **Pure follow policy:** Markdown link extraction, non-page extension filter, scope predicate, frontier ordering, budget and not-followed accounting, duplicate resolution, Discovered List assembly and frontmatter rendering. Unit-tested without I/O.
3. **Traversal and deferred commit:** level-synchronous loop in the pipeline, collision preflight for selected URLs, staged hold, list rewrite in staging, commit in run order, run-level error cleanup, final-URL duplicate discard. CLI acceptance tests without robots.txt fixtures.
4. **robots.txt:** add `texting_robots` (verify `cargo deny check` and lockfile), per-origin cache through the scheduler, outcome table, `Crawl-delay` spacing override and 30s cap. Slices 3 and 4 merge together; Discovered URLs must never ship without robots.txt.
5. **Surface and docs:** human output (seeds, discovered with depth, not-followed line), library seam tests, `SKILL.md` guidance, README and INSTALL updates, full quality gates in both feature builds.

## Test Seams

- **CLI process seam (primary):** compiled binary against the loopback fixture server; asserts destination tree, frontmatter, metadata, `--json` report, request logs (order, counts, spacing), and exit codes. Prior art: the integration tests under `tests/` built on the shared fixture server and `RequestLog` (scheduler spacing, cross-host redirect, retention, and collision tests). Catches nearly all contract behavior; misses fine-grained policy permutations, which are cheaper as unit tests.
- **Library public API seam:** builders, `LinkScope`, config errors, and report fields in default and HTTP-only builds. Prior art: the existing library tests. Catches API shape and parity with CLI; misses CLI-only usage rules.
- **Unit tests inside `markdown`, `follow`, `robots`:** link extraction variants, extension list, scope, ordering and budget tables, robots outcome table and crawl-delay cap, list serialization. Prior art: in-module tests in `markdown` and `bundle`. Fast feedback; never substitutes for acceptance coverage.
- **Cross-host fixtures:** Link Scope ignores ports, so `host` vs `any` and the cross-host seed redirect (C14, C15) use `localhost` and `127.0.0.1` as two hostnames. The fixture server also binds `::1` so `localhost` reaches it whichever address resolves first. Test-only change; no public DNS override. Misses real DNS and public hosts, which stay out of the hermetic suite.

## Rules and Scaling Limits

- Seed URLs are always captured, never budgeted, never robots-checked.
- No Discovered URL is fetched before its origin's robots.txt outcome is known and allows it.
- All requests, including robots.txt, go through the shared scheduler; per-host gate stays capacity one; `--concurrency` unchanged.
- Level k+1 selection starts only after every level-k capture is staged or failed.
- A bundle is written to its target path once per Run, via the v1 crash-safe swap; the Discovered List changes only at that commit.
- Staging holds at most seeds plus the Page Budget of bundles; robots.txt cache lives for one Run only.
- Destination lock is held for the whole Run, as in v1.

## Checks

- [ ] C1 (G1) Run without `--depth` -> request log identical to v1 (no `/robots.txt`), report entries `depth: 0` and `discovered_from: null`, `links_not_followed` zeros, metadata schema 3 with `discovered: []`, no frontmatter `discovered`.
- [ ] C2 (G1) Existing schema 1 and 2 bundles -> owned and replaced on rerun; schema 3 bundles likewise.
- [ ] C3 (G10) `--max-pages 5` or `--scope any` without `--depth`, `--max-pages 0`, `--scope bogus` -> exit 2, zero requests, no JSON.
- [ ] C4 (G10) Library `with_max_pages(0)` -> `CaptureError::Config(InvalidInput)`, zero requests, no destination side effects.
- [ ] C5 (G2) `--depth 1` on a page with main-content and nav links -> only main-content targets captured; with `--full` nav targets captured too.
- [ ] C6 (G2) Image destinations, raw HTML `<a>` in a Markdown source, `mailto:`, credentialed links, self-links, fragment variants -> never requested.
- [ ] C7 (G2) Query variants -> separate entries and bundles.
- [ ] C8 (G2) `.pdf`, `.zip`, image, media, font links -> never requested and not counted in `links_not_followed`.
- [ ] C9 (G2) `--depth 2` -> depth-2 requests start only after all depth-1 captures finish; selection follows run order then body order; repeated runs select the same set.
- [ ] C10 (G2) Link to an already seen URL -> fetched once.
- [ ] C11 (G3) Seeds plus budget 2 with 5 in-scope candidates -> all seeds captured, exactly 2 discovered attempts, `links_not_followed.budget` 3.
- [ ] C12 (G3) Failed discovered fetch and preflight collision -> each consumes budget.
- [ ] C13 (G3) Budget shared across two seeds -> total discovered attempts ≤ budget.
- [ ] C14 (G4) `host` scope -> other-host links dropped; `any` -> followed.
- [ ] C15 (G4) Seed redirecting to another hostname -> links on the final host are in scope.
- [ ] C16 (G4) Discovered URL redirecting out of scope -> captured, its links not requested, its own list written.
- [ ] C17 (G5) robots.txt disallow for `grubby-hands` -> URL not requested, no entry, `links_not_followed.robots` incremented, no budget consumed.
- [ ] C18 (G5) robots.txt 404 -> all allowed; 503 after retries, 429, or transport failure -> origin disallowed.
- [ ] C19 (G5) robots.txt fetched once per origin per Run, through the scheduler with page spacing.
- [ ] C20 (G5) `Crawl-delay: 2` with `--delay 100ms` -> discovered page requests to that host ≥ 2s apart; `Crawl-delay: 60` -> origin disallowed.
- [ ] C21 (G5) Seed on a robots-disallowed path -> captured, no robots.txt fetch needed for it.
- [ ] C22 (G6) Committed bundles' frontmatter `discovered` parses back; every `path` resolves to an existing `index.md`; titles and URLs match linked bundles; order is first appearance.
- [ ] C23 (G6) Links to seeds and to pages first found via another parent -> listed; failed targets and retained bundles -> not listed; self -> not listed.
- [ ] C24 (G6) Two links whose targets share a final URL -> one bundle, no entry for the duplicate, both links resolve to the earlier bundle in the list.
- [ ] C25 (G6) Metadata `discovered` matches frontmatter (`bundle` vs `path`), `title` null when none.
- [ ] C26 (G7) Report entries ordered seeds then discovered by selection; `depth` and `discovered_from` correct for depth 1 and 2.
- [ ] C27 (G8) Seeds `complete`, a discovered page `failed` -> exit 0; a seed `partial` or `failed` -> exit 1.
- [ ] C28 (G9) Run-level failure during following -> prior bundles byte-for-byte untouched, no new bundle directories, report has only finalized entries.
- [ ] C29 (G9) Seeded `.grubby-hands.staging.*` from an interrupted follow Run -> removed at the next Run.
- [ ] C30 (G9) Discovered page failure with a prior owned bundle -> prior bundle retained, `retained: true`.
- [ ] C31 (G10) Library `with_depth`/`with_max_pages`/`with_scope` -> report and bundles match CLI `--json` for the same fixtures in default and HTTP-only builds.
- [ ] C32 (G10) Human output lists seeds, then discovered entries with depth, then a not-followed line only when non-zero.
- [ ] C33 (G10) `SKILL.md` no longer forbids crawling, recommends `--depth 1` for page-plus-references, and tells agents to follow `discovered`.
- [ ] C34 (G5) `texting_robots` passes `cargo deny check`; all quality gates pass in both feature builds.

## Out of Scope

- `sitemap.xml` and links outside the captured Markdown body.
- Registrable-domain scope; include/exclude patterns; per-host page limits; separate politeness settings for followed pages.
- Rewriting body links to local bundle paths.
- Ignoring robots.txt; robots.txt for Seed URLs; rechecking robots.txt on redirect hops.
- Whole-site mirroring; persistent crawl state across Runs.

