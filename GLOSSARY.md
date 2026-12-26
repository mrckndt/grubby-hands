# Glossary

Domain vocabulary for `grubby-hands`.

## Bundle

The capture of one normalized HTTP(S) URL: its Markdown document, raw page (HTML, or Markdown when the site serves it), metadata, and saved assets. A bundle represents one URL, not an entire site.

## Owned Bundle

A bundle directory that grubby-hands created for a URL and can recognize as belonging to the same normalized URL.

## Retained Bundle

An owned bundle left untouched after a failed rerun of the same URL. The failure is reported in the run's Capture Report; the bundle's Bundle Metadata continues to describe its last committed capture.

## Bundle Metadata

The persistent per-bundle record (`metadata.json`) of the last committed capture: status (`complete` or `partial`), source and final URLs, fetch and extraction details, artifacts, assets, and warnings. It changes only when a new bundle for that URL is committed.

## Destination

The output directory that holds captured bundles.

## Run

One capture invocation against one destination: its Seed URLs, plus any Discovered URLs that Link Following captures.

## Capture Report

The result of one Run: destination, start and finish timestamps, an optional run-level error, and Capture Entries for the requested URLs. A Capture Report is transient: the library returns it, `--json` prints it, and human output summarizes it. The tool does not persist it.

## Capture Entry

One URL's outcome inside a Capture Report: the requested source URL, the final URL when known, its status (`complete`, `partial`, or `failed`), the referenced bundle when one exists, whether a failed rerun retained the prior bundle, its warning count, its error when failed, its Link Depth, and for a Discovered URL the page that first linked to it.

## Seed URL

A URL the caller explicitly requested for a Run. Seed URLs are always captured, whatever the Page Budget, and are never subject to robots.txt.

## Discovered URL

A URL found as a link in the Markdown body of a page captured during the same Run, and queued for capture by Link Following. A Discovered URL is never an image source, and never comes from content the page's Markdown body omits (navigation the extraction dropped, sitemaps).

## Link Following

The opt-in part of a Run that captures Discovered URLs, breadth-first from the Seed URLs, within the Link Depth, the Link Scope, and the Page Budget. It is not whole-site mirroring.

## Link Depth

How many links separate a page from its Seed URL. Seed URLs are at depth 0; pages linked from them are at depth 1.

## Link Scope

Which Discovered URLs Link Following may capture: `host` (a hostname of any of the Run's Seed URLs, before or after redirects, with any scheme or port; the default) or `any` (every host).

## Page Budget

The maximum number of Discovered URLs one Run attempts to capture, shared by all Seed URLs. Every attempt counts, whether it succeeds or fails; Seed URLs never count.

## Discovered List

The part of a Bundle that names the other pages its Markdown body links to which the same Run captured as `complete` or `partial`, with each page's title, URL, and bundle path. It lists direct links only; an LLM follows further pages through each linked bundle's own Discovered List. It is absent when no such page exists.

## Agent Skill

A portable instructions package, identified by a `SKILL.md` file, that a coding agent can load when a task matches its description. The grubby-hands Agent Skill teaches agents when to capture explicit pages and how to use the resulting bundles.

## Skill Install

A copy of the grubby-hands Agent Skill placed where coding agents discover it: the standard skill directories or a plugin marketplace. A Skill Install is independent of any Bundle produced by later captures.

## Release Archive

One target platform's packaged grubby-hands binary, published with a checksum so the skill and users can install it without compiling. A Release Archive contains the browser-enabled build for its target.

## Error Diagnostics

Bounded, non-secret facts from the final response of a failed Capture Entry, attached to its Entry Error to explain the failure: the response content type, an inspected HTML page title, the matched vendor signal for a bot challenge, or an over-limit Retry-After delay. Raw headers, cookies, and response bodies are not Error Diagnostics.
