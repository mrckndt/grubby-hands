mod common;

use std::fs;

use common::*;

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

#[test]
fn shell_detection_uses_head_scripts_and_ignores_hidden_body_text() {
    let head_shell = "<!DOCTYPE html><html><head><title>Head Shell</title>\
        <script>window.a = 1;</script><script>window.b = 2;</script></head><body></body></html>";
    let hidden_text = "hidden boilerplate text ".repeat(30);
    let hidden_shell = format!(
        "<!DOCTYPE html><html><head><title>Hidden Shell</title></head><body>\
         <div id=\"root\"></div><script src=\"/app.js\"></script>\
         <div hidden>{hidden_text}</div></body></html>"
    );
    let server = Server::new(move |req| match req.path.as_str() {
        "/head-shell" => Response::html(head_shell),
        "/hidden-shell" => Response::html(hidden_shell.clone()),
        "/app.js" => Response::new(200)
            .with_header("Content-Type", "application/javascript")
            .with_body(b"console.log('never fetched')".to_vec()),
        _ => Response::new(404).without_content_type(),
    });
    let dir = TestDir::new("shell-detection-edge");

    for path in ["/head-shell", "/hidden-shell"] {
        let dest = dir.join(path.trim_start_matches('/'));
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
                &server.url(path),
            ],
            dir.path(),
        );
        assert_eq!(
            run.code(),
            1,
            "path {path}\nstdout:\n{}\nstderr:\n{}",
            run.stdout,
            run.stderr
        );
        let report = run.json();
        let entry = &report["entries"][0];
        assert_eq!(entry["status"], "failed", "path {path}: {entry}");
        assert_eq!(
            entry["error"]["code"], "render_required",
            "path {path}: {entry}"
        );
        assert_eq!(entry["bundle"], serde_json::Value::Null, "path {path}");
    }
    assert_eq!(server.count("/app.js"), 0);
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
    let saved = fs::read(bundle_path(&dest, &report).join(rel)).unwrap();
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
            r#"<div class="section-heading level-2"><h2>{heading}</h2><span class="edit-section"><span>[</span><a href="/pages/edit?section=1">edit</a><span>]</span></span></div><p>{paragraph}</p>"#
        )
    };
    let html = format!(
        r#"<!DOCTYPE html><html><head><meta charset="utf-8"><title>Episode Notes</title></head><body>
          <main><article>
            <h1>Episode Notes</h1>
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
    let dir = TestDir::new("edit-control-headings");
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
            &server.url("/notes"),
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
        !parsed.body.contains("edit") && !parsed.body.contains("/pages/edit"),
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

fn fenced_blocks(body: &str) -> Vec<(String, String)> {
    let lines: Vec<&str> = body.lines().collect();
    let mut blocks = Vec::new();
    let mut i = 0;
    while i < lines.len() {
        if let Some(info) = lines[i].strip_prefix("```") {
            let lang = info.trim().to_string();
            let mut content = Vec::new();
            i += 1;
            while i < lines.len() && !lines[i].starts_with("```") {
                content.push(lines[i]);
                i += 1;
            }
            blocks.push((lang, content.join("\n")));
        }
        i += 1;
    }
    blocks
}

#[test]
fn main_extraction_preserves_bare_pre_blocks_as_fences_with_language_hints() {
    let html = r#"<!DOCTYPE html><html><head><meta charset="utf-8"><title>Code Fences</title></head><body>
      <main><article>
        <h1>Code Fences</h1>
        <p>This synthetic article has enough explanatory prose to ensure readability selects the article as the main content for extraction and keeps the examples below.</p>
        <div class="highlight-python3 notranslate"><div class="highlight"><pre><span></span><span class="c1"># this is the first comment</span>
<span class="n">spam</span> <span class="o">=</span> <span class="mi">1</span>
</pre></div></div>
        <p>Another substantial paragraph between examples with enough technical prose to keep the article body intact during extraction.</p>
        <div class="codeblock codeblock-lang-html"><pre><span class="cp">&lt;!DOCTYPE html&gt;</span>
<span class="p">&lt;</span><span class="nt">h1</span><span class="p">&gt;</span>Heading<span class="p">&lt;/</span><span class="nt">h1</span><span class="p">&gt;</span>
</pre></div>
        <pre><code class="language-rust">fn main() { println!("hi"); }</code></pre>
      </article></main>
    </body></html>"#;
    let server = Server::new(move |_| Response::html(html));
    let dir = TestDir::new("fenced-bare-pre");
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
            &server.url("/code"),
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
    assert_eq!(metadata["extraction"]["mode"], "main", "{metadata}");
    let blocks = fenced_blocks(&parsed.body);
    assert!(
        blocks
            .iter()
            .any(|(lang, body)| lang.contains("python")
                && body.contains("# this is the first comment")),
        "missing python fenced block: {blocks:?}\n{}",
        parsed.body
    );
    assert!(
        blocks
            .iter()
            .any(|(lang, body)| lang == "html" && body.contains("<!DOCTYPE html>")),
        "missing html fenced block: {blocks:?}\n{}",
        parsed.body
    );
    assert!(
        blocks
            .iter()
            .any(|(lang, body)| lang == "rust" && body.contains("fn main()")),
        "missing rust fenced block: {blocks:?}\n{}",
        parsed.body
    );
    let mut in_fence = false;
    let mut comment_as_heading = false;
    for line in parsed.body.lines() {
        if line.starts_with("```") {
            in_fence = !in_fence;
            continue;
        }
        if !in_fence && line.starts_with("# this is the first comment") {
            comment_as_heading = true;
        }
    }
    assert!(
        !comment_as_heading,
        "code comment became a Markdown heading:\n{}",
        parsed.body
    );
}

#[test]
fn main_extraction_preserves_row_header_tables_and_headers() {
    let html = r#"<!DOCTYPE html><html><head><meta charset="utf-8"><title>Properties Table</title></head><body>
      <main><article>
        <h1>GET</h1>
        <p>This synthetic technical article has enough readable prose to make the article the main content during extraction and contains a properties table.</p>
        <figure class="table-container"><table class="properties">
          <tbody>
            <tr><th scope="row">Request has body</th><td>No</td></tr>
            <tr><th scope="row">Successful response has body</th><td>Yes</td></tr>
            <tr><th scope="row"><a href="/Safe">Safe</a></th><td>Yes</td></tr>
          </tbody>
        </table></figure>
        <table>
          <thead><tr><th>Name</th><th>Value</th></tr></thead>
          <tbody>
            <tr><th scope="row">Row A</th><td>No</td></tr>
            <tr><th scope="row">Row B</th><td>Yes</td></tr>
          </tbody>
        </table>
        <p>This trailing paragraph has enough technical prose to remain part of the extracted article body.</p>
      </article></main>
    </body></html>"#;
    let server = Server::new(move |_| Response::html(html));
    let dir = TestDir::new("row-header-tables");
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
            &server.url("/table"),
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
    let rows: Vec<&str> = parsed
        .body
        .lines()
        .filter(|line| line.trim_start().starts_with('|'))
        .collect();
    assert!(
        rows.iter().any(|line| line.contains("---")),
        "expected GFM delimiter row:\n{}",
        parsed.body
    );
    for (label, value) in [
        ("Request has body", "No"),
        ("Successful response has body", "Yes"),
        ("Safe", "Yes"),
        ("Row A", "No"),
        ("Row B", "Yes"),
    ] {
        assert!(
            rows.iter()
                .any(|line| line.contains(label) && line.contains(value)),
            "missing table row {label}={value}: {rows:?}\n{}",
            parsed.body
        );
    }
    assert!(
        rows.iter()
            .any(|line| line.contains("Name") && line.contains("Value")),
        "missing table header row: {rows:?}\n{}",
        parsed.body
    );
}

#[test]
fn main_extraction_preserves_all_td_tables_as_gfm_tables() {
    let html = r#"<!DOCTYPE html><html><head><meta charset="utf-8"><title>Plain Table</title></head><body>
      <main><article>
        <h1>Plain Table</h1>
        <p>This synthetic technical article has enough readable prose to keep the article as the main content block and contains a table whose cells are all ordinary data cells.</p>
        <table>
          <tbody>
            <tr><td>Row A</td><td>No</td></tr>
            <tr><td>Row B</td><td>Yes</td></tr>
          </tbody>
        </table>
        <p>This trailing paragraph provides additional technical prose so the article remains substantial after extraction.</p>
      </article></main>
    </body></html>"#;
    let server = Server::new(move |_| Response::html(html));
    let dir = TestDir::new("all-td-table");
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
            &server.url("/plain-table"),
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
    let table_rows: Vec<&str> = parsed
        .body
        .lines()
        .filter(|line| line.trim_start().starts_with('|'))
        .collect();
    assert!(
        table_rows.iter().any(|line| line.contains("---")),
        "expected a GFM delimiter row:\n{}",
        parsed.body
    );
    for (label, value) in [("Row A", "No"), ("Row B", "Yes")] {
        assert!(
            table_rows
                .iter()
                .any(|line| line.contains(label) && line.contains(value)),
            "missing table row {label}={value}: {table_rows:?}\n{}",
            parsed.body
        );
    }
}

#[test]
fn main_extraction_keeps_cards_with_overflow_hidden_utility_class() {
    let long_paragraph = "This synthetic article paragraph contains enough detailed technical prose and multiple sentences so that strict readability cleaning accepts the article without falling back to a relaxed pass while still preserving the meaningful cards below. ".repeat(3);
    let html = format!(
        r#"<!DOCTYPE html><html><head><meta charset="utf-8"><title>Cards</title></head><body>
        <main><article>
          <h1>Cards</h1>
          <p>{long_paragraph}</p>
          <h2>Set up</h2>
          <span data-as="p">Pick the page for what you need to do:</span>
          <div class="columns prose grid card-group">
            <div class="card block relative overflow-hidden rounded-2xl" role="link"><div class="w-full"><h2 class="not-prose">Set up Code Review</h2><div class="prose"><span>Check the requirements and install the app</span></div></div></div>
            <div class="card block relative overflow-hidden rounded-2xl" role="link"><div class="w-full"><h2 class="not-prose">Customize Code Review</h2><div class="prose"><span>Tune what gets flagged with REVIEW.md</span></div></div></div>
          </div>
          <nav class="sidebar"><a href="/other">Sidebar chrome link</a></nav>
        </article></main>
        </body></html>"#
    );
    let server = Server::new(move |_| Response::html(html.clone()));
    let dir = TestDir::new("cards-overflow-hidden");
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
            &server.url("/cards"),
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
    assert_eq!(metadata["extraction"]["mode"], "main", "{metadata}");
    for expected in [
        "Set up Code Review",
        "Check the requirements and install the app",
        "Customize Code Review",
        "Tune what gets flagged with REVIEW.md",
    ] {
        assert!(
            parsed.body.contains(expected),
            "missing card content {expected:?}:\n{}",
            parsed.body
        );
    }
    assert!(
        !parsed.body.contains("Sidebar chrome link"),
        "sidebar chrome leaked into body:\n{}",
        parsed.body
    );
}

#[test]
fn main_extraction_handles_marker_substrings_and_semantic_plural_comments_classes() {
    let long_paragraph = "This synthetic technical article contains enough explanatory prose and multiple sentences so that Readability keeps the article as the main content block. ".repeat(4);
    let html = format!(
        r#"<!DOCTYPE html><html><head><meta charset="utf-8"><title>Class Markers</title></head><body>
        <main><article>
          <h1>Class Markers</h1>
          <p>{long_paragraph}</p>
          <div class="unrelated">
            <h2>Important unrelated section</h2>
            <p>Important content inside a class named unrelated must stay in the extracted article body.</p>
          </div>
          <div class="post-comments">
            <h2>Post reader comments</h2>
            <p>Prefixed reader comment prose must not be included in the extracted documentation body.</p>
          </div>
          <div class="article-comments">
            <h2>Article reader comments</h2>
            <p>Hyphen-prefixed reader comment prose must not be included in the extracted documentation body.</p>
          </div>
        </article></main>
        <section class="comments">
          <h2>Reader comments</h2>
          <p>Reader comment prose must not be included in the extracted documentation body.</p>
        </section>
        </body></html>"#
    );
    let server = Server::new(move |_| Response::html(html.clone()));
    let dir = TestDir::new("class-marker-boundaries");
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
            &server.url("/classes"),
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
    assert_eq!(metadata["extraction"]["mode"], "main", "{metadata}");
    assert!(
        parsed.body.contains("Important unrelated section"),
        "unrelated-class content was dropped:\n{}",
        parsed.body
    );
    assert!(
        !parsed.body.contains("Reader comments"),
        "comments section leaked into body:\n{}",
        parsed.body
    );
    assert!(
        !parsed.body.contains("Post reader comments")
            && !parsed.body.contains("Article reader comments"),
        "prefixed semantic plural comments section leaked into body:\n{}",
        parsed.body
    );
}

#[test]
fn rendered_code_var_placeholders_keep_angle_brackets() {
    let html = r#"<!DOCTYPE html><html><head><meta charset="utf-8"><title>Var Code</title></head><body>
      <main><article>
        <h1>Var Code</h1>
        <p>This synthetic technical article has enough explanatory prose to make the article the main content during extraction and preserves command examples.</p>
        <div class="highlight"><pre><code class="language-console"><span class="line"><span class="cl"><span class="gp">$</span> sbx template rm <var class="text-violet-light dark:text-violet-dark">IMAGE_ID</var></span></span></code></pre></div>
        <p>Another substantial paragraph with enough technical prose to remain in the extracted article body.</p>
        <div class="highlight"><pre><code class="language-console"><span class="line"><span class="cl"><span class="gp">$</span> sbx template rm <var class="text-violet-light dark:text-violet-dark">REPOSITORY</var>@sha256:<var class="text-violet-light dark:text-violet-dark">DIGEST</var></span></span></code></pre></div>
      </article></main>
    </body></html>"#;
    let server = Server::new(move |_| Response::html(html));
    let dir = TestDir::new("rendered-var-code");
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
            &server.url("/var-code"),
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
    assert!(
        parsed.body.contains("$ sbx template rm <IMAGE_ID>"),
        "missing restored placeholder brackets:\n{}",
        parsed.body
    );
    assert!(
        parsed
            .body
            .contains("$ sbx template rm <REPOSITORY>@sha256:<DIGEST>"),
        "missing restored repository/digest brackets:\n{}",
        parsed.body
    );
}

#[test]
fn code_variables_keep_text_without_invented_angle_brackets() {
    let html = r#"<!DOCTYPE html><html><head><meta charset="utf-8"><title>Code Variables</title></head><body>
      <article>
        <h1>Code Variables</h1>
        <p>This page has enough readable prose to be captured as technical documentation with a code variable example.</p>
        <pre><code class="language-rust">let <var>x</var> = 1;
println!("{}", <var>value</var>);</code></pre>
      </article>
    </body></html>"#;
    let server = Server::new(move |_| Response::html(html));
    let dir = TestDir::new("code-var-text");
    let dest = dir.join("dest");
    let run = run_cli(
        &[
            "--dir",
            dest.to_str().unwrap(),
            "--json",
            "--full",
            "--delay",
            "0",
            "--retries",
            "0",
            "--no-render",
            &server.url("/var-text"),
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
    assert!(
        parsed.body.contains("let x = 1;"),
        "ordinary <var> text must stay unchanged:\n{}",
        parsed.body
    );
    assert!(
        parsed.body.contains("println!(\"{}\", value);"),
        "ordinary <var> text must stay unchanged:\n{}",
        parsed.body
    );
    assert!(
        !parsed.body.contains("<x>") && !parsed.body.contains("<value>"),
        "invented angle brackets leaked into code:\n{}",
        parsed.body
    );
}

#[test]
fn full_mode_keeps_heading_text_inside_button_with_svg_span() {
    let html = r##"<!DOCTYPE html><html><head><meta charset="utf-8"><title>Full Heading</title></head><body>
      <nav aria-labelledby="toc-title"><h2 id="toc-title"><button type="button"><svg aria-hidden="true" width="18" height="18"><use href="#icon"></use></svg><span>On this page</span></button></h2><span hidden>Back to top</span>
        <ul><li><a href="#intro">Intro</a></li></ul></nav>
      <main><article><h1>Main</h1><p>Some readable content with enough prose to be a usable article body.</p></article></main>
    </body></html>"##;
    let server = Server::new(move |_| Response::html(html));
    let dir = TestDir::new("full-heading-button-svg");
    let dest = dir.join("dest");
    let run = run_cli(
        &[
            "--dir",
            dest.to_str().unwrap(),
            "--json",
            "--full",
            "--delay",
            "0",
            "--retries",
            "0",
            "--no-render",
            &server.url("/full-heading"),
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
            .any(|line| line.trim() == "## On this page"),
        "missing On this page heading: {heading_lines:?}\n{}",
        parsed.body
    );
    assert!(
        heading_lines
            .iter()
            .all(|line| !line.trim_matches('#').trim().is_empty()),
        "empty heading emitted: {heading_lines:?}\n{}",
        parsed.body
    );
    assert!(
        !parsed.body.contains("Back to top"),
        "hidden element leaked into full body:\n{}",
        parsed.body
    );
}

/// Capture one page in default (main) mode over HTTP only and return its metadata and index.md.
fn capture_main_page(label: &str, path: &str, html: String) -> (serde_json::Value, ParsedMarkdown) {
    let server = Server::new(move |_| Response::html(html.clone()));
    let dir = TestDir::new(label);
    let dest = dir.join("dest");
    let run = run_json(
        &dir,
        &dest,
        &["--retries", "0", "--no-render", &server.url(path)],
        false,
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
    (metadata, parsed)
}

#[test]
fn main_extraction_keeps_sections_whose_ids_resemble_boilerplate_markers() {
    let prose = "This documentation section explains the configuration option in detail with enough technical prose for extraction. ".repeat(3);
    let html = format!(
        r#"<!DOCTYPE html><html><head><meta charset="utf-8"><title>Settings Guide</title></head><body>
        <main><article>
          <h1>Settings Guide</h1>
          <p>{prose}</p>
          <h2 id="cookie-settings">Cookie settings</h2>
          <p>Cookie settings section body explains how the session cookie lifetime is configured. {prose}</p>
          <section id="subscribe-to-events">
            <h2>Subscribe to events</h2>
            <p>Event subscription section body explains webhook delivery and retries. {prose}</p>
          </section>
          <h2 id="modal">Modal</h2>
          <p>Modal heading section body explains the modal component API. {prose}</p>
        </article></main>
        <div class="cookie-banner">We use cookies banner text.</div>
        </body></html>"#
    );
    let (metadata, parsed) = capture_main_page("boilerplate-like-ids", "/settings", html);
    assert_eq!(metadata["extraction"]["mode"], "main", "{metadata}");
    let body = &parsed.body;
    for kept in [
        "## Cookie settings",
        "Cookie settings section body",
        "## Subscribe to events",
        "Event subscription section body",
        "## Modal",
        "Modal heading section body",
    ] {
        assert!(body.contains(kept), "missing {kept:?}:\n{body}");
    }
    assert!(!body.contains("We use cookies banner text"), "{body}");
}

#[test]
fn main_extraction_falls_back_when_main_text_is_tiny_and_body_is_much_larger() {
    let callout = "This callout carries the actual reference content of the page, with option names, defaults and caveats spelled out. ".repeat(4);
    let html = format!(
        r#"<!DOCTYPE html><html><head><meta charset="utf-8"><title>Tiny Main</title></head><body>
        <main><article><h1>Tiny Main</h1><p>Short teaser sentence.</p></article></main>
        <aside><h2>First reference block</h2><p>{callout}</p></aside>
        <aside><h2>Second reference block</h2><p>{callout}</p></aside>
        <aside><h2>Third reference block</h2><p>{callout}</p></aside>
        </body></html>"#
    );
    let (metadata, parsed) = capture_main_page("tiny-main-fallback", "/tiny", html);
    assert_eq!(
        metadata["extraction"]["mode"], "fallback_full",
        "{metadata}"
    );
    let codes: Vec<&str> = metadata["warnings"]
        .as_array()
        .unwrap()
        .iter()
        .map(|w| w["code"].as_str().unwrap())
        .collect();
    assert_eq!(codes, ["extraction_fallback"], "{metadata}");
    assert!(
        parsed.body.contains("Third reference block"),
        "{}",
        parsed.body
    );
    assert!(
        parsed.body.contains("Short teaser sentence."),
        "{}",
        parsed.body
    );
}

#[test]
fn heading_permalink_anchors_are_dropped_or_unwrapped() {
    let prose = "This paragraph carries enough technical prose so readability keeps the article as the main content of the page. ".repeat(2);
    let html = format!(
        r##"<!DOCTYPE html><html><head><meta charset="utf-8"><title>Anchors</title></head><body>
        <main><article>
          <h1>Anchors</h1>
          <p>{prose}</p>
          <h2 id="sign-in"><a class="text-gray-700 hover:underline" href="#sign-in">Sign in</a></h2>
          <p>{prose}</p>
          <h2 id="install"><a class="anchor" href="#install" aria-hidden="true"><svg viewBox="0 0 16 16"><path d="M0 0h16v16H0z"></path></svg></a>Install the agent</h2>
          <p>{prose}</p>
          <h3 id="pilcrow">Pilcrow topic<a class="headerlink" href="#pilcrow" title="Link to this heading">&para;</a></h3>
          <p>{prose}</p>
          <h3 id="emoji">Emoji topic <a href="#emoji"> &#x1F517;&#x200B; </a></h3>
          <p>{prose} See <a href="#install">the install section</a>.</p>
        </article></main>
        </body></html>"##
    );
    let (metadata, parsed) = capture_main_page("heading-permalinks", "/anchors", html);
    assert_eq!(metadata["extraction"]["mode"], "main", "{metadata}");
    let headings: Vec<&str> = parsed
        .body
        .lines()
        .filter(|line| line.starts_with('#'))
        .map(str::trim)
        .collect();
    for expected in [
        "## Sign in",
        "## Install the agent",
        "### Pilcrow topic",
        "### Emoji topic",
    ] {
        assert!(
            headings.contains(&expected),
            "missing {expected:?}: {headings:?}\n{}",
            parsed.body
        );
    }
    assert!(
        parsed.body.contains("[the install section]("),
        "in-text fragment links must stay links:\n{}",
        parsed.body
    );
}

#[test]
fn code_fence_language_ignores_distant_i18n_data_lang_wrappers() {
    let prose = "This paragraph carries enough technical prose so readability keeps the article as the main content of the page. ".repeat(2);
    let html = format!(
        r#"<!DOCTYPE html><html><head><meta charset="utf-8"><title>Output</title></head><body>
        <div data-lang="en"><main><article>
          <h1>Output</h1>
          <p>{prose}</p>
          <section><div class="example"><pre>plain command output line</pre></div></section>
          <p>{prose}</p>
        </article></main></div>
        </body></html>"#
    );
    let (_, parsed) = capture_main_page("i18n-data-lang", "/output", html);
    let blocks = fenced_blocks(&parsed.body);
    assert!(
        blocks
            .iter()
            .any(|(lang, body)| lang.is_empty() && body.contains("plain command output line")),
        "fence must have no language: {blocks:?}\n{}",
        parsed.body
    );
}

#[test]
fn first_base_href_wins_and_non_http_base_falls_back_to_page_url() {
    let prose = "This paragraph carries enough technical prose so readability keeps the article as the main content of the page. ".repeat(2);
    let html = format!(
        r#"<!DOCTYPE html><html><head><meta charset="utf-8"><title>Bases</title>
        <base href="javascript:void(0)"><base href="/second-base/"></head><body>
        <main><article><h1>Bases</h1><p>{prose} Read the <a href="guide.html">guide page</a>.</p><p>{prose}</p></article></main>
        </body></html>"#
    );
    let server_html = html.clone();
    let server = Server::new(move |_| Response::html(server_html.clone()));
    let dir = TestDir::new("first-base-wins");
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
    let (_, _, parsed) = read_bundle_index(&dest, &report);
    let expected = format!("[guide page]({})", server.url("/docs/guide.html"));
    assert!(parsed.body.contains(&expected), "{}", parsed.body);
}

#[test]
fn tables_are_written_compactly_without_column_padding() {
    let prose = "This paragraph carries enough technical prose so readability keeps the article as the main content of the page. ".repeat(2);
    let html = format!(
        r#"<!DOCTYPE html><html><head><meta charset="utf-8"><title>Options</title></head><body>
        <main><article>
          <h1>Options</h1>
          <p>{prose}</p>
          <table>
            <thead><tr><th>Option</th><th>Description</th></tr></thead>
            <tbody>
              <tr><td><code>--a</code></td><td>A considerably longer description cell</td></tr>
              <tr><td>--longer-option-name</td><td></td></tr>
            </tbody>
          </table>
          <pre><code>| keep   | this |
| ------ | ---- |</code></pre>
          <p>{prose}</p>
        </article></main>
        </body></html>"#
    );
    let (_, parsed) = capture_main_page("compact-tables", "/options", html);
    let expected = "| Option | Description |\n\
                    | --- | --- |\n\
                    | `--a` | A considerably longer description cell |\n\
                    | --longer-option-name | |\n";
    assert!(parsed.body.contains(expected), "{}", parsed.body);
    assert!(
        parsed.body.contains("| keep   | this |\n| ------ | ---- |"),
        "code block must stay verbatim:\n{}",
        parsed.body
    );
}

#[test]
fn streamed_hidden_article_with_chrome_is_detected_as_js_shell() {
    // A React-style streamed response: the visible page is long site chrome plus a
    // skeleton, the real article sits in a hidden streamed chunk, and scripts are
    // present. The chrome text must not hide the shell classification.
    let nav_links = (0..12)
        .map(|i| {
            format!("<a href=\"/item-{i}\">Navigation item number {i} with extra label words</a>")
        })
        .collect::<Vec<_>>()
        .join(" ");
    let html = format!(
        "<!DOCTYPE html><html><head><title>Streamed Article</title></head><body>\
         <header><nav>{nav_links}</nav>\
         <p>Independent reporting and reviews on artificial intelligence, software, hardware, security, and the companies building them. Every story lists its sources and disclosure.</p></header>\
         <main id=\"main\"><template id=\"B:0\"></template><div class=\"skeleton\" aria-hidden=\"true\"><div></div></div>\
         <div hidden id=\"S:1\"><article><h1>Streamed Article</h1>\
         <p>The real article body contains substantial technical explanation about the topic with several sentences of meaningful content that should be captured instead of chrome.</p>\
         <p>More detail in a second paragraph continues the discussion with enough words to remain clearly usable.</p>\
         </article></div><script src=\"/app.js\"></script><script src=\"/other.js\"></script></main>\
         <footer><p>Copyright 2026 Example. All rights reserved. Contact us for more information about our organization and policies.</p></footer>\
         </body></html>"
    );
    let served = html.clone();
    let server = Server::new(move |req| match req.path.as_str() {
        "/streamed" => Response::html(served.clone()),
        _ => Response::new(404).without_content_type(),
    });
    let dir = TestDir::new("streamed-shell");

    let dest = dir.join("no-render");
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
            &server.url("/streamed"),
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
    assert_eq!(entry["status"], "complete", "{entry}");
    assert_eq!(entry["warnings"], 1, "{entry}");
    let (_, metadata, _) = read_bundle_index(&dest, &report);
    assert_eq!(metadata["warnings"][0]["code"], "render_skipped");

    #[cfg(feature = "browser")]
    {
        let dest = dir.join("auto");
        let run = run_json(
            &dir,
            &dest,
            &["--retries", "0", &server.url("/streamed")],
            true,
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
        assert_eq!(entry["status"], "partial", "{entry}");
        assert_eq!(entry["warnings"], 1, "{entry}");
        let (_, metadata, _) = read_bundle_index(&dest, &report);
        assert_eq!(metadata["fetch"]["mode"], "http");
        assert_eq!(metadata["warnings"][0]["code"], "render_fallback_failed");
    }
}
