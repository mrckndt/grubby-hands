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

One capture invocation for a set of requested URLs against one destination.

## Capture Report

The result of one Run: destination, start and finish timestamps, an optional run-level error, and Capture Entries for the requested URLs. A Capture Report is transient: the library returns it, `--json` prints it, and human output summarizes it. The tool does not persist it.

## Capture Entry

One URL's outcome inside a Capture Report: the requested source URL, the final URL when known, its status (`complete`, `partial`, or `failed`), the referenced bundle when one exists, whether a failed rerun retained the prior bundle, its warning count, and its error when failed.

## Agent Skill

A portable instructions package, identified by a `SKILL.md` file, that a coding agent can load when a task matches its description. The grubby-hands Agent Skill teaches agents when to capture explicit pages and how to use the resulting bundles.

## Skill Install

A copy of the grubby-hands Agent Skill placed where coding agents discover it: the standard skill directories or a plugin marketplace. A Skill Install is independent of any Bundle produced by later captures.

## Release Archive

One target platform's packaged grubby-hands binary, published with a checksum so the skill and users can install it without compiling. A Release Archive contains the browser-enabled build for its target.
