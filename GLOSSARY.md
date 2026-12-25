# Glossary

Domain vocabulary for `grubby-hands`.

## Bundle

The capture of one normalized HTTP(S) URL: its Markdown document, raw HTML, metadata, and saved assets. A bundle represents one URL, not an entire site.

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
