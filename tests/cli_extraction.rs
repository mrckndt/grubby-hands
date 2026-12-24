mod common;

use std::fs;

use common::*;

fn read_bundle_index(
    dest: &std::path::Path,
    report: &serde_json::Value,
) -> (String, serde_json::Value, ParsedMarkdown) {
    let bundle = dest.join(report["entries"][0]["bundle"].as_str().unwrap());
    let metadata = read_json(&bundle.join("metadata.json"));
    let index_text = fs::read_to_string(bundle.join("index.md")).unwrap();
    let parsed = parse_index_md(&index_text);
    (index_text, metadata, parsed)
}

#[test]
fn full_mode_keeps_body_ui_but_strips_non_content_and_inline_hidden() {
    let html = r#"<!DOCTYPE html><html><head><meta charset="utf-8"><title>Full Capture</title></head><body>
      <header><nav>Site navigation chrome marker</nav></header>
      <div class="cookie-banner">Cookie banner marker in full mode</div>
      <main><article>
        <h1>Kept Heading</h1>
        <p>Visible paragraph mention with a <a href="/docs/next?x=1&amp;utm_source=keep#top">relative link</a>.</p>
        <p aria-hidden="true">Aria hidden only should stay</p>
        <div class="css-hidden-by-external-stylesheet">External CSS hidden should stay</div>
        <p hidden>Hidden attribute element</p>
        <p style="display: none">Inline display none element</p>
        <p style="visibility:hidden !important">Inline visibility hidden element</p>
        <script>var hiddenScriptMarker = "SCRIPT_MARKER";</script>
        <style>.hiddenByStyle { color: red }</style>
        <noscript>Noscript marker text</noscript>
        <template><p>Template marker text</p></template>
      </article></main>
      <aside>Sidebar chrome marker</aside>
      <footer>Footer chrome marker</footer>
    </body></html>"#;
    let server = Server::new(move |_| Response::html(html));
    let dir = TestDir::new("full-mode");
    let dest = dir.join("dest");
    let url = server.url("/full");
    let run = run_cli(
        &[
            "--dir",
            dest.to_str().unwrap(),
            "--full",
            "--json",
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
        0,
        "stdout:\n{}\nstderr:\n{}",
        run.stdout,
        run.stderr
    );
    let report = run.json();
    assert_eq!(report["entries"][0]["status"], "complete");
    let (_, metadata, parsed) = read_bundle_index(&dest, &report);
    assert_eq!(metadata["extraction"]["mode"], "full");
    assert_eq!(metadata["extraction"]["title"], "Full Capture");
    let body = &parsed.body;
    assert!(body.contains("Kept Heading"), "{body}");
    assert!(body.contains("Visible paragraph mention"), "{body}");
    assert!(body.contains("Aria hidden only should stay"), "{body}");
    assert!(body.contains("External CSS hidden should stay"), "{body}");
    assert!(body.contains("Site navigation chrome marker"), "{body}");
    assert!(body.contains("Cookie banner marker in full mode"), "{body}");
    assert!(body.contains("Sidebar chrome marker"), "{body}");
    assert!(body.contains("Footer chrome marker"), "{body}");
    assert!(
        body.contains(&format!(
            "{}/docs/next?x=1&utm_source=keep#top",
            server.base()
        )) || body.contains(&format!(
            "{}/docs/next?x=1\\&utm_source=keep#top",
            server.base()
        )),
        "{body}"
    );
    for forbidden in [
        "Hidden attribute element",
        "Inline display none element",
        "Inline visibility hidden element",
        "SCRIPT_MARKER",
        "hiddenByStyle",
        "Noscript marker text",
        "Template marker text",
    ] {
        assert!(
            !body.contains(forbidden),
            "full body should not contain {forbidden:?}:\n{body}"
        );
    }
    assert!(metadata["warnings"].as_array().unwrap().is_empty());
    // Full mode converts the whole body, so no extraction fallback warning.
    assert!(parsed.frontmatter.get("title").map(String::as_str) == Some("Full Capture"));
}

#[test]
fn main_extraction_drops_boilerplate_and_thin_content_falls_back() {
    let footer_html = r#"<!DOCTYPE html><html><head><title>Thin Footer Page</title></head><body>
      <footer>This footer sentence is the only content readability discards as boilerplate, so fallback is required.</footer>
      <div hidden>Hidden inline boilerplate text</div>
    </body></html>"#;
    let server = Server::new(move |req| match req.path.as_str() {
        "/thin" => Response::html(footer_html),
        "/boiler" => Response::html(
            r#"<!DOCTYPE html><html><head><title>Boilerplate Page</title></head><body>
              <header><nav><a href="/home">Home</a> <a href="/about">About</a></nav></header>
              <div class="cookie-consent">We use cookies on this site.</div>
              <div class="sidebar"><h3>Sidebar</h3><p>Sidebar promotional text</p></div>
              <main><article>
                <h1>Main Article</h1>
                <p>This is the real article paragraph with enough technical prose that readability keeps this article as the main content of the document for capture.</p>
                <div class="related-links"><h3>Related links</h3><a href="/other">Other page</a></div>
                <p>Second paragraph with more detail about the topic and additional words for reliable extraction.</p>
              </article></main>
              <aside><h3>Aside rail</h3><p>Aside text</p></aside>
              <footer>Footer copyright notice</footer>
            </body></html>"#,
        ),
        _ => Response::new(404).without_content_type(),
    });
    let dir = TestDir::new("extraction-main");

    // Thin content triggers whole-body fallback with an extraction_fallback warning and stays complete.
    let dest = dir.join("thin");
    let run = run_cli(
        &[
            "--dir",
            dest.to_str().unwrap(),
            "--json",
            "--delay",
            "0",
            "--retries",
            "0",
            "--no-render",
            &server.url("/thin"),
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
    assert_eq!(report["entries"][0]["status"], "complete");
    assert_eq!(report["entries"][0]["warnings"], 1);
    let (_, metadata, parsed) = read_bundle_index(&dest, &report);
    assert_eq!(metadata["extraction"]["mode"], "fallback_full");
    assert_eq!(metadata["extraction"]["title"], "Thin Footer Page");
    assert_eq!(metadata["warnings"].as_array().unwrap().len(), 1);
    assert_eq!(metadata["warnings"][0]["code"], "extraction_fallback");
    assert!(metadata["warnings"][0].get("url").is_none());
    assert!(
        parsed.body.contains("fallback is required"),
        "{}",
        parsed.body
    );
    assert!(!parsed.body.contains("Hidden inline boilerplate text"));
    assert_eq!(metadata["status"], "complete");

    // Boilerplate is dropped from main content.
    let dest = dir.join("boiler");
    let run = run_cli(
        &[
            "--dir",
            dest.to_str().unwrap(),
            "--json",
            "--delay",
            "0",
            "--retries",
            "0",
            "--no-render",
            &server.url("/boiler"),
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
    let (_, metadata, parsed) = read_bundle_index(&dest, &report);
    assert_eq!(metadata["extraction"]["mode"], "main");
    assert!(
        parsed.body.contains("Main Article") || parsed.body.contains("real article paragraph"),
        "{}",
        parsed.body
    );
    assert!(parsed.body.contains("Second paragraph"), "{}", parsed.body);
    for forbidden in [
        "We use cookies",
        "Sidebar promotional text",
        "Related links",
        "Aside text",
        "Footer copyright notice",
    ] {
        assert!(
            !parsed.body.contains(forbidden),
            "{forbidden:?} leaked into:\n{}",
            parsed.body
        );
    }
}

#[test]
fn unusable_non_shell_pages_fail_with_no_usable_content_and_fetch_no_images() {
    let server = Server::new(|req| match req.path.as_str() {
        "/empty" => Response::html(
            "<!DOCTYPE html><html><head><title>Empty</title></head><body>   <div> </div></body></html>",
        ),
        "/imageonly" => Response::html(
            "<!DOCTYPE html><html><head><title>Image</title></head><body><img src=\"/should-not-fetch.png\" alt=\"alt text alone\"></body></html>",
        ),
        "/imageonlybrackets" => Response::html(
            "<!DOCTYPE html><html><head><title>Image</title></head><body><img src=\"/should-not-fetch.png\" alt=\"diagram [v2]\"></body></html>",
        ),
        "/linkedimage" => Response::html(
            "<!DOCTYPE html><html><head><title>Linked Image</title></head><body><p><a href=\"/target\"><img src=\"/should-not-fetch.png\" alt=\"Linked image only\"></a></p></body></html>",
        ),
        "/emptylink" => Response::html(
            "<!DOCTYPE html><html><head><title>Empty Link</title></head><body><p><a href=\"/target\"></a></p></body></html>",
        ),
        "/should-not-fetch.png" => Response::new(200)
            .with_header("Content-Type", "image/png")
            .with_body(vec![1, 2, 3]),
        _ => Response::new(404).without_content_type(),
    });
    let dir = TestDir::new("unusable");
    for path in [
        "/empty",
        "/imageonly",
        "/imageonlybrackets",
        "/linkedimage",
        "/emptylink",
    ] {
        let dest = dir.join(path.trim_start_matches('/'));
        let run = run_cli(
            &[
                "--dir",
                dest.to_str().unwrap(),
                "--json",
                "--delay",
                "0",
                "--retries",
                "0",
                "--no-render",
                &server.url(path),
            ],
            dir.path(),
        );
        assert_eq!(run.code(), 1, "path {path}");
        let report = run.json();
        let entry = &report["entries"][0];
        assert_eq!(entry["status"], "failed");
        assert_eq!(
            entry["error"]["code"], "no_usable_content",
            "path {path}: {entry}"
        );
        assert_eq!(entry["bundle"], serde_json::Value::Null);
        assert_eq!(entry["retained"], false);
        assert_eq!(entry["warnings"], 0);
        assert_eq!(server.count("/should-not-fetch.png"), 0);
        let bundle_dirs: Vec<_> = fs::read_dir(&dest)
            .unwrap()
            .filter_map(Result::ok)
            .filter(|e| e.file_name().to_string_lossy().starts_with("127.0.0.1-"))
            .collect();
        assert!(bundle_dirs.is_empty(), "no bundle directory for {path}");
    }
}

#[test]
fn render_disabled_shell_policy_is_explicit() {
    let usable = shell_usable_html();
    let unusable = shell_unusable_html();
    let shell_linked_image = "<!DOCTYPE html><html><head><title>Shell Linked Image</title></head><body>\
        <div id=\"root\"></div><script src=\"/app.js\"></script>\
        <p><a href=\"/target\"><img src=\"/should-not-fetch.png\" alt=\"Linked image only\"></a></p>\
        </body></html>";
    let server = Server::new(move |req| match req.path.as_str() {
        "/shell-usable" => Response::html(usable.clone()),
        "/shell-unusable" => Response::html(unusable.clone()),
        "/shell-linkedimage" => Response::html(shell_linked_image),
        "/app.js" => Response::new(200)
            .with_header("Content-Type", "application/javascript")
            .with_body(b"console.log('never fetched')".to_vec()),
        _ => Response::new(404).without_content_type(),
    });
    let dir = TestDir::new("shell-policy");

    let dest = dir.join("skipped");
    let run = run_cli(
        &[
            "--dir",
            dest.to_str().unwrap(),
            "--json",
            "--no-render",
            "--delay",
            "0",
            "--retries",
            "0",
            &server.url("/shell-usable"),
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
    let entry = &report["entries"][0];
    assert_eq!(entry["status"], "complete");
    assert_eq!(entry["warnings"], 1);
    let (_, metadata, parsed) = read_bundle_index(&dest, &report);
    assert_eq!(metadata["status"], "complete");
    assert_eq!(metadata["fetch"]["mode"], "http");
    assert!(metadata["fetch"]["browser"].is_null());
    assert!(metadata["fetch"]["render_reason"].is_null());
    assert_eq!(metadata["warnings"][0]["code"], "render_skipped");
    assert!(metadata["warnings"][0].get("url").is_none());
    assert!(
        parsed.body.contains("Fallback paragraph"),
        "{}",
        parsed.body
    );
    assert_eq!(
        server.count("/app.js"),
        0,
        "HTTP path must never fetch shell scripts"
    );

    let dest = dir.join("required");
    let run = run_cli(
        &[
            "--dir",
            dest.to_str().unwrap(),
            "--json",
            "--no-render",
            "--delay",
            "0",
            "--retries",
            "0",
            &server.url("/shell-unusable"),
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
    let report = run.json();
    let entry = &report["entries"][0];
    assert_eq!(entry["status"], "failed");
    assert_eq!(entry["error"]["code"], "render_required");
    assert!(entry["error"].get("http_status").is_none());
    assert_eq!(entry["bundle"], serde_json::Value::Null);
    assert_eq!(entry["retained"], false);
    assert_eq!(entry["warnings"], 0);

    let dest = dir.join("required-linked-image");
    let run = run_cli(
        &[
            "--dir",
            dest.to_str().unwrap(),
            "--json",
            "--no-render",
            "--delay",
            "0",
            "--retries",
            "0",
            &server.url("/shell-linkedimage"),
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
    let report = run.json();
    let entry = &report["entries"][0];
    assert_eq!(entry["status"], "failed", "{entry}");
    assert_eq!(entry["error"]["code"], "render_required", "{entry}");
    assert_eq!(entry["bundle"], serde_json::Value::Null);
    assert_eq!(entry["retained"], false);
    assert_eq!(entry["warnings"], 0);
    assert_eq!(server.count("/should-not-fetch.png"), 0);
}

#[cfg(not(feature = "browser"))]
#[test]
fn http_only_build_auto_behaves_as_http_only_and_rejects_render() {
    let usable = shell_usable_html();
    let unusable = shell_unusable_html();
    let server = Server::new(move |req| match req.path.as_str() {
        "/shell-usable" => Response::html(usable.clone()),
        "/shell-unusable" => Response::html(unusable.clone()),
        "/plain" => Response::html(
            "<!DOCTYPE html><html><head><title>Plain</title></head><body><article><p>Ordinary static HTML article with enough technical words to be extracted as the main content of this page.</p></article></body></html>",
        ),
        _ => Response::new(404).without_content_type(),
    });
    let dir = TestDir::new("http-only-cli");

    // Auto on a usable shell keeps HTTP Markdown with render_skipped and completes.
    let dest = dir.join("auto-usable");
    let run = run_cli(
        &[
            "--dir",
            dest.to_str().unwrap(),
            "--json",
            "--browser",
            "webkit",
            "--delay",
            "0",
            "--retries",
            "0",
            &server.url("/shell-usable"),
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
    assert_eq!(report["entries"][0]["status"], "complete");
    let (_, metadata, _) = read_bundle_index(&dest, &report);
    assert_eq!(metadata["fetch"]["mode"], "http");
    assert_eq!(metadata["warnings"][0]["code"], "render_skipped");

    // Auto on an unusable shell fails render_required.
    let dest = dir.join("auto-unusable");
    let run = run_cli(
        &[
            "--dir",
            dest.to_str().unwrap(),
            "--json",
            "--delay",
            "0",
            "--retries",
            "0",
            &server.url("/shell-unusable"),
        ],
        dir.path(),
    );
    assert_eq!(run.code(), 1);
    let report = run.json();
    assert_eq!(report["entries"][0]["error"]["code"], "render_required");

    // Forced render is a configuration error before any network or filesystem work.
    let dest = dir.join("forced");
    let before = server.paths().len();
    let run = run_cli(
        &[
            "--dir",
            dest.to_str().unwrap(),
            "--json",
            "--render",
            &server.url("/plain"),
        ],
        dir.path(),
    );
    assert_eq!(
        run.code(),
        2,
        "stdout:\n{}\nstderr:\n{}",
        run.stdout,
        run.stderr
    );
    assert!(
        run.stdout.is_empty(),
        "preflight config error emits no JSON"
    );
    assert!(!dest.exists(), "no destination side effects");
    assert_eq!(server.paths().len(), before);

    // install-browser is unavailable (usage error exit 2).
    let run = run_cli(&["install-browser", "chromium"], dir.path());
    assert_eq!(
        run.code(),
        2,
        "stdout:\n{}\nstderr:\n{}",
        run.stdout,
        run.stderr
    );
    assert!(!run.stdout.contains("installed"));

    // Browser-selection flags are accepted but inert when no render is requested.
    let dest = dir.join("inert-engine");
    let run = run_cli(
        &[
            "--dir",
            dest.to_str().unwrap(),
            "--json",
            "--browser",
            "firefox",
            "--delay",
            "0",
            "--retries",
            "0",
            &server.url("/plain"),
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
}

#[cfg(feature = "browser")]
#[test]
fn no_render_shell_policy_and_browser_selection_are_inert() {
    let usable = shell_usable_html();
    let unusable = shell_unusable_html();
    let server = Server::new(move |req| match req.path.as_str() {
        "/shell-usable" => Response::html(usable.clone()),
        "/shell-unusable" => Response::html(unusable.clone()),
        _ => Response::new(404).without_content_type(),
    });
    let dir = TestDir::new("no-render-browser-build");
    let dest = dir.join("usable");
    let run = run_cli(
        &[
            "--dir",
            dest.to_str().unwrap(),
            "--json",
            "--no-render",
            "--browser",
            "firefox",
            "--delay",
            "0",
            "--retries",
            "0",
            &server.url("/shell-usable"),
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
    assert_eq!(report["entries"][0]["status"], "complete");
    let (_, metadata, _) = read_bundle_index(&dest, &report);
    assert_eq!(metadata["fetch"]["mode"], "http");
    assert!(metadata["fetch"]["browser"].is_null());
    assert_eq!(metadata["warnings"][0]["code"], "render_skipped");

    let dest = dir.join("unusable");
    let run = run_cli(
        &[
            "--dir",
            dest.to_str().unwrap(),
            "--json",
            "--no-render",
            "--delay",
            "0",
            "--retries",
            "0",
            &server.url("/shell-unusable"),
        ],
        dir.path(),
    );
    assert_eq!(run.code(), 1);
    let report = run.json();
    assert_eq!(report["entries"][0]["error"]["code"], "render_required");
}

#[test]
fn base_href_resolves_links_and_image_sources() {
    let png = b"\x89PNG\r\n\x1a\nbase-image".to_vec();
    let png_for_handler = png.clone();
    let server = Server::new(move |req| match req.path.as_str() {
        "/docs/page" => Response::html(
            "<!DOCTYPE html><html><head><title>Base Page</title><base href=\"/assets-base/\"></head><body><main><article>\
             <h1>Base Page</h1><p>This article body is long enough to be extracted as main content and has a <a href=\"guide.html?x=1&amp;utm_source=keep\">guide link</a>.</p>\
             <p>Another paragraph with more technical content for the extraction threshold and a picture below.</p>\
             <img src=\"pic.png\" alt=\"Base image\">\
             </article></main></body></html>",
        ),
        "/assets-base/pic.png" => Response::new(200)
            .with_header("Content-Type", "image/png")
            .with_body(png_for_handler.clone()),
        _ => Response::new(404).without_content_type(),
    });
    let dir = TestDir::new("base-href");
    let dest = dir.join("dest");
    let run = run_cli(
        &[
            "--dir",
            dest.to_str().unwrap(),
            "--json",
            "--delay",
            "0",
            "--retries",
            "0",
            "--no-render",
            &server.url("/docs/page"),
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
    let (_, metadata, parsed) = read_bundle_index(&dest, &report);
    let expected_link = server.url("/assets-base/guide.html?x=1&utm_source=keep");
    assert!(
        parsed.body.contains(&expected_link)
            || parsed.body.contains(&expected_link.replace('&', "\\&")),
        "link not resolved against base:\n{}",
        parsed.body
    );
    let expected_img = server.url("/assets-base/pic.png");
    assert_eq!(server.count("/assets-base/pic.png"), 1);
    assert_eq!(metadata["assets"][0]["url"], expected_img);
    let rel = metadata["assets"][0]["path"].as_str().unwrap();
    assert_eq!(parsed.body.matches(rel).count(), 1, "{}", parsed.body);
    let saved = fs::read(
        dest.join(report["entries"][0]["bundle"].as_str().unwrap())
            .join(rel),
    )
    .unwrap();
    assert_eq!(saved, png);
}

#[test]
fn main_extraction_keeps_article_inside_sidebar_layout_wrapper() {
    let html = r##"<!DOCTYPE html><html><head><meta charset="utf-8"><title>Usage</title></head><body>
      <main id="main-content" class="docs-main">
        <header class="reading-header">
          <h1>Usage</h1>
          <p>Basic sandbox commands for creating, managing, and connecting to sandboxes.</p>
          <a href="/usage.md">View Markdown</a>
        </header>
        <div class="reading-layout with-sidebar">
          <details class="sidebar-panel" open>
            <summary>On this page: <span class="sidebar-summary">Sidebar navigation boilerplate</span></summary>
            <nav aria-label="CLI navigation">
              <a href="/overview">Sidebar overview boilerplate link</a>
              <a href="/reference">Sidebar reference boilerplate link</a>
            </nav>
          </details>
          <div class="reading-body">
            <div class="article-layout">
              <div class="article-content">
                <article class="prose">
                  <p>Use <code>sbx</code> to manage sandboxes on your machine. Add <code>--cloud</code> to the same command to manage cloud sandboxes. This guide walks through common commands with enough explanatory prose to make the article the clear main content.</p>
                  <h2 id="create-a-sandbox">Create a sandbox</h2>
                  <p>Create a named sandbox from a workspace directory. The command starts the sandbox image and gives it a recognizable name so later commands can target it reliably.</p>
                  <pre><code>sbx create --name my-sandbox .</code></pre>
                  <h2 id="start-stop-and-remove">Start, stop, and remove</h2>
                  <p>Start a named sandbox so you can find it again after leaving the terminal. Running the sandbox shell opens an interactive session inside the workspace.</p>
                  <pre><code>sbx run --name my-sandbox shell</code></pre>
                  <p>Stop a running sandbox when you are finished with the session, and remove it when you no longer need its workspace state or configuration.</p>
                  <pre><code>sbx stop my-sandbox</code></pre>
                </article>
              </div>
            </div>
            <div class="reading-toc">
              <aside class="sidebar">
                <h3>Table of contents</h3>
                <nav>
                  <a href="#create-a-sandbox">Create a sandbox</a>
                  <a href="#start-stop-and-remove">Start, stop, and remove</a>
                </nav>
                <p>Aside sidebar boilerplate</p>
              </aside>
            </div>
          </div>
        </div>
      </main>
      <footer>Site footer boilerplate</footer>
    </body></html>"##;
    let server = Server::new(move |_| Response::html(html));
    let dir = TestDir::new("sidebar-layout");
    let dest = dir.join("dest");
    let url = server.url("/usage");
    let run = run_cli(
        &[
            "--dir",
            dest.to_str().unwrap(),
            "--json",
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
        0,
        "stdout:\n{}\nstderr:\n{}",
        run.stdout,
        run.stderr
    );
    let report = run.json();
    assert_eq!(report["entries"][0]["status"], "complete");
    let (_, metadata, parsed) = read_bundle_index(&dest, &report);
    assert_eq!(metadata["extraction"]["mode"], "main");
    assert_eq!(metadata["warnings"].as_array().unwrap().len(), 0);
    assert!(parsed.body.contains("Create a sandbox"), "{}", parsed.body);
    assert!(
        parsed.body.contains("Start, stop, and remove"),
        "{}",
        parsed.body
    );
    assert!(
        parsed.body.contains("sbx run --name my-sandbox shell"),
        "{}",
        parsed.body
    );
    for forbidden in [
        "Sidebar navigation boilerplate",
        "Sidebar overview boilerplate link",
        "Sidebar reference boilerplate link",
        "Aside sidebar boilerplate",
        "Site footer boilerplate",
    ] {
        assert!(
            !parsed.body.contains(forbidden),
            "{forbidden:?} leaked into:\n{}",
            parsed.body
        );
    }
}

#[test]
fn title_is_omitted_when_undiscovered_and_frontmatter_is_compact() {
    let server = Server::new(|_| {
        Response::html(
            "<!DOCTYPE html><html><head><meta charset=\"utf-8\"></head><body><div><p>An untitled article paragraph with enough technical prose to be usable as the main extracted content for this capture.</p><p>Another paragraph of content without any title or heading elements anywhere in the document.</p></div></body></html>",
        )
    });
    let dir = TestDir::new("no-title");
    let dest = dir.join("dest");
    let run = run_cli(
        &[
            "--dir",
            dest.to_str().unwrap(),
            "--json",
            "--delay",
            "0",
            "--retries",
            "0",
            "--no-render",
            &server.url("/untitled"),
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
    let (_, metadata, parsed) = read_bundle_index(&dest, &report);
    assert!(metadata["extraction"]["title"].is_null(), "{metadata}");
    assert!(!parsed.frontmatter.contains_key("title"));
    assert_eq!(
        parsed.frontmatter_order,
        vec!["source_url", "final_url", "fetched_at", "fetch_mode"]
    );
}

#[test]
fn main_extraction_preserves_text_of_buttons_inside_headings() {
    let html = r#"<!DOCTYPE html><html><head><meta charset="utf-8"><title>Models</title></head><body>
      <main><article>
        <h1>Models</h1>
        <p>This is a substantial introductory paragraph with enough technical prose for readability extraction to keep the article as the main page content.</p>
        <h2 id="select"><button type="button" data-slot="heading-link">Select</button><span data-slot="heading-copied"></span></h2>
        <p>This is a substantial body paragraph under the Select heading with enough technical prose to keep it in the article.</p>
        <h2 id="runs"><button type="button" data-slot="heading-link">Runs</button><span data-slot="heading-copied"></span></h2>
        <p>This is a substantial body paragraph under the Runs heading with enough technical prose to keep it in the article.</p>
      </article></main>
    </body></html>"#;
    let server = Server::new(move |_| Response::html(html));
    let dir = TestDir::new("button-headings");
    let dest = dir.join("dest");
    let run = run_cli(
        &[
            "--dir",
            dest.to_str().unwrap(),
            "--json",
            "--delay",
            "0",
            "--retries",
            "0",
            "--no-render",
            &server.url("/models"),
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
    let (_, metadata, parsed) = read_bundle_index(&dest, &report);
    assert_eq!(metadata["extraction"]["mode"], "main");
    let heading_lines: Vec<&str> = parsed
        .body
        .lines()
        .filter(|line| line.starts_with('#'))
        .collect();
    assert!(
        heading_lines.iter().any(|line| line.trim() == "## Select"),
        "missing Select heading: {heading_lines:?}\n{}",
        parsed.body
    );
    assert!(
        heading_lines.iter().any(|line| line.trim() == "## Runs"),
        "missing Runs heading: {heading_lines:?}\n{}",
        parsed.body
    );
    assert!(
        heading_lines.iter().all(|line| line.trim() != "##"),
        "empty heading emitted: {heading_lines:?}\n{}",
        parsed.body
    );
}

#[test]
fn main_extraction_keeps_short_headings_with_edit_controls() {
    let paragraph = "Substantial article paragraph content with enough technical prose to keep it in the extracted article body and ensure the article is selected for extraction.";
    let section = |heading: &str| {
        format!(
            r#"<div class="mw-heading mw-heading2"><h2>{heading}</h2><span class="mw-editsection"><span>[</span><a href="/w/index.php?action=edit">edit</a><span>]</span></span></div><p>{paragraph}</p>"#
        )
    };
    let html = format!(
        r#"<!DOCTYPE html><html><head><meta charset="utf-8"><title>Pickle Rick</title></head><body>
          <main><article>
            <h1>Pickle Rick</h1>
            <p>{paragraph}</p>
            {plot}
            {production}
            {analysis}
          </article></main>
        </body></html>"#,
        plot = section("Plot"),
        production = section("Production"),
        analysis = section("Analysis"),
    );
    let server = Server::new(move |_| Response::html(html.clone()));
    let dir = TestDir::new("wiki-headings");
    let dest = dir.join("dest");
    let run = run_cli(
        &[
            "--dir",
            dest.to_str().unwrap(),
            "--json",
            "--delay",
            "0",
            "--retries",
            "0",
            "--no-render",
            &server.url("/wiki"),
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
    let (_, metadata, parsed) = read_bundle_index(&dest, &report);
    assert_eq!(metadata["extraction"]["mode"], "main");
    let heading_lines: Vec<&str> = parsed
        .body
        .lines()
        .filter(|line| line.starts_with('#'))
        .collect();
    for expected in ["## Plot", "## Production", "## Analysis"] {
        assert!(
            heading_lines.iter().any(|line| line.trim() == expected),
            "missing heading {expected:?}: {heading_lines:?}\n{}",
            parsed.body
        );
    }
    assert!(
        !parsed.body.contains("edit") && !parsed.body.contains("/w/index.php"),
        "edit controls leaked into body:\n{}",
        parsed.body
    );
}

#[test]
fn headings_do_not_emit_empty_anchor_links() {
    let html = r##"<!DOCTYPE html><html><head><meta charset="utf-8"><title>Code Review</title></head><body>
      <main><article>
        <h1>Code Review</h1>
        <p>This is a substantial introductory paragraph with enough technical prose for readability extraction to keep the article as the main page content.</p>
        <h2 id="availability" aria-labelledby="availability-title"><a href="#availability" class="anchor-link" aria-label="Navigate to header: Availability"></a><span id="availability-title">Availability</span></h2>
        <p>This is another substantial body paragraph with enough technical prose to keep it in the extracted article content.</p>
      </article></main>
    </body></html>"##;
    let server = Server::new(move |_| Response::html(html));
    let dir = TestDir::new("empty-anchor-headings");
    let dest = dir.join("dest");
    let run = run_cli(
        &[
            "--dir",
            dest.to_str().unwrap(),
            "--json",
            "--delay",
            "0",
            "--retries",
            "0",
            "--no-render",
            &server.url("/code-review"),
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
    let (_, _, parsed) = read_bundle_index(&dest, &report);
    let heading_lines: Vec<&str> = parsed
        .body
        .lines()
        .filter(|line| line.starts_with('#'))
        .collect();
    assert!(
        heading_lines
            .iter()
            .any(|line| line.trim() == "## Availability"),
        "missing Availability heading: {heading_lines:?}\n{}",
        parsed.body
    );
    assert!(
        !parsed.body.contains("[]("),
        "empty Markdown links emitted:\n{}",
        parsed.body
    );
}
