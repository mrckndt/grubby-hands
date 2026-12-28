#![cfg(feature = "browser")]

//! Opt-in real-browser acceptance tests through the CLI process seam.
//!
//! These tests require Playwright browsers installed via:
//! `grubby-hands install-browser chromium` (and firefox/webkit for engine tests).
//! They are ignored in the normal test suite; run explicitly with `--ignored`.

mod common;

use std::fs;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, Instant};

use common::*;

#[test]
#[ignore = "requires installed Playwright chromium; run `grubby-hands install-browser chromium` first"]
fn auto_js_shell_fallback_captures_rendered_dom_and_content_image() {
    let png = b"\x89PNG\r\n\x1a\nrendered-image".to_vec();
    let png_for_handler = png.clone();
    let server = Server::new(move |req| match req.path.as_str() {
        "/app" => Response::html(
            r#"<!DOCTYPE html><html><head><title>Client App</title></head><body>
            <div id="root"></div>
            <script>
              document.addEventListener('DOMContentLoaded', function () {
                document.getElementById('root').innerHTML =
                  '<article><h1>Rendered App</h1>' +
                  '<p>Rendered client-side documentation content with enough technical prose for extraction.</p>' +
                  '<p><img src="/img/rendered.png" alt="Rendered image"></p></article>';
              });
            </script>
            </body></html>"#,
        ),
        "/img/rendered.png" => Response::new(200)
            .with_header("Content-Type", "image/png")
            .with_body(png_for_handler.clone()),
        _ => Response::new(404).without_content_type(),
    });
    let dir = TestDir::new("real-browser-auto");
    let dest = dir.join("dest");
    let url = server.url("/app");
    let run = run_cli(
        &[
            "--dir",
            dest.to_str().unwrap(),
            "--json",
            "--delay",
            "0",
            "--retries",
            "0",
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
    let entry = &report["entries"][0];
    assert_eq!(entry["status"], "complete", "{entry}");
    assert_eq!(entry["retained"], false);
    let bundle = dest.join(entry["bundle"].as_str().unwrap());
    let (index_text, metadata, _) = read_bundle(&bundle);
    assert_eq!(metadata["fetch"]["mode"], "browser");
    assert_eq!(metadata["fetch"]["browser"], "chromium");
    assert_eq!(metadata["fetch"]["render_reason"], "js_shell");
    assert_eq!(metadata["http_status"], 200);
    let raw = fs::read_to_string(bundle.join("raw.html")).unwrap();
    assert!(raw.contains("Rendered App"), "{raw}");
    // Serialized rendered DOM keeps the original <script> element, so assert on the
    // DOM that the script inserted into #root instead of looking for script absence.
    assert!(
        raw.contains(r#"<div id="root"><article>"#),
        "raw.html must contain the rendered DOM inside #root: {raw}"
    );
    assert!(
        index_text.contains("Rendered App") || index_text.contains("Rendered client-side"),
        "{index_text}"
    );
    let assets = metadata["assets"].as_array().unwrap();
    assert_eq!(assets.len(), 1);
    assert_eq!(assets[0]["url"], server.url("/img/rendered.png"));
    let saved = fs::read(bundle.join(assets[0]["path"].as_str().unwrap())).unwrap();
    assert_eq!(saved, png);
    assert!(server.logs().iter().any(|log| {
        log.path == "/app"
            && log
                .user_agent
                .as_deref()
                .is_some_and(|ua| !ua.starts_with("grubby-hands"))
    }));
}

#[test]
#[ignore = "requires installed Playwright chromium; run `grubby-hands install-browser chromium` first"]
fn forced_render_skips_http_prefetch_and_records_forced() {
    let server = Server::new(|req| match req.path.as_str() {
        "/page" => Response::html(article_html("Static Page", "")),
        _ => Response::new(404).without_content_type(),
    });
    let dir = TestDir::new("real-browser-forced");
    let dest = dir.join("dest");
    let url = server.url("/page");
    let run = run_cli(
        &[
            "--dir",
            dest.to_str().unwrap(),
            "--json",
            "--render",
            "--delay",
            "0",
            "--retries",
            "0",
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
    let entry = &report["entries"][0];
    assert_eq!(entry["status"], "complete", "{entry}");
    let bundle = dest.join(entry["bundle"].as_str().unwrap());
    let metadata = read_json(&bundle.join("metadata.json"));
    assert_eq!(metadata["fetch"]["mode"], "browser");
    assert_eq!(metadata["fetch"]["browser"], "chromium");
    assert_eq!(metadata["fetch"]["render_reason"], "forced");
    assert_eq!(metadata["http_status"], 200);
    assert_eq!(metadata["final_url"], url);
    let logs = server.logs();
    assert!(!logs.is_empty(), "browser should have requested the page");
    assert!(
        logs.iter().all(|log| log
            .user_agent
            .as_deref()
            .is_some_and(|ua| !ua.starts_with("grubby-hands"))),
        "forced render must not make a plain HTTP pre-fetch: {logs:#?}"
    );
}

#[test]
#[ignore = "requires installed Playwright chromium; run `grubby-hands install-browser chromium` first"]
fn browser_outcome_hard_failures_have_no_http_fallback() {
    let server = Server::new(|req| match req.path.as_str() {
        "/notfound" => Response::new(404)
            .with_header("Content-Type", "text/html")
            .with_body(b"<html><body><h1>Not found</h1></body></html>".to_vec()),
        "/markdown" => Response::new(200)
            .with_header("Content-Type", "text/markdown")
            .with_body(b"# plain markdown document body".to_vec()),
        "/empty" => Response::html(
            "<!DOCTYPE html><html><head><title>Empty</title></head><body></body></html>",
        ),
        _ => Response::new(404).without_content_type(),
    });
    let dir = TestDir::new("real-browser-hard-failures");
    let cases = [
        ("/notfound", "http_status"),
        ("/markdown", "unsupported_media_type"),
        ("/empty", "no_usable_content"),
    ];
    for (index, (path, expected_code)) in cases.iter().enumerate() {
        let dest = dir.join(&format!("dest-{index}"));
        let run = run_cli(
            &[
                "--dir",
                dest.to_str().unwrap(),
                "--json",
                "--render",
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
            entry["bundle"],
            serde_json::Value::Null,
            "path {path}: {entry}"
        );
        assert_eq!(entry["retained"], false);
        assert_eq!(
            entry["error"]["code"], *expected_code,
            "path {path}: {entry}"
        );
        match *path {
            "/notfound" => {
                assert_eq!(entry["error"]["http_status"], 404);
                assert_eq!(
                    entry["error"]["diagnostics"]["content_type"], "text/html",
                    "{entry}"
                );
                assert!(
                    entry["error"]["diagnostics"].get("title").is_none(),
                    "{entry}"
                );
            }
            "/markdown" => {
                assert_eq!(
                    entry["error"]["diagnostics"]["content_type"], "text/markdown",
                    "{entry}"
                );
                assert!(
                    entry["error"]["diagnostics"].get("title").is_none(),
                    "{entry}"
                );
            }
            "/empty" => {
                assert_eq!(entry["error"]["diagnostics"]["title"], "Empty", "{entry}");
                assert_eq!(
                    entry["error"]["diagnostics"]["content_type"], "text/html; charset=utf-8",
                    "{entry}"
                );
                assert!(
                    entry["error"]["message"]
                        .as_str()
                        .unwrap()
                        .contains("Empty"),
                    "{entry}"
                );
            }
            _ => unreachable!(),
        }
        let bundle_dirs: Vec<_> = fs::read_dir(&dest)
            .unwrap()
            .filter_map(Result::ok)
            .filter(|e| e.file_name().to_string_lossy().starts_with("127.0.0.1-"))
            .collect();
        assert!(bundle_dirs.is_empty(), "path {path} must leave no bundle");
    }
}

#[test]
#[ignore = "requires installed Playwright chromium; run `grubby-hands install-browser chromium` first"]
fn forced_render_detects_bot_challenges_and_never_commits_them() {
    const CHALLENGE_BODY: &str = "<!DOCTYPE html><html><head><title>Just a moment...</title></head><body><article><h1>Checking your browser</h1><p>Checking if the site connection is secure. Enable JavaScript and cookies to continue.</p><p>This challenge interstitial has enough prose that extraction could otherwise treat it as content.</p></article></body></html>";
    let server = Server::new(move |req| {
        match req.path.as_str() {
        "/title-403" => Response::new(403)
            .with_header("Content-Type", "text/html; charset=utf-8")
            .with_body(CHALLENGE_BODY.as_bytes().to_vec()),
        "/header-403" => Response::new(403)
            .with_header("Content-Type", "text/html")
            .with_header("cf-mitigated", "challenge")
            .with_body(
                b"<html><head><title>Checking</title></head><body>verify</body></html>".to_vec(),
            ),
        "/header-200" => Response::new(200)
            .with_header("Content-Type", "text/html; charset=utf-8")
            .with_header("cf-mitigated", "challenge")
            .with_body(CHALLENGE_BODY.as_bytes().to_vec()),
        "/waf-202" => Response::new(202)
            .with_header("Content-Type", "text/html")
            .with_header("x-amzn-waf-action", "captcha")
            .with_body(Vec::new()),
        "/plain-403" => Response::new(403)
            .with_header("Content-Type", "text/html; charset=utf-8")
            .with_body(
                b"<html><head><title>Access denied</title></head><body>no</body></html>".to_vec(),
            ),
        "/svg-title-403" => Response::new(403)
            .with_header("Content-Type", "text/html; charset=utf-8")
            .with_body(
                b"<!DOCTYPE html><html><head></head><body><svg><title>Just a moment...</title></svg><p>Forbidden</p></body></html>".to_vec(),
            ),
        _ => Response::new(404).without_content_type(),
    }
    });
    let dir = TestDir::new("real-browser-challenges");
    let dest = dir.join("dest");
    let cases = [
        ("/title-403", 403, "title", None, Some("Just a moment...")),
        (
            "/header-403",
            403,
            "header",
            Some(("cf-mitigated", "challenge")),
            Some("Checking"),
        ),
        (
            "/header-200",
            200,
            "header",
            Some(("cf-mitigated", "challenge")),
            Some("Just a moment..."),
        ),
        (
            "/waf-202",
            202,
            "header",
            Some(("x-amzn-waf-action", "captcha")),
            None,
        ),
    ];
    for (path, status, kind, header, title) in cases {
        let run = run_cli(
            &[
                "--dir",
                dest.to_str().unwrap(),
                "--json",
                "--render",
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
            entry["bundle"],
            serde_json::Value::Null,
            "path {path}: {entry}"
        );
        assert_eq!(entry["retained"], false, "path {path}: {entry}");
        let error = &entry["error"];
        assert_eq!(error["code"], "bot_challenge", "path {path}: {error}");
        assert_eq!(error["http_status"], status, "path {path}: {error}");
        assert!(
            error["message"]
                .as_str()
                .unwrap()
                .contains("human browser check"),
            "path {path}: {error}"
        );
        let diagnostics = &error["diagnostics"];
        assert!(
            diagnostics["content_type"].is_string(),
            "path {path}: {diagnostics}"
        );
        assert_eq!(
            diagnostics["challenge_signal"]["kind"], kind,
            "path {path}: {diagnostics}"
        );
        if let Some((name, value)) = header {
            assert_eq!(
                diagnostics["challenge_signal"]["name"], name,
                "{diagnostics}"
            );
            assert_eq!(
                diagnostics["challenge_signal"]["value"], value,
                "{diagnostics}"
            );
            assert!(
                error["message"].as_str().unwrap().contains(name),
                "path {path}: {error}"
            );
        }
        match title {
            Some(title) => {
                assert_eq!(diagnostics["title"], title, "path {path}: {diagnostics}");
                assert!(
                    error["message"].as_str().unwrap().contains(title),
                    "path {path}: {error}"
                );
            }
            None => assert!(
                diagnostics.get("title").is_none(),
                "path {path}: {diagnostics}"
            ),
        }
    }
    let bundle_dirs: Vec<_> = fs::read_dir(&dest)
        .unwrap()
        .filter_map(Result::ok)
        .filter(|e| e.file_name().to_string_lossy().starts_with("127.0.0.1-"))
        .collect();
    assert!(
        bundle_dirs.is_empty(),
        "challenge pages must leave no bundle"
    );

    let run = run_cli(
        &[
            "--dir",
            dest.to_str().unwrap(),
            "--json",
            "--render",
            "--delay",
            "0",
            "--retries",
            "0",
            &server.url("/plain-403"),
        ],
        dir.path(),
    );
    assert_eq!(run.code(), 1);
    let report = run.json();
    let error = &report["entries"][0]["error"];
    assert_eq!(error["code"], "http_status", "{error}");
    assert_eq!(error["http_status"], 403, "{error}");
    assert_eq!(error["diagnostics"]["title"], "Access denied", "{error}");
    assert_eq!(
        error["diagnostics"]["content_type"], "text/html; charset=utf-8",
        "{error}"
    );
    assert!(error["message"].as_str().unwrap().contains("Access denied"));

    // An SVG <title> is not an HTML document title, so it is not reported or treated
    // as a challenge on the browser capture path either.
    let run = run_cli(
        &[
            "--dir",
            dest.to_str().unwrap(),
            "--json",
            "--render",
            "--delay",
            "0",
            "--retries",
            "0",
            &server.url("/svg-title-403"),
        ],
        dir.path(),
    );
    assert_eq!(run.code(), 1);
    let report = run.json();
    let error = &report["entries"][0]["error"];
    assert_eq!(error["code"], "http_status", "{error}");
    assert_eq!(error["http_status"], 403, "{error}");
    assert!(
        error["diagnostics"].get("title").is_none(),
        "path /svg-title-403: {error}"
    );
    assert!(
        error["diagnostics"].get("challenge_signal").is_none(),
        "path /svg-title-403: {error}"
    );
}

#[test]
#[ignore = "requires installed Playwright chromium; run `grubby-hands install-browser chromium` first"]
fn post_load_navigation_validates_latest_response_status_and_media_type() {
    fn initial_page(target: &str) -> String {
        format!(
            r#"<!DOCTYPE html><html><head><title>Initial Page</title></head><body>
            <div id="root"></div>
            <script>
              window.addEventListener('load', function () {{
                setInterval(function () {{ document.body.setAttribute('data-tick', String(Date.now())); }}, 50);
                setTimeout(function () {{ location.href = '{target}'; }}, 250);
              }});
            </script>
            <p>Fallback paragraph with short meaningful prose.</p>
            </body></html>"#
        )
    }
    let final_404 = "<!DOCTYPE html><html><head><title>Missing Final</title></head><body>\
        <main><article><h1>Missing Final</h1><p>This readable error document has enough prose to pass extraction if stale status metadata were trusted instead of the final navigation response.</p></article></main></body></html>";
    let final_markdown =
        "# Markdown final document with prose that Seed refetch rejects as markdown media";
    let server = Server::new(move |req| match req.path.as_str() {
        "/nav-404/initial" => Response::html(initial_page("/nav-404/final")),
        "/nav-404/final" => Response::html(final_404).with_status(404),
        "/nav-markdown/initial" => Response::html(initial_page("/nav-markdown/final")),
        "/nav-markdown/final" => Response::new(200)
            .with_header("Content-Type", "text/markdown; charset=utf-8")
            .with_body(final_markdown.as_bytes().to_vec()),
        _ => Response::new(404).without_content_type(),
    });
    let dir = TestDir::new("real-browser-post-load-navigation");
    let mut case_index = 0usize;
    for (initial_path, final_path, expected_code, expected_status) in [
        (
            "/nav-404/initial",
            "/nav-404/final",
            "http_status",
            Some(404u16),
        ),
        (
            "/nav-markdown/initial",
            "/nav-markdown/final",
            "unsupported_media_type",
            None,
        ),
    ] {
        for forced in [false, true] {
            let dest = dir.join(&format!("dest-{case_index}"));
            case_index += 1;
            let mut args = vec![
                "--dir",
                dest.to_str().unwrap(),
                "--json",
                "--delay",
                "0",
                "--retries",
                "0",
            ];
            if forced {
                args.push("--render");
            }
            let url = server.url(initial_path);
            args.push(&url);
            let run = run_cli(&args, dir.path());
            assert_eq!(
                run.code(),
                1,
                "path {initial_path} forced {forced}\nstdout:\n{}\nstderr:\n{}",
                run.stdout,
                run.stderr
            );
            let report = run.json();
            let entry = &report["entries"][0];
            assert_eq!(
                entry["status"], "failed",
                "path {initial_path} forced {forced}: {entry}"
            );
            assert_eq!(
                entry["bundle"],
                serde_json::Value::Null,
                "path {initial_path} forced {forced}: {entry}"
            );
            assert_eq!(entry["retained"], false);
            assert_eq!(entry["warnings"], 0);
            assert_eq!(
                entry["error"]["code"], expected_code,
                "path {initial_path} forced {forced}: {entry}"
            );
            match expected_status {
                Some(status) => assert_eq!(
                    entry["error"]["http_status"], status,
                    "path {initial_path} forced {forced}: {entry}"
                ),
                None => assert!(
                    entry["error"].get("http_status").is_none(),
                    "path {initial_path} forced {forced}: {entry}"
                ),
            }
            assert_eq!(
                entry["final_url"],
                server.url(final_path),
                "path {initial_path} forced {forced}: {entry}"
            );
            let bundle_dirs: Vec<_> = fs::read_dir(&dest)
                .unwrap()
                .filter_map(Result::ok)
                .filter(|e| e.file_name().to_string_lossy().starts_with("127.0.0.1-"))
                .collect();
            assert!(
                bundle_dirs.is_empty(),
                "path {initial_path} forced {forced} must leave no bundle"
            );
            assert!(
                server.logs().iter().any(|log| {
                    log.path == final_path
                        && log
                            .user_agent
                            .as_deref()
                            .is_some_and(|ua| !ua.starts_with("grubby-hands"))
                }),
                "final document must be loaded by the browser for {final_path}"
            );
        }
    }
}

#[test]
#[ignore = "requires installed Playwright chromium; run `grubby-hands install-browser chromium` first"]
fn history_api_url_changes_keep_document_response_status_validation() {
    let long_text = "This rendered application content has enough technical prose to be extracted as a usable article by Readability. ".repeat(4);
    let page = format!(
        r#"<!DOCTYPE html><html><head><title>SPA PushState</title></head><body>
        <div id="root"></div>
        <script>
          window.addEventListener('load', function () {{
            setInterval(function () {{ document.body.setAttribute('data-tick', String(Date.now())); }}, 50);
            history.pushState({{}}, '', '/dashboard/overview');
            document.getElementById('root').innerHTML = '<main><article><h1>SPA PushState</h1><p>{long_text}</p></article></main>';
          }});
        </script>
        </body></html>"#
    );
    let server = Server::new(move |req| match req.path.as_str() {
        "/spa-200" => Response::html(page.clone()),
        "/spa-404" => Response::html(page.clone()).with_status(404),
        _ => Response::new(404).without_content_type(),
    });
    let dir = TestDir::new("real-browser-history-api");

    let dest = dir.join("spa-404");
    let run = run_cli(
        &[
            "--dir",
            dest.to_str().unwrap(),
            "--json",
            "--render",
            "--delay",
            "0",
            "--retries",
            "0",
            &server.url("/spa-404"),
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
    assert_eq!(entry["bundle"], serde_json::Value::Null, "{entry}");
    assert_eq!(entry["error"]["code"], "http_status", "{entry}");
    assert_eq!(entry["error"]["http_status"], 404, "{entry}");
    assert_eq!(
        entry["final_url"],
        server.url("/dashboard/overview"),
        "{entry}"
    );
    let bundle_dirs: Vec<_> = fs::read_dir(&dest)
        .unwrap()
        .filter_map(Result::ok)
        .filter(|e| e.file_name().to_string_lossy().starts_with("127.0.0.1-"))
        .collect();
    assert!(bundle_dirs.is_empty(), "404 SPA must leave no bundle");

    let dest = dir.join("spa-200");
    let run = run_cli(
        &[
            "--dir",
            dest.to_str().unwrap(),
            "--json",
            "--render",
            "--delay",
            "0",
            "--retries",
            "0",
            &server.url("/spa-200"),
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
    assert_eq!(
        entry["final_url"],
        server.url("/dashboard/overview"),
        "{entry}"
    );
    let bundle = dest.join(entry["bundle"].as_str().unwrap());
    let metadata = read_json(&bundle.join("metadata.json"));
    assert_eq!(metadata["http_status"], 200, "{metadata}");
    assert_eq!(metadata["fetch"]["mode"], "browser", "{metadata}");
    assert_eq!(metadata["fetch"]["render_reason"], "forced", "{metadata}");
}

#[test]
#[ignore = "requires installed Playwright chromium; run `grubby-hands install-browser chromium` first"]
fn forced_render_credential_bearing_final_url_fails_credentials_in_url() {
    let server = Server::new(|req| match req.path.as_str() {
        "/cred" => {
            let host = req.header("host").unwrap_or("127.0.0.1").to_string();
            Response::redirect(302, &format!("http://user:pass@{host}/final"))
        }
        "/final" => Response::html(article_html("Static Page", "")),
        _ => Response::new(404).without_content_type(),
    });
    let dir = TestDir::new("real-browser-credentials");
    let dest = dir.join("dest");
    let run = run_cli(
        &[
            "--dir",
            dest.to_str().unwrap(),
            "--json",
            "--render",
            "--delay",
            "0",
            "--retries",
            "0",
            &server.url("/cred"),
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
    assert_eq!(entry["bundle"], serde_json::Value::Null);
    assert_eq!(entry["retained"], false);
    assert_eq!(entry["error"]["code"], "credentials_in_url", "{entry}");
}

#[test]
#[ignore = "requires installed Playwright chromium; run `grubby-hands install-browser chromium` first"]
fn forced_render_failure_retains_prior_bundle_without_http_fallback() {
    let call = Arc::new(AtomicUsize::new(0));
    let call_for_server = call.clone();
    let server = Server::new(move |req| match req.path.as_str() {
        "/retain" => {
            let n = call_for_server.fetch_add(1, Ordering::SeqCst);
            if n == 0 {
                Response::html(article_html("Static Page", ""))
            } else {
                Response::new(404)
                    .with_header("Content-Type", "text/html")
                    .with_body(b"<html><body><h1>Gone</h1></body></html>".to_vec())
            }
        }
        _ => Response::new(404).without_content_type(),
    });
    let dir = TestDir::new("real-browser-retain");
    let dest = dir.join("dest");
    let url = server.url("/retain");
    // Seed a prior complete bundle via HTTP-only capture.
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
    let bundle_name = report["entries"][0]["bundle"].as_str().unwrap().to_string();
    let bundle_path = dest.join(&bundle_name);
    let snapshot = fs::read(bundle_path.join("index.md")).unwrap();
    let raw_snapshot = fs::read(bundle_path.join("raw.html")).unwrap();

    let run = run_cli(
        &[
            "--dir",
            dest.to_str().unwrap(),
            "--json",
            "--render",
            "--delay",
            "0",
            "--retries",
            "0",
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
    let report = run.json();
    let entry = &report["entries"][0];
    assert_eq!(entry["status"], "failed", "{entry}");
    assert_eq!(entry["bundle"], bundle_name);
    assert_eq!(entry["retained"], true);
    assert_eq!(entry["warnings"], 0);
    assert_eq!(entry["error"]["code"], "http_status", "{entry}");
    assert_eq!(entry["error"]["http_status"], 404);
    assert_eq!(fs::read(bundle_path.join("index.md")).unwrap(), snapshot);
    assert_eq!(
        fs::read(bundle_path.join("raw.html")).unwrap(),
        raw_snapshot
    );
}

#[test]
#[ignore = "requires installed Playwright chromium; run `grubby-hands install-browser chromium` first"]
fn navigation_timeout_fails_while_settle_expiry_captures_current_dom() {
    let server = Server::new(|req| match req.path.as_str() {
        "/hang" => {
            Response::html(article_html("Static Page", "")).with_delay(Duration::from_secs(5))
        }
        "/settle" => Response::html(
            r#"<!DOCTYPE html><html><head><title>Settle</title></head><body><main><article><h1>Settle Page</h1>
            <p>Initial rendered content with enough technical prose for extraction while a timer keeps changing the DOM.</p>
            <script>setInterval(function () { document.body.setAttribute('data-tick', String(Date.now())); }, 50);</script>
            </article></main></body></html>"#,
        ),
        _ => Response::new(404).without_content_type(),
    });
    let dir = TestDir::new("real-browser-settle");

    let dest = dir.join("timeout");
    let run = run_cli(
        &[
            "--dir",
            dest.to_str().unwrap(),
            "--json",
            "--render",
            "--timeout",
            "300ms",
            "--delay",
            "0",
            "--retries",
            "0",
            &server.url("/hang"),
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
    assert_eq!(entry["error"]["code"], "browser_capture_failed", "{entry}");
    let message = entry["error"]["message"].as_str().unwrap();
    assert!(message.contains("chromium"), "{message}");
    assert!(
        message.contains("grubby-hands install-browser chromium"),
        "{message}"
    );

    let dest = dir.join("settle");
    let start = Instant::now();
    let run = run_cli(
        &[
            "--dir",
            dest.to_str().unwrap(),
            "--json",
            "--render",
            "--timeout",
            "5s",
            "--delay",
            "0",
            "--retries",
            "0",
            &server.url("/settle"),
        ],
        dir.path(),
    );
    let elapsed = start.elapsed();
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
    let bundle = dest.join(entry["bundle"].as_str().unwrap());
    let metadata = read_json(&bundle.join("metadata.json"));
    assert_eq!(metadata["fetch"]["mode"], "browser");
    assert_eq!(metadata["fetch"]["render_reason"], "forced");
    let raw = fs::read_to_string(bundle.join("raw.html")).unwrap();
    assert!(raw.contains("Settle Page"), "{raw}");
    assert!(
        raw.contains("data-tick"),
        "settle expiry should capture the current DOM: {raw}"
    );
    assert!(
        elapsed >= Duration::from_millis(1200),
        "settle bound should have waited: {elapsed:?}"
    );
}

#[test]
#[ignore = "requires installed Playwright chromium; run `grubby-hands install-browser chromium` first"]
fn forced_render_oversized_rendered_dom_fails_body_too_large() {
    let server = Server::new(|req| match req.path.as_str() {
        "/big-dom" => Response::html(
            r#"<!DOCTYPE html><html><head><title>Big DOM</title></head><body>
            <main><article><h1>Big DOM</h1><p>Initial small server HTML.</p></article></main>
            <script>
              var target = document.createElement('div');
              target.id = 'huge';
              target.textContent = 'x'.repeat(9 * 1024 * 1024);
              document.body.appendChild(target);
            </script>
            </body></html>"#,
        ),
        _ => Response::new(404).without_content_type(),
    });
    let dir = TestDir::new("real-browser-oversize");
    let dest = dir.join("dest");
    let run = run_cli(
        &[
            "--dir",
            dest.to_str().unwrap(),
            "--json",
            "--render",
            "--delay",
            "0",
            "--retries",
            "0",
            &server.url("/big-dom"),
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
    assert_eq!(entry["bundle"], serde_json::Value::Null);
    assert_eq!(entry["retained"], false);
    assert_eq!(entry["error"]["code"], "body_too_large", "{entry}");
    assert!(
        server.logs().iter().any(|log| {
            log.path == "/big-dom"
                && log
                    .user_agent
                    .as_deref()
                    .is_some_and(|ua| !ua.starts_with("grubby-hands"))
        }),
        "oversized DOM must come from a browser capture"
    );
}

#[test]
#[ignore = "requires installed Playwright chromium; run `grubby-hands install-browser chromium` first"]
fn auto_browser_final_url_outside_http_fails_without_http_fallback() {
    let server = Server::new(|req| match req.path.as_str() {
        "/redirect-away" => Response::html(
            r#"<!DOCTYPE html><html><head><title>Redirect Away</title></head><body>
            <div id="root"></div>
            <script>
              window.addEventListener('load', function () {
                setInterval(function () { document.body.setAttribute('data-tick', String(Date.now())); }, 50);
                setTimeout(function () { location.href = 'about:blank'; }, 300);
              });
            </script>
            <p>Fallback paragraph with short meaningful prose.</p>
            </body></html>"#,
        ),
        _ => Response::new(404).without_content_type(),
    });
    let dir = TestDir::new("real-browser-final-url");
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
            &server.url("/redirect-away"),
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
    assert_eq!(entry["bundle"], serde_json::Value::Null);
    assert_eq!(entry["retained"], false);
    assert_eq!(entry["error"]["code"], "non_http_url", "{entry}");
    let logs = server.logs();
    assert!(
        logs.iter().any(|log| log.path == "/redirect-away"
            && log
                .user_agent
                .as_deref()
                .is_some_and(|ua| ua.starts_with("grubby-hands"))),
        "auto mode must perform the HTTP pre-fetch: {logs:#?}"
    );
    assert!(
        logs.iter().any(|log| log.path == "/redirect-away"
            && log
                .user_agent
                .as_deref()
                .is_some_and(|ua| !ua.starts_with("grubby-hands"))),
        "auto mode must use the browser for the JS shell: {logs:#?}"
    );
}

#[test]
#[ignore = "requires installed Playwright chromium; run `grubby-hands install-browser chromium` first"]
fn auto_browser_hard_failure_does_not_fall_back_to_usable_http() {
    let server = Server::new(|req| match req.path.as_str() {
        "/clear" => Response::html(
            r#"<!DOCTYPE html><html><head><title>Clear</title></head><body>
            <div id="root"></div>
            <script>
              window.addEventListener('load', function () {
                setTimeout(function () { document.body.innerHTML = ''; }, 10);
              });
            </script>
            <p>Fallback paragraph with short meaningful prose.</p>
            </body></html>"#,
        ),
        _ => Response::new(404).without_content_type(),
    });
    let dir = TestDir::new("real-browser-auto-hard");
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
            &server.url("/clear"),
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
    assert_eq!(entry["bundle"], serde_json::Value::Null);
    assert_eq!(entry["retained"], false);
    assert_eq!(entry["warnings"], 0);
    assert_eq!(entry["error"]["code"], "no_usable_content", "{entry}");
    assert!(
        server.logs().iter().any(|log| {
            log.path == "/clear"
                && log
                    .user_agent
                    .as_deref()
                    .is_some_and(|ua| !ua.starts_with("grubby-hands"))
        }),
        "hard browser failure must come from a browser capture"
    );
}

#[test]
#[ignore = "requires installed Playwright chromium; run `grubby-hands install-browser chromium` first"]
fn browser_captures_use_fresh_contexts_sequentially() {
    let server = Server::new(|req| match req.path.as_str() {
        "/set-cookie" => Response::html(
            r#"<!DOCTYPE html><html><head><title>Set Cookie</title></head><body><main><article><h1>Set Cookie</h1>
            <p>This page sets a cookie to verify browser context isolation between captures in the same run.</p>
            <script>document.cookie = 'grubby_test=1; path=/';</script></article></main></body></html>"#,
        ),
        "/read-cookie" => Response::html(
            r#"<!DOCTYPE html><html><head><title>Read Cookie</title></head><body><main><article><h1>Read Cookie</h1>
            <p id="cookie-out">initial</p>
            <p>This page reads document.cookie after load to verify fresh contexts do not share state.</p>
            <script>document.getElementById('cookie-out').textContent = 'cookie=' + document.cookie;</script></article></main></body></html>"#,
        ),
        _ => Response::new(404).without_content_type(),
    });
    let dir = TestDir::new("real-browser-contexts");
    let dest = dir.join("dest");
    let run = run_cli(
        &[
            "--dir",
            dest.to_str().unwrap(),
            "--json",
            "--render",
            "--delay",
            "0",
            "--retries",
            "0",
            &server.url("/set-cookie"),
            &server.url("/read-cookie"),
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
    let entries = report["entries"].as_array().unwrap();
    assert_eq!(entries.len(), 2);
    for entry in entries {
        assert_eq!(entry["status"], "complete", "{entry}");
        assert_eq!(entry["retained"], false);
    }
    let second_bundle = dest.join(entries[1]["bundle"].as_str().unwrap());
    let raw = fs::read_to_string(second_bundle.join("raw.html")).unwrap();
    assert!(raw.contains("cookie="), "{raw}");
    assert!(
        !raw.contains("grubby_test=1"),
        "fresh context must not see cookie from first capture: {raw}"
    );
    let logs = server.logs();
    assert_eq!(
        logs.len(),
        2,
        "each forced capture navigates once: {logs:#?}"
    );
    assert_eq!(
        max_overlap(&logs),
        1,
        "browser captures and their host gate must stay sequential: {logs:#?}"
    );
}

#[test]
#[ignore = "opt-in: requires installed firefox; run `grubby-hands install-browser firefox` first"]
fn forced_render_firefox_records_engine() {
    let server = Server::new(|_| Response::html(article_html("Static Page", "")));
    let dir = TestDir::new("real-browser-firefox");
    let dest = dir.join("dest");
    let run = run_cli(
        &[
            "--dir",
            dest.to_str().unwrap(),
            "--json",
            "--render",
            "--browser",
            "firefox",
            "--delay",
            "0",
            "--retries",
            "0",
            &server.url("/page"),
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
    let bundle = dest.join(entry["bundle"].as_str().unwrap());
    let metadata = read_json(&bundle.join("metadata.json"));
    assert_eq!(metadata["fetch"]["mode"], "browser");
    assert_eq!(metadata["fetch"]["browser"], "firefox");
    assert_eq!(metadata["fetch"]["render_reason"], "forced");
}

#[test]
#[ignore = "opt-in: requires installed webkit; run `grubby-hands install-browser webkit` first"]
fn forced_render_webkit_records_engine() {
    let server = Server::new(|_| Response::html(article_html("Static Page", "")));
    let dir = TestDir::new("real-browser-webkit");
    let dest = dir.join("dest");
    let run = run_cli(
        &[
            "--dir",
            dest.to_str().unwrap(),
            "--json",
            "--render",
            "--browser",
            "webkit",
            "--delay",
            "0",
            "--retries",
            "0",
            &server.url("/page"),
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
    let bundle = dest.join(entry["bundle"].as_str().unwrap());
    let metadata = read_json(&bundle.join("metadata.json"));
    assert_eq!(metadata["fetch"]["mode"], "browser");
    assert_eq!(metadata["fetch"]["browser"], "webkit");
    assert_eq!(metadata["fetch"]["render_reason"], "forced");
}

#[test]
#[ignore = "opt-in: requires installed webkit; run `grubby-hands install-browser webkit` first"]
fn forced_render_webkit_captures_landing_after_immediate_meta_refresh() {
    let prose = "This realistic technical article paragraph has enough readable prose for \
        readability extraction to keep it as the main content of the page, with details \
        about compilers, runtimes, and packaging. ";
    let refresh = format!(
        r#"<!DOCTYPE html><html><head><title>Refresh Start</title>
        <meta http-equiv="refresh" content="0; url=/landing"></head><body><main><article>
        <h1>Start</h1><p>{prose}</p></article></main></body></html>"#
    );
    let landing = format!(
        r#"<!DOCTYPE html><html><head><title>Landing Page</title></head><body><main><article>
        <h1>Landing Page</h1><p>{prose}</p>
        <p>Landed after the immediate meta refresh with complete readable content.</p>
        </article></main></body></html>"#
    );
    let server = Server::new(move |req| match req.path.as_str() {
        "/refresh" => Response::html(refresh.clone()),
        "/landing" => Response::html(landing.clone()),
        _ => Response::new(404).without_content_type(),
    });
    let dir = TestDir::new("real-browser-webkit-meta-refresh");
    let dest = dir.join("dest");
    let run = run_cli(
        &[
            "--dir",
            dest.to_str().unwrap(),
            "--json",
            "--render",
            "--browser",
            "webkit",
            "--delay",
            "0",
            "--retries",
            "0",
            &server.url("/refresh"),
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
    assert_eq!(entry["final_url"], server.url("/landing"), "{entry}");
    let bundle = dest.join(entry["bundle"].as_str().unwrap());
    let metadata = read_json(&bundle.join("metadata.json"));
    assert_eq!(metadata["fetch"]["mode"], "browser", "{metadata}");
    assert_eq!(metadata["fetch"]["browser"], "webkit", "{metadata}");
    assert_eq!(metadata["final_url"], server.url("/landing"), "{metadata}");
    assert_eq!(metadata["http_status"], 200, "{metadata}");
    let raw = fs::read_to_string(bundle.join("raw.html")).unwrap();
    assert!(raw.contains("Landing Page"), "{raw}");
    assert!(
        raw.contains("Landed after the immediate meta refresh"),
        "{raw}"
    );
    assert!(!raw.contains("Refresh Start"), "{raw}");
}

#[test]
#[ignore = "opt-in: requires installed Playwright chromium; runs the installer and smoke test"]
fn install_browser_cli_succeeds_and_smoke_tests() {
    let dir = TestDir::new("real-browser-install");
    let run = run_cli(&["install-browser", "chromium"], dir.path());
    assert_eq!(
        run.code(),
        0,
        "stdout:\n{}\nstderr:\n{}",
        run.stdout,
        run.stderr
    );
    assert!(
        run.stdout
            .contains("installed chromium and verified headless launch"),
        "stdout:\n{}\nstderr:\n{}",
        run.stdout,
        run.stderr
    );
}

#[test]
#[ignore = "requires installed Playwright browsers"]
fn missing_engine_outcome_uses_empty_browser_cache() {
    let server = Server::new(|_| Response::html(article_html("Static Page", "")));
    let dir = TestDir::new("real-browser-missing");
    let dest = dir.join("dest");
    let run = run_json(
        &dir,
        &dest,
        &["--render", "--retries", "0", &server.url("/page")],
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
    assert_eq!(entry["error"]["code"], "browser_missing");
    assert!(
        entry["error"]["message"]
            .as_str()
            .unwrap()
            .contains("grubby-hands install-browser chromium")
    );
    assert!(
        server.logs().is_empty(),
        "missing engine should fail before HTTP navigation"
    );
}

#[test]
#[ignore = "requires installed Playwright chromium; run `grubby-hands install-browser chromium` first"]
fn browser_rendered_seed_links_are_followed_with_discovered_list() {
    let spa = r#"<!DOCTYPE html><html><head><title>Rendered Seed</title></head><body>
        <div id="root"></div>
        <script>
          document.addEventListener('DOMContentLoaded', function () {
            document.getElementById('root').innerHTML =
              '<article><h1>Rendered Seed</h1>' +
              '<p>This client-rendered article has enough technical prose for extraction to keep it as the main content.</p>' +
              '<p>Follow the <a href="/next">next rendered page</a> for more context in this trailing paragraph.</p>' +
              '</article>';
          });
        </script></body></html>"#;
    let server = Server::new(move |req| match req.path.as_str() {
        "/spa" => Response::html(spa),
        "/next" => Response::html(article_html("Rendered Next Page", "")),
        "/robots.txt" => Response::new(200)
            .with_header("Content-Type", "text/plain")
            .with_body(b"User-agent: *\nAllow: /\n".to_vec()),
        _ => Response::new(404).without_content_type(),
    });
    let dir = TestDir::new("real-browser-follow");
    let dest = dir.join("dest");
    let seed = server.url("/spa");
    let next = server.url("/next");
    let run = run_cli(
        &[
            "--dir",
            dest.to_str().unwrap(),
            "--json",
            "--delay",
            "0",
            "--retries",
            "0",
            "--depth",
            "1",
            &seed,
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
    let entries = report["entries"].as_array().unwrap();
    assert_eq!(entries.len(), 2, "{report}");
    assert_eq!(entries[0]["source_url"], seed.as_str());
    assert_eq!(entries[0]["status"], "complete", "{report}");
    assert_eq!(entries[0]["depth"], 0, "{report}");
    assert_eq!(entries[1]["source_url"], next.as_str());
    assert_eq!(entries[1]["status"], "complete", "{report}");
    assert_eq!(entries[1]["depth"], 1, "{report}");
    assert_eq!(entries[1]["discovered_from"], seed.as_str(), "{report}");

    let seed_bundle = dest.join(entries[0]["bundle"].as_str().unwrap());
    let next_bundle = entries[1]["bundle"].as_str().unwrap();
    let (index_text, metadata, parsed) = read_bundle(&seed_bundle);
    assert_eq!(metadata["fetch"]["mode"], "browser", "{metadata}");
    assert_eq!(metadata["fetch"]["render_reason"], "js_shell", "{metadata}");
    assert_eq!(
        metadata["discovered"],
        serde_json::json!([{
            "url": next,
            "title": "Rendered Next Page",
            "bundle": next_bundle
        }]),
        "{metadata}"
    );
    assert_eq!(parsed.discovered.len(), 1, "{index_text}");
    assert_eq!(parsed.discovered[0]["url"], next.as_str());
    assert_eq!(
        parsed.discovered[0]["path"],
        format!("../{next_bundle}/index.md")
    );
    assert!(seed_bundle.join(&parsed.discovered[0]["path"]).is_file());
}

fn stored_zip_fixture() -> Vec<u8> {
    let mut out = Vec::new();
    let mut cd = Vec::new();
    let name = b"hello.txt";
    let data = b"inside zip";
    out.extend_from_slice(&0x04034b50u32.to_le_bytes());
    out.extend_from_slice(&20u16.to_le_bytes());
    out.extend_from_slice(&0u16.to_le_bytes());
    out.extend_from_slice(&0u16.to_le_bytes());
    out.extend_from_slice(&0u32.to_le_bytes());
    out.extend_from_slice(&0u32.to_le_bytes());
    out.extend_from_slice(&(data.len() as u32).to_le_bytes());
    out.extend_from_slice(&(data.len() as u32).to_le_bytes());
    out.extend_from_slice(&(name.len() as u16).to_le_bytes());
    out.extend_from_slice(&0u16.to_le_bytes());
    out.extend_from_slice(name);
    out.extend_from_slice(data);

    cd.extend_from_slice(&0x02014b50u32.to_le_bytes());
    cd.extend_from_slice(&20u16.to_le_bytes());
    cd.extend_from_slice(&20u16.to_le_bytes());
    cd.extend_from_slice(&0u16.to_le_bytes());
    cd.extend_from_slice(&0u16.to_le_bytes());
    cd.extend_from_slice(&0u32.to_le_bytes());
    cd.extend_from_slice(&0u32.to_le_bytes());
    cd.extend_from_slice(&(data.len() as u32).to_le_bytes());
    cd.extend_from_slice(&(data.len() as u32).to_le_bytes());
    cd.extend_from_slice(&(name.len() as u16).to_le_bytes());
    cd.extend_from_slice(&0u16.to_le_bytes());
    cd.extend_from_slice(&0u16.to_le_bytes());
    cd.extend_from_slice(&0u16.to_le_bytes());
    cd.extend_from_slice(&0u16.to_le_bytes());
    cd.extend_from_slice(&0u32.to_le_bytes());
    cd.extend_from_slice(&0u32.to_le_bytes());
    cd.extend_from_slice(name);

    let cd_offset = out.len() as u32;
    let cd_size = cd.len() as u32;
    out.extend_from_slice(&cd);
    out.extend_from_slice(&0x06054b50u32.to_le_bytes());
    out.extend_from_slice(&0u16.to_le_bytes());
    out.extend_from_slice(&0u16.to_le_bytes());
    out.extend_from_slice(&1u16.to_le_bytes());
    out.extend_from_slice(&1u16.to_le_bytes());
    out.extend_from_slice(&cd_size.to_le_bytes());
    out.extend_from_slice(&cd_offset.to_le_bytes());
    out.extend_from_slice(&0u16.to_le_bytes());
    out
}

#[test]
#[ignore = "requires installed Playwright chromium; run `grubby-hands install-browser chromium` first"]
fn forced_render_pdf_and_zip_seeds_refetch_over_http_to_file_only_bundles() {
    use std::sync::Mutex;
    let pdf =
        b"%PDF-1.7\n%real chromium seed pdf payload\n1 0 obj\n<<>>\nendobj\ntrailer\n<<>>\n%%EOF\n"
            .to_vec();
    let zip = stored_zip_fixture();
    let pdf_c = pdf.clone();
    let zip_c = zip.clone();
    let seen = Arc::new(Mutex::new(Vec::<(String, String, Option<String>)>::new()));
    let seen_c = Arc::clone(&seen);
    let server = Server::new(move |req| {
        seen_c.lock().unwrap().push((
            req.path.clone(),
            req.header("user-agent").unwrap_or("").to_string(),
            req.header("accept").map(str::to_string),
        ));
        match req.path.as_str() {
            "/files/sample.pdf" => Response::new(200)
                .with_header("Content-Type", "application/pdf")
                .with_body(pdf_c.clone()),
            "/archives/pack.zip" => Response::new(200)
                .with_header("Content-Type", "application/zip")
                .with_body(zip_c.clone()),
            _ => Response::new(404).without_content_type(),
        }
    });
    let dir = TestDir::new("real-browser-file-only-seeds");
    for (path, raw_name, expected_bytes) in [
        ("/files/sample.pdf", "raw.pdf", &pdf),
        ("/archives/pack.zip", "raw.zip", &zip),
    ] {
        let dest = dir.join(raw_name);
        let url = server.url(path);
        let run = run_cli(
            &[
                "--dir",
                dest.to_str().unwrap(),
                "--json",
                "--delay",
                "0",
                "--retries",
                "1",
                "--timeout",
                "20s",
                "--render",
                &url,
            ],
            dir.path(),
        );
        assert_eq!(
            run.code(),
            0,
            "{path} --render stdout:\n{}\nstderr:\n{}",
            run.stdout,
            run.stderr
        );
        let report = run.json();
        assert_eq!(report["schema_version"], 3);
        let entry = &report["entries"][0];
        assert_eq!(entry["status"], "complete", "{entry}");
        assert_eq!(entry["final_url"], server.url(path));
        let bundle = dest.join(entry["bundle"].as_str().unwrap());
        assert_eq!(
            fs::read(bundle.join(raw_name)).unwrap(),
            *expected_bytes,
            "{path} exact bytes"
        );
        let (index_text, metadata, parsed) = read_bundle(&bundle);
        assert_eq!(metadata["schema_version"], 4);
        assert_eq!(metadata["extraction"]["mode"], "source_document");
        assert_eq!(metadata["fetch"]["mode"], "http");
        assert!(metadata["fetch"]["browser"].is_null());
        assert!(metadata["fetch"]["render_reason"].is_null());
        assert_eq!(metadata["http_status"], 200);
        assert_eq!(metadata["assets"], serde_json::json!([]));
        assert_eq!(metadata["attachments"], serde_json::json!([]));
        assert_eq!(metadata["discovered"], serde_json::json!([]));
        assert_eq!(metadata["warnings"], serde_json::json!([]));
        assert_eq!(parsed.frontmatter["fetch_mode"], "http");
        assert!(index_text.contains(&format!("[{raw_name}]({raw_name})")));

        // Fixture logs show both browser navigation and an HTTP refetch with `Accept: */*`.
        let logs = seen.lock().unwrap();
        let path_logs: Vec<_> = logs.iter().filter(|(p, _, _)| p == path).collect();
        assert!(
            path_logs.len() >= 2,
            "{path} loaded by browser and refetched over HTTP: {path_logs:?}"
        );
        assert!(
            path_logs
                .iter()
                .any(|(_, ua, _)| !ua.starts_with("grubby-hands")),
            "browser UA request present"
        );
        assert!(
            path_logs
                .iter()
                .any(|(_, ua, accept)| ua.starts_with("grubby-hands")
                    && accept.as_deref() == Some("*/*")),
            "HTTP refetch with Accept */* present: {path_logs:?}"
        );
    }
}

#[test]
#[ignore = "requires installed Playwright chromium; run `grubby-hands install-browser chromium` first"]
fn forced_render_text_plain_seed_refetches_to_raw_txt_file_only_bundle() {
    let text_body = b"Plain text served to browser DOM and then refetched as raw.txt\n".to_vec();
    let text_c = text_body.clone();
    let server = Server::new(move |req| match req.path.as_str() {
        "/notes" => Response::new(200)
            .with_header("Content-Type", "text/plain; charset=utf-8")
            .with_body(text_c.clone()),
        _ => Response::new(404),
    });
    let dir = TestDir::new("real-browser-text-plain-seed");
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
            "--render",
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
    let bundle = bundle_path(&dest, &run.json());
    assert_eq!(fs::read(bundle.join("raw.txt")).unwrap(), text_body);
    let (_, metadata, parsed) = read_bundle(&bundle);
    assert_eq!(metadata["extraction"]["mode"], "source_document");
    assert_eq!(metadata["fetch"]["mode"], "http");
    assert_eq!(parsed.frontmatter["fetch_mode"], "http");
}
