mod common;

use std::fs;

use common::*;

#[test]
fn complete_http_capture_produces_bundle_and_json_report() {
    let png_bytes = b"\x89PNG\r\n\x1a\nfake-png-content".to_vec();
    let svg_bytes = b"<svg xmlns=\"http://www.w3.org/2000/svg\"><rect/></svg>".to_vec();
    let data_svg_bytes = b"<svg>data</svg>".to_vec();
    let html = r#"<!DOCTYPE html>
<html lang="en">
<head>
  <meta charset="utf-8">
  <title>Docs: "Quoted" #1 - [bracket] true null café</title>
  <meta property="og:site_name" content="Example Docs">
  <meta name="author" content="Ada Lovelace">
  <meta property="article:published_time" content="2026-01-02T03:04:05Z">
</head>
<body>
  <header><nav><a href="/home">Home</a> <a href="/about">About</a></nav></header>
  <div class="cookie-banner">We use cookies to improve your experience.</div>
  <main>
    <article>
      <h1>Compiler Internals</h1>
      <p>This guide explains compiler internals with substantial technical prose so that readability keeps this article as the main content of the page.</p>
      <p>Read the <a href="/docs/next?x=1&amp;utm_source=test#frag">next guide</a> for more details about runtimes, linkers, and packaging.</p>
      <h2>Steps</h2>
      <ul>
        <li>Parse the source
          <ul>
            <li>Build a token stream</li>
            <li>Build an abstract syntax tree</li>
          </ul>
        </li>
        <li>Emit code</li>
      </ul>
      <h2>Matrix</h2>
      <table>
        <thead><tr><th>Stage</th><th>Output</th></tr></thead>
        <tbody><tr><td>Parse</td><td>AST</td></tr><tr><td>Codegen</td><td>IR</td></tr></tbody>
      </table>
      <h2>Example</h2>
      <pre><code class="language-rust">fn main() {
    println!("hello");
}</code></pre>
      <p><img src="/img/diagram.svg" alt="Architecture diagram"></p>
      <p><img src="/img/photo.png" alt="Photo"></p>
      <p><img src="data:image/svg+xml;base64,PHN2Zz5kYXRhPC9zdmc+" alt="Inline data"></p>
    </article>
  </main>
  <aside class="related"><h3>Related links</h3><ul><li><a href="/other">Other</a></li></ul></aside>
  <footer>Copyright 2026 Example Docs. All rights reserved.</footer>
</body>
</html>"#;
    let html_bytes = html.as_bytes().to_vec();
    let png_for_handler = png_bytes.clone();
    let svg_for_handler = svg_bytes.clone();
    let server = Server::new(move |req| match req.path.as_str() {
        "/docs/page" => Response::html(html),
        "/img/diagram.svg" => Response::new(200)
            .with_header("Content-Type", "image/svg+xml")
            .with_body(svg_for_handler.clone()),
        "/img/photo.png" => Response::new(200)
            .with_header("Content-Type", "image/png")
            .with_body(png_for_handler.clone()),
        _ => Response::new(404)
            .with_header("Content-Type", "text/html")
            .with_body(b"<h1>Not found</h1>".to_vec()),
    });
    let dir = TestDir::new("complete-http");
    let dest = dir.join("captures");
    let url = server.url("/docs/page");

    let run = run_cli(
        &[
            "--dir",
            dest.to_str().unwrap(),
            "--json",
            "--delay",
            "10ms",
            &url,
        ],
        dir.path(),
    );
    assert_eq!(
        run.code(),
        0,
        "stdout:\n{}\nstderr:\n{}",
        run.stdout,
        run.stderr
    );
    let report = run.json();
    assert_eq!(report["schema_version"], 1);
    assert_eq!(report["tool_version"], "0.1.0");
    assert_eq!(report["destination"], dest.to_str().unwrap());
    assert!(report["error"].is_null());
    let entries = report["entries"].as_array().unwrap();
    assert_eq!(entries.len(), 1);
    let entry = &entries[0];
    assert_eq!(entry["source_url"], url);
    assert_eq!(entry["final_url"], url);
    assert_eq!(entry["status"], "complete");
    assert_eq!(entry["retained"], false);
    assert_eq!(entry["warnings"], 0);
    assert!(entry["error"].is_null());
    let bundle_name = entry["bundle"].as_str().unwrap().to_string();
    assert!(
        bundle_name.starts_with(&format!("127.0.0.1-{}-page-", server_port(&url))),
        "{bundle_name}"
    );
    assert_eq!(bundle_name.rsplit('-').next().unwrap().len(), 8);

    // The report is transient: no destination-root manifest file is written.
    assert!(!dest.join("grubby-hands-manifest.json").exists());

    // Bundle layout.
    let bundle = dest.join(&bundle_name);
    assert!(bundle.join("index.md").is_file());
    assert!(bundle.join("metadata.json").is_file());
    assert_eq!(
        fs::read(bundle.join("raw.html")).unwrap(),
        html_bytes,
        "raw.html must be byte-exact decompressed HTTP body"
    );
    let metadata = read_json(&bundle.join("metadata.json"));
    assert_eq!(metadata["schema_version"], 1);
    assert_eq!(metadata["tool_version"], "0.1.0");
    assert_eq!(metadata["status"], "complete");
    assert_eq!(metadata["source_url"], url);
    assert_eq!(metadata["final_url"], url);
    assert_eq!(metadata["http_status"], 200);
    let fetched_at = metadata["fetched_at"].as_str().unwrap();
    assert!(
        fetched_at.ends_with('Z') && fetched_at.len() == 20,
        "{fetched_at}"
    );
    assert_eq!(metadata["fetch"]["mode"], "http");
    assert!(metadata["fetch"]["browser"].is_null());
    assert!(metadata["fetch"]["render_reason"].is_null());
    assert_eq!(metadata["extraction"]["mode"], "main");
    assert_eq!(
        metadata["extraction"]["title"],
        "Docs: \"Quoted\" #1 - [bracket] true null café"
    );
    assert_eq!(metadata["extraction"]["byline"], "Ada Lovelace");
    assert_eq!(metadata["extraction"]["site_name"], "Example Docs");
    assert_eq!(
        metadata["extraction"]["published_at"],
        "2026-01-02T03:04:05Z"
    );
    assert_eq!(metadata["artifacts"]["markdown"], "index.md");
    assert_eq!(metadata["artifacts"]["raw_html"], "raw.html");
    assert_eq!(metadata["warnings"], serde_json::json!([]));

    // index.md frontmatter and body.
    let index_text = fs::read_to_string(bundle.join("index.md")).unwrap();
    let parsed = parse_index_md(&index_text);
    assert_eq!(
        parsed.frontmatter.get("title").map(String::as_str),
        Some("Docs: \"Quoted\" #1 - [bracket] true null café")
    );
    assert_eq!(
        parsed.frontmatter.get("source_url").map(String::as_str),
        Some(url.as_str())
    );
    assert_eq!(
        parsed.frontmatter.get("final_url").map(String::as_str),
        Some(url.as_str())
    );
    assert_eq!(
        parsed.frontmatter.get("fetched_at").map(String::as_str),
        Some(fetched_at)
    );
    assert_eq!(
        parsed.frontmatter.get("fetch_mode").map(String::as_str),
        Some("http")
    );
    assert_eq!(
        parsed.frontmatter_order,
        vec![
            "title",
            "source_url",
            "final_url",
            "fetched_at",
            "fetch_mode"
        ]
    );
    let body = parsed.body;
    assert!(body.contains("Compiler Internals"), "{body}");
    assert!(body.contains("Parse the source"), "{body}");
    assert!(body.contains("Build a token stream"), "{body}");
    assert!(body.contains("| Stage"), "{body}");
    assert!(body.contains("fn main()"), "{body}");
    assert!(body.contains("```rust"), "{body}");
    assert!(
        body.contains(&format!(
            "{}/docs/next?x=1&utm_source=test#frag",
            server.base()
        )) || body.contains(&format!(
            "{}/docs/next?x=1\\&utm_source=test#frag",
            server.base()
        )),
        "{body}"
    );
    assert!(!body.contains("We use cookies"), "{body}");
    assert!(!body.contains("Related links"), "{body}");
    assert!(!body.contains("Copyright 2026"), "{body}");
    assert!(
        !body.contains("data:image/svg+xml;base64"),
        "data payload must not leak"
    );
    assert!(!body.contains("PHN2Zz5kYXRhPC9zdmc+"));

    // Assets metadata and files exactly match references in the Markdown body.
    let assets = metadata["assets"].as_array().unwrap();
    assert_eq!(assets.len(), 3, "{assets:?}");
    assert_eq!(assets[0]["url"], server.url("/img/diagram.svg"));
    assert_eq!(assets[0]["media_type"], "image/svg+xml");
    assert_eq!(assets[0]["bytes"], svg_bytes.len() as u64);
    assert_eq!(assets[0]["sha256"], sha256_hex(&svg_bytes));
    assert_eq!(assets[1]["url"], server.url("/img/photo.png"));
    assert_eq!(assets[1]["media_type"], "image/png");
    assert_eq!(assets[1]["bytes"], png_bytes.len() as u64);
    assert_eq!(assets[1]["sha256"], sha256_hex(&png_bytes));
    assert_eq!(assets[2]["media_type"], "image/svg+xml");
    assert_eq!(assets[2]["bytes"], data_svg_bytes.len() as u64);
    assert_eq!(assets[2]["sha256"], sha256_hex(&data_svg_bytes));
    assert!(
        assets[2]["url"]
            .as_str()
            .unwrap()
            .starts_with("data:image/svg+xml;sha256:")
    );
    assert_eq!(
        assets[2]["url"].as_str().unwrap().len(),
        "data:image/svg+xml;sha256:".len() + 16
    );

    let mut asset_files = Vec::new();
    for entry in fs::read_dir(bundle.join("assets")).unwrap() {
        let entry = entry.unwrap();
        asset_files.push(entry.file_name().to_string_lossy().into_owned());
    }
    asset_files.sort();
    let mut expected_files: Vec<String> = assets
        .iter()
        .map(|asset| {
            asset["path"]
                .as_str()
                .unwrap()
                .strip_prefix("assets/")
                .unwrap()
                .to_string()
        })
        .collect();
    expected_files.sort();
    assert_eq!(asset_files, expected_files);

    for asset in assets {
        let rel = asset["path"].as_str().unwrap();
        assert!(rel.starts_with("assets/"));
        let bytes = fs::read(bundle.join(rel)).unwrap();
        assert_eq!(bytes.len() as u64, asset["bytes"].as_u64().unwrap());
        assert_eq!(sha256_hex(&bytes), asset["sha256"].as_str().unwrap());
        assert_eq!(
            body.matches(rel).count(),
            1,
            "{rel} should appear once in body:\n{body}"
        );
    }

    // Request log: honest user agent, one fetch per URL, images through HTTP.
    let logs = server.logs();
    let page_hits: Vec<_> = logs.iter().filter(|l| l.path == "/docs/page").collect();
    assert_eq!(page_hits.len(), 1);
    assert_eq!(
        page_hits[0].user_agent.as_deref(),
        Some(concat!("grubby-hands/", env!("CARGO_PKG_VERSION")))
    );
    assert_eq!(server.count("/img/diagram.svg"), 1);
    assert_eq!(server.count("/img/photo.png"), 1);
}

#[test]
fn human_summary_shows_partial_and_retained_failure_markers() {
    use std::sync::Arc;
    use std::sync::atomic::{AtomicUsize, Ordering};

    let calls = Arc::new(AtomicUsize::new(0));
    let calls_for_server = calls.clone();
    let server = Server::new(move |req| {
        let call = calls_for_server.fetch_add(1, Ordering::SeqCst);
        if call == 0 {
            Response::html(
                "<!DOCTYPE html><html><head><title>Human Page</title></head><body><main><article><h1>Human Page</h1><p>This article has enough readable prose for extraction and one image that will fail to download.</p><img src=\"/missing.png\" alt=\"missing\"><p>Another paragraph with technical detail for the extraction threshold.</p></article></main></body></html>",
            )
        } else {
            match req.path.as_str() {
                "/missing.png" => Response::new(404).without_content_type(),
                _ => Response::new(503).with_header("Content-Type", "text/html"),
            }
        }
    });
    let dir = TestDir::new("human-output");
    let dest = dir.join("dest");
    let url = server.url("/page");

    let run = run_cli(
        &[
            "--dir",
            dest.to_str().unwrap(),
            "--delay",
            "0",
            "--retries",
            "0",
            "--no-render",
            &url,
        ],
        dir.path(),
    );
    assert_eq!(
        run.code(),
        1,
        "stdout:\n{}\nstderr:\n{}",
        run.stdout,
        run.stderr
    );
    assert!(
        run.stderr.is_empty(),
        "per-URL failures are summarized on stdout: {}",
        run.stderr
    );
    assert!(run.stdout.contains("partial"), "{}", run.stdout);
    assert!(run.stdout.contains("warnings: 1"), "{}", run.stdout);
    assert!(!run.stdout.contains("manifest:"), "{}", run.stdout);
    assert!(
        !dest.join("grubby-hands-manifest.json").exists(),
        "no destination-root manifest is written"
    );
    let bundle = fs::read_dir(&dest)
        .unwrap()
        .filter_map(Result::ok)
        .map(|entry| entry.file_name().to_string_lossy().into_owned())
        .find(|name| name.starts_with("127.0.0.1-"))
        .expect("bundle directory");
    assert!(run.stdout.contains(&bundle), "{}", run.stdout);

    let run = run_cli(
        &[
            "--dir",
            dest.to_str().unwrap(),
            "--delay",
            "0",
            "--retries",
            "0",
            "--no-render",
            &url,
        ],
        dir.path(),
    );
    assert_eq!(
        run.code(),
        1,
        "stdout:\n{}\nstderr:\n{}",
        run.stdout,
        run.stderr
    );
    assert!(run.stderr.is_empty());
    assert!(run.stdout.contains("failed (retained)"), "{}", run.stdout);
    assert!(run.stdout.contains(&bundle), "{}", run.stdout);
    assert!(run.stdout.contains("http_status"), "{}", run.stdout);
    assert!(run.stdout.contains("warnings: 1"), "{}", run.stdout);
    assert!(!run.stdout.contains("manifest:"), "{}", run.stdout);
    assert!(!dest.join("grubby-hands-manifest.json").exists());
    let metadata = read_json(&dest.join(&bundle).join("metadata.json"));
    assert_eq!(metadata["status"], "partial");
    assert_eq!(metadata["warnings"].as_array().unwrap().len(), 1);
}

fn server_port(url: &str) -> u16 {
    let after_scheme = url.split("://").nth(1).unwrap();
    let authority = after_scheme.split('/').next().unwrap();
    authority.rsplit(':').next().unwrap().parse().unwrap()
}
