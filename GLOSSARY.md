# Glossary

Domain vocabulary for `grubby-hands`.

## Bundle

The capture of one normalized HTTP(S) URL: its Markdown document, raw artifact (`raw.html` for HTML pages, `raw.md` for site-served Markdown, or `raw.<ext>` for a File-only Bundle), metadata, saved content images (`assets/`), and downloaded linked files (`attachments/`). A bundle represents one URL, not an entire site. A bundle is either a page bundle or a File-only Bundle.

## File-only Bundle

A bundle for an explicit, non-excluded Seed URL whose final response is a non-HTML document or file (for example a PDF, ZIP archive, or plain text file). It contains only `index.md` (stub frontmatter and `[raw.<ext>](raw.<ext>)`), `metadata.json` with `extraction.mode: "source_document"` and `fetch.mode: "http"`, and `raw.<ext>`. It contributes no links, is never in a Discovered List or `CapturedIndex`, and is replaced only by another capture of the same normalized URL. Browser-observed non-HTML Seed responses are refetched over plain HTTP to produce a File-only Bundle.

## Owned Bundle

A bundle directory that grubby-hands created for a URL and can recognize as belonging to the same normalized URL. Ownership recognizes metadata schemas 1 through 4 for both page bundles and File-only Bundles, with strict non-symlink path checks; rerunning a URL replaces an owned page bundle with a File-only Bundle or the reverse through the crash-safe swap.

## Retained Bundle

An owned bundle left untouched after a failed rerun of the same URL, including an excluded-executable Seed preflight failure. The failure is reported in the run's Capture Report; the bundle's Bundle Metadata continues to describe its last committed capture.

## Bundle Metadata

The persistent per-bundle record (`metadata.json`) of the last committed capture, currently schema 4: status (`complete` or `partial`), source and final URLs, fetch and extraction details, artifacts, assets, ordered `attachments`, the Discovered List, and warnings. It changes only when a new bundle for that URL is committed. Older binaries treat schema 4 bundles as foreign collisions on rerun.

## Document

A linked file in the default-on Documents bucket: `pdf`, `csv`, `epub`, or `txt`. Documents are downloaded from a captured page's final Markdown into `attachments/` unless `--documents` is disabled with `--no-documents`.

## Risky Document

A linked file in the opt-in Risky Documents bucket (`--risky-documents`): Microsoft Office and macro-capable formats (`doc`, `docx`, `docm`, `xls`, `xlsx`, `xlsm`, `ppt`, `pptx`, `pptm`), OpenDocument formats (`odt`, `ods`, `odp`), and `rtf`.

## Attachment

A downloaded linked file saved in a page bundle's `attachments/` directory from a Markdown link in the page's final body. The Attachments bucket (`--attachments`) covers archives, linked image files, audio/video, and fonts; Documents and Risky Documents are also linked file attachments stored in `attachments/`. An Attachment is never a Discovered URL: it is not checked against robots.txt, Link Scope, or Page Budget, has no Capture Entry, and never appears in a Discovered List. Successful links are rewritten locally; failed downloads leave links remote and mark the bundle `partial`.

## Excluded Executable

A file extension in the never-downloadable executable, installer, and script set (`dmg`, `exe`, `msi`, `pkg`, `appx`, `msix`, `deb`, `rpm`, `apk`, `appimage`, `snap`, `flatpak`, `iso`, `bat`, `cmd`, `com`, `scr`, `ps1`, `psm1`, `sh`, `bash`, `zsh`, `run`, `vbs`, `jar`, `ipa`, `dll`, `so`, `dylib`). Excluded extensions are never downloaded from links even with every file flag enabled, are never selected as pages by Link Following, and fail explicit Seed preflight with `unsupported_media_type` without any request. Executable Content-Type, executable magic, and excluded final redirect URL extension guards apply to every download.

## Destination

The output directory that holds captured bundles.

## Run

One capture invocation against one destination: its Seed URLs, plus any Discovered URLs that Link Following captures.

## Capture Report

The result of one Run: destination, start and finish timestamps, an optional run-level error, entries for the requested URLs, and Link Following skip counts. Capture Report schema stays 3; new codes are additive strings. A Capture Report is transient: the library returns it, `--json` prints it, and human output summarizes it. The tool does not persist it.

## Capture Entry

One URL's outcome inside a Capture Report: the requested source URL, the final URL when known, its status (`complete`, `partial`, or `failed`), the referenced bundle when one exists, whether a failed rerun retained the prior bundle, its warning count, its error when failed, its Link Depth, and for a Discovered URL the page that first linked to it.

## Seed URL

A URL the caller explicitly requested for a Run. Seed URLs are always captured, whatever the Page Budget, and are never subject to robots.txt or Link Following extension skips. An explicit Seed whose URL path has an Excluded Executable extension instead fails preflight with `unsupported_media_type`; a non-excluded Seed whose response is non-HTML becomes a File-only Bundle.

## Discovered URL

A URL found as a link in the Markdown body of a page captured during the same Run, and queued for capture by Link Following. A Discovered URL is never an image source, never a linked Attachment download, and never a File-only Bundle; Discovered URLs serving non-HTML responses fail `unsupported_media_type`. It never comes from content the page's Markdown body omits (navigation the extraction dropped, sitemaps).

## Link Following

The opt-in part of a Run that captures Discovered URLs, breadth-first from the Seed URLs, within the Link Depth, the Link Scope, and the Page Budget. It is not whole-site mirroring. Link Following never selects bucket or Excluded Executable extensions as pages regardless of file flags, and linked file downloads are independent of Link Following.

## Link Depth

How many links separate a page from its Seed URL. Seed URLs are at depth 0; pages linked from them are at depth 1.

## Link Scope

Which Discovered URLs Link Following may capture: `host` (a hostname of any of the Run's Seed URLs, before or after redirects, with any scheme or port; the default) or `any` (every host). A File-only Bundle's final redirect host is added to the Seed host set, but linked file Attachments are downloaded regardless of scope.

## Page Budget

The maximum number of Discovered URLs one Run attempts to capture, shared by all Seed URLs. Every attempt counts, whether it succeeds or fails; Seed URLs, File-only Bundles, and linked file Attachments never count.

## Discovered List

The part of a page Bundle that names the other pages its Markdown body links to which the same Run captured as `complete` or `partial`, with each page's title, URL, and bundle path. It lists direct links only and never names File-only Bundles or Attachments. It is absent when no such page exists; File-only Bundles have no Discovered List.

## Agent Skill

A portable instructions package, identified by a `SKILL.md` file, that a coding agent can load when a task matches its description. The grubby-hands Agent Skill teaches agents when to capture explicit pages and how to use the resulting bundles.

## Skill Install

A copy of the grubby-hands Agent Skill placed where coding agents discover it: the standard skill directories or a plugin marketplace. A Skill Install is independent of any Bundle produced by later captures.

## Release Archive

One target platform's packaged grubby-hands binary, published with a checksum so the skill and users can install it without compiling. A Release Archive contains the browser-enabled build for its target.

## Error Diagnostics

Bounded, non-secret facts from the final response of a failed Capture Entry, attached to its Entry Error to explain the failure: the response content type, an inspected HTML page title, the matched vendor signal for a bot challenge, or an over-limit Retry-After delay. Raw headers, cookies, and response bodies are not Error Diagnostics.
