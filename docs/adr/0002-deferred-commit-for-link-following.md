# Deferred bundle commit during Link Following

During Link Following (`--depth` of 1 or more), every bundle of the Run stays in its staging directory until Link Following finishes. Only then is each bundle's Discovered List written into its `index.md` frontmatter and `metadata.json`, and each bundle is committed with the existing single atomic swap. Runs with `--depth 0` commit each bundle as soon as it is assembled, exactly as in v1.

A Discovered List names only pages the same Run captured as `complete` or `partial`. A parent page is assembled before its linked pages are fetched, so its list cannot be known at that point; deferring the commit keeps the v1 invariant that a bundle is written once and Bundle Metadata changes only when a new bundle is committed.

## Considered Options

- **Commit immediately, then re-commit parents at the end:** rejected. Every parent is written twice, and an interrupted Run leaves committed parents without their Discovered List, so the persisted bundle would silently understate what the Run captured.
- **Back-references only (`discovered_from` in each child):** rejected. Children are committed after parents, so no deferral is needed, but an LLM reading the parent cannot find its children without searching the destination, which is the problem the Discovered List exists to solve.
- **Rewriting body links to local bundle paths:** rejected. It has the same timing problem and couples bundles' Markdown bodies to each other; links in `index.md` stay remote absolute URLs.
- **List queued rather than captured pages at parent commit (bundle names are deterministic):** rejected. Paths for pages that later fail would dangle.

## Consequences

- An interrupted or crashed Link Following Run commits none of its bundles. Prior owned bundles stay untouched. Leftover `.grubby-hands.staging.*` directories are removed best-effort on a run-level error and otherwise by orphan recovery at the next Run in that destination.
- Staging holds up to the Page Budget plus the Seed URLs' bundles on disk until the Run ends.
- A Discovered List reflects one Run. Later reruns or deletions of linked bundles can leave it stale; it is never updated outside a commit of its own bundle.
