//! Markdown-first content negotiation: pages a site serves as Markdown are kept as
//! source Markdown; HTML responses keep the HTML path.

mod common;

use std::fs;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use common::*;

const SOURCE_MD: &str = r#"---
title: "Source Title"
description: Frontmatter stays in raw.md only
---

# Heading One

Intro with a [relative link](../other/page), an [absolute link](https://example.com/x)
and a [reference link][ref].

![Diagram](images/diagram.png "Diagram title") ![Escaped](images/b\&w.png)

    indented code keeps its spaces

| Padded | Table |
| ------ | ----- |
| a      | b     |

[ref]: /ref/target
"#;

const IMAGE_BYTES: &[u8] = b"\x89PNG\r\n\x1a\npng-bytes-for-diagram";

/// Run the CLI in the default (auto) render mode with an empty browser cache, so any
/// browser attempt would surface as `browser_missing`.
#[test]
fn markdown_response_is_captured_as_source_markdown() {
    let server = Server::new(|req| match req.path.as_str() {
        "/docs/page"
            if req
                .header("accept")
                .is_some_and(|a| a.contains("text/markdown")) =>
        {
            Response::new(200)
                .with_header("Content-Type", "text/markdown; charset=utf-8")
                .with_body(SOURCE_MD.as_bytes().to_vec())
        }
        "/docs/page" => Response::html(article_html("HTML Variant", "")),
        "/docs/images/diagram.png" => Response::new(200)
            .with_header("Content-Type", "image/png")
            .with_body(IMAGE_BYTES.to_vec()),
        "/docs/images/b&w.png" => Response::new(200)
            .with_header("Content-Type", "image/png")
            .with_body(b"\x89PNG\r\n\x1a\nescaped".to_vec()),
        _ => Response::new(404),
    });
    let dir = TestDir::new("markdown-source");
    let dest = dir.join("out");
    let url = server.url("/docs/page");
    let run = run_json(&dir, &dest, &["--retries", "0", &url], true);
    let (code, report) = (run.code(), run.json());
    assert_eq!(code, 0, "{report}");
    let entry = &report["entries"][0];
    assert_eq!(entry["status"], "complete", "{entry}");
    assert_eq!(entry["warnings"], 0, "{entry}");
    assert_eq!(report["schema_version"], 3);

    let bundle = bundle_path(&dest, &report);
    assert_eq!(
        fs::read(bundle.join("raw.md")).unwrap(),
        SOURCE_MD.as_bytes()
    );
    assert!(!bundle.join("raw.html").exists());

    let (_, metadata, parsed) = read_bundle(&bundle);
    assert_eq!(metadata["schema_version"], 4);
    assert_eq!(
        metadata["artifacts"],
        serde_json::json!({"markdown": "index.md", "raw": "raw.md"})
    );
    assert_eq!(metadata["extraction"]["mode"], "source_markdown");
    assert_eq!(metadata["extraction"]["title"], "Source Title");
    assert_eq!(metadata["fetch"]["mode"], "http");
    assert_eq!(metadata["http_status"], 200);
    assert_eq!(parsed.frontmatter["title"], "Source Title");
    assert_eq!(parsed.frontmatter["fetch_mode"], "http");

    let assets = metadata["assets"].as_array().unwrap();
    assert_eq!(assets.len(), 2, "{metadata}");
    let asset_path = assets[0]["path"].as_str().unwrap();
    let escaped_path = assets[1]["path"].as_str().unwrap();
    assert_eq!(
        fs::read(bundle.join(escaped_path)).unwrap(),
        b"\x89PNG\r\n\x1a\nescaped"
    );
    assert_eq!(assets[0]["url"], server.url("/docs/images/diagram.png"));
    assert_eq!(fs::read(bundle.join(asset_path)).unwrap(), IMAGE_BYTES);
    assert_eq!(server.count("/docs/images/diagram.png"), 1);

    let base = server.base();
    let expected_body = format!(
        r#"
# Heading One

Intro with a [relative link]({base}/other/page), an [absolute link](https://example.com/x)
and a [reference link][ref].

![Diagram]({asset_path} "Diagram title") ![Escaped]({escaped_path})

    indented code keeps its spaces

| Padded | Table |
| ------ | ----- |
| a      | b     |

[ref]: {base}/ref/target
"#
    );
    assert_eq!(parsed.body, expected_body);
    assert!(!parsed.body.contains("description:"));
}

#[test]
fn markdown_title_falls_back_to_heading_and_charset_parameter_decodes() {
    // windows-1252 bytes: "Caf\u{e9}" is 0xE9 on the wire.
    let body: Vec<u8> =
        b"Lead paragraph before the title.\n\n# Caf\xe9 Notes\n\nSome text.\n".to_vec();
    let served = body.clone();
    let server = Server::new(move |req| match req.path.as_str() {
        "/notes" => Response::new(200)
            .with_header("Content-Type", "text/x-markdown; charset=windows-1252")
            .with_body(served.clone()),
        _ => Response::new(404),
    });
    let dir = TestDir::new("markdown-charset");
    let dest = dir.join("out");
    let run = run_json(
        &dir,
        &dest,
        &["--retries", "0", &server.url("/notes")],
        true,
    );
    let (code, report) = (run.code(), run.json());
    assert_eq!(code, 0, "{report}");
    let bundle = bundle_path(&dest, &report);
    assert_eq!(fs::read(bundle.join("raw.md")).unwrap(), body);
    let (_, metadata, parsed) = read_bundle(&bundle);
    assert_eq!(metadata["extraction"]["mode"], "source_markdown");
    assert_eq!(metadata["extraction"]["title"], "Caf\u{e9} Notes");
    assert_eq!(parsed.frontmatter["title"], "Caf\u{e9} Notes");
    assert!(parsed.body.contains("# Caf\u{e9} Notes"), "{}", parsed.body);
}

#[test]
fn unusable_markdown_fails_without_rendering() {
    let server = Server::new(|req| match req.path.as_str() {
        "/empty" => Response::new(200)
            .with_header("Content-Type", "text/markdown")
            .with_body(b"---\ntitle: Only frontmatter\n---\n\n![](logo.png)\n".to_vec()),
        _ => Response::new(404),
    });
    let dir = TestDir::new("markdown-unusable");
    let dest = dir.join("out");
    let run = run_json(
        &dir,
        &dest,
        &["--retries", "0", &server.url("/empty")],
        true,
    );
    let (code, report) = (run.code(), run.json());
    assert_eq!(code, 1, "{report}");
    let entry = &report["entries"][0];
    assert_eq!(entry["status"], "failed", "{entry}");
    assert_eq!(entry["error"]["code"], "no_usable_content", "{entry}");
    assert_eq!(server.count("/logo.png"), 0);
}

#[test]
fn server_ignoring_accept_keeps_the_html_path() {
    let server = Server::new(|req| match req.path.as_str() {
        "/page" => Response::html(article_html("HTML Only", "")),
        _ => Response::new(404),
    });
    let dir = TestDir::new("markdown-ignored");
    let dest = dir.join("out");
    let run = run_json(&dir, &dest, &["--retries", "0", &server.url("/page")], true);
    let (code, report) = (run.code(), run.json());
    assert_eq!(code, 0, "{report}");
    let bundle = bundle_path(&dest, &report);
    assert!(bundle.join("raw.html").is_file());
    assert!(!bundle.join("raw.md").exists());
    let (_, metadata, _) = read_bundle(&bundle);
    assert_eq!(metadata["schema_version"], 4);
    assert_eq!(metadata["artifacts"]["raw"], "raw.html");
    assert_eq!(metadata["extraction"]["mode"], "main");
}

#[test]
fn schema_1_bundle_is_owned_and_replaced_on_rerun() {
    let markdown = Arc::new(AtomicBool::new(false));
    let serve_markdown = Arc::clone(&markdown);
    let server = Server::new(move |req| match req.path.as_str() {
        "/page" if serve_markdown.load(Ordering::SeqCst) => Response::new(200)
            .with_header("Content-Type", "text/markdown")
            .with_body(b"# Now Markdown\n\nServed as Markdown on the rerun.\n".to_vec()),
        "/page" => Response::html(article_html("First HTML", "")),
        _ => Response::new(404),
    });
    let dir = TestDir::new("markdown-schema1");
    let dest = dir.join("out");
    let url = server.url("/page");
    let run = run_json(&dir, &dest, &["--retries", "0", &url], true);
    let (code, report) = (run.code(), run.json());
    assert_eq!(code, 0, "{report}");
    let bundle = bundle_path(&dest, &report);

    // Rewrite the bundle's metadata into the schema 1 shape an older version wrote.
    let mut metadata = read_json(&bundle.join("metadata.json"));
    metadata["schema_version"] = serde_json::json!(1);
    metadata["artifacts"] = serde_json::json!({"markdown": "index.md", "raw_html": "raw.html"});
    fs::write(
        bundle.join("metadata.json"),
        serde_json::to_vec_pretty(&metadata).unwrap(),
    )
    .unwrap();

    markdown.store(true, Ordering::SeqCst);
    let run = run_json(&dir, &dest, &["--retries", "0", &url], true);
    let (code, report) = (run.code(), run.json());
    assert_eq!(code, 0, "{report}");
    let entry = &report["entries"][0];
    assert_eq!(entry["status"], "complete", "{entry}");
    assert_eq!(bundle_path(&dest, &report), bundle);
    assert!(bundle.join("raw.md").is_file());
    assert!(!bundle.join("raw.html").exists());
    let (_, metadata, parsed) = read_bundle(&bundle);
    assert_eq!(metadata["schema_version"], 4);
    assert_eq!(metadata["artifacts"]["raw"], "raw.md");
    assert_eq!(parsed.frontmatter["title"], "Now Markdown");
}

#[test]
fn markdown_image_inside_jsx_wrapper_is_downloaded_and_rewritten() {
    const WRAPPED_MD: &str = "# Wrapper\n\n<Frame>\n  ![Simple diagram](images/diagram.svg)\n\n  * A caption line\n</Frame>\n\nRaw HTML stays: <img src=\"/raw.png\" alt=\"Raw\">\n";
    const SVG: &[u8] = b"<svg>diagram</svg>";
    let server = Server::new(|req| match req.path.as_str() {
        "/docs/wrapper" => Response::new(200)
            .with_header("Content-Type", "text/markdown; charset=utf-8")
            .with_body(WRAPPED_MD.as_bytes().to_vec()),
        "/docs/images/diagram.svg" => Response::new(200)
            .with_header("Content-Type", "image/svg+xml")
            .with_body(SVG.to_vec()),
        _ => Response::new(404).without_content_type(),
    });
    let dir = TestDir::new("markdown-jsx-wrapper");
    let dest = dir.join("out");
    let url = server.url("/docs/wrapper");
    let run = run_json(&dir, &dest, &["--retries", "0", &url], false);
    let (code, report) = (run.code(), run.json());
    assert_eq!(code, 0, "{report}");
    let entry = &report["entries"][0];
    assert_eq!(entry["status"], "complete", "{entry}");
    assert_eq!(entry["warnings"], 0, "{entry}");
    let bundle = bundle_path(&dest, &report);
    assert_eq!(
        fs::read(bundle.join("raw.md")).unwrap(),
        WRAPPED_MD.as_bytes()
    );
    let (_, metadata, parsed) = read_bundle(&bundle);
    assert_eq!(metadata["extraction"]["mode"], "source_markdown");
    let assets = metadata["assets"].as_array().unwrap();
    assert_eq!(assets.len(), 1, "{metadata}");
    assert_eq!(assets[0]["url"], server.url("/docs/images/diagram.svg"));
    let asset_path = assets[0]["path"].as_str().unwrap();
    assert_eq!(fs::read(bundle.join(asset_path)).unwrap(), SVG);
    assert_eq!(server.count("/docs/images/diagram.svg"), 1);
    assert!(parsed.body.contains("<Frame>"), "{}", parsed.body);
    assert!(parsed.body.contains("</Frame>"), "{}", parsed.body);
    assert!(
        parsed
            .body
            .contains(&format!("![Simple diagram]({asset_path})")),
        "{}",
        parsed.body
    );
    assert!(
        parsed.body.contains("<img src=\"/raw.png\" alt=\"Raw\">"),
        "{}",
        parsed.body
    );
    assert_eq!(server.count("/raw.png"), 0);
}

#[test]
fn markdown_reference_image_inside_jsx_wrapper_uses_document_definition() {
    const WRAPPED_MD: &str = "# Reference Wrapper\n\n<Frame>\n  ![Diagram][diagram]\n\n  * A caption line\n</Frame>\n\n[diagram]: images/ref.svg\n";
    const SVG: &[u8] = b"<svg>referenced</svg>";
    let server = Server::new(|req| match req.path.as_str() {
        "/docs/wrapper" => Response::new(200)
            .with_header("Content-Type", "text/markdown; charset=utf-8")
            .with_body(WRAPPED_MD.as_bytes().to_vec()),
        "/docs/images/ref.svg" => Response::new(200)
            .with_header("Content-Type", "image/svg+xml")
            .with_body(SVG.to_vec()),
        _ => Response::new(404).without_content_type(),
    });
    let dir = TestDir::new("markdown-jsx-reference");
    let dest = dir.join("out");
    let run = run_json(
        &dir,
        &dest,
        &["--retries", "0", &server.url("/docs/wrapper")],
        false,
    );
    let (code, report) = (run.code(), run.json());
    assert_eq!(code, 0, "{report}");
    let entry = &report["entries"][0];
    assert_eq!(entry["status"], "complete", "{entry}");
    assert_eq!(entry["warnings"], 0, "{entry}");
    let bundle = bundle_path(&dest, &report);
    assert_eq!(
        fs::read(bundle.join("raw.md")).unwrap(),
        WRAPPED_MD.as_bytes()
    );
    let (_, metadata, parsed) = read_bundle(&bundle);
    let assets = metadata["assets"].as_array().unwrap();
    assert_eq!(assets.len(), 1, "{metadata}");
    assert_eq!(assets[0]["url"], server.url("/docs/images/ref.svg"));
    let asset_path = assets[0]["path"].as_str().unwrap();
    assert_eq!(fs::read(bundle.join(asset_path)).unwrap(), SVG);
    assert!(
        parsed.body.contains(&format!("[diagram]: {asset_path}")),
        "{}",
        parsed.body
    );
    assert_eq!(server.count("/docs/images/ref.svg"), 1);
}
