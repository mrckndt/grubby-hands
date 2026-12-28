//! Additional edge-case acceptance coverage from docs/plans/test-matrix.md: HTTP edge
//! statuses and redirect codes, compression/chunked raw exactness, robots.txt boundary
//! cases, cross-port host scope, Markdown seed discovery, cycles/depth limits, and the
//! discovered-browser-missing path.

mod common;

use std::fs;
use std::io::Write;
use std::sync::{Arc, OnceLock};
use std::time::Duration;

use common::*;
use serde_json::Value;

fn allow_all_robots() -> Response {
    Response::new(200)
        .with_header("Content-Type", "text/plain")
        .with_body(b"User-agent: *\nAllow: /\n".to_vec())
}

fn deflate(bytes: &[u8]) -> Vec<u8> {
    use flate2::Compression;
    use flate2::write::ZlibEncoder;
    let mut encoder = ZlibEncoder::new(Vec::new(), Compression::default());
    encoder.write_all(bytes).unwrap();
    encoder.finish().unwrap()
}

fn page_with_links(title: &str, links: &str) -> Response {
    Response::html(article_html(
        title,
        &format!(
            "<p>This article paragraph points readers to further material: {links}. Each linked page expands on the topic with more detail.</p>"
        ),
    ))
}

fn sources(report: &Value) -> Vec<&str> {
    report["entries"]
        .as_array()
        .unwrap()
        .iter()
        .map(|entry| entry["source_url"].as_str().unwrap())
        .collect()
}

#[test]
fn http_edge_statuses_and_redirect_codes() {
    let server = Server::new(|req| match req.path.as_str() {
        "/r301" => Response::redirect(301, "/final"),
        "/r303" => Response::redirect(303, "/final"),
        "/r307" => Response::redirect(307, "/final"),
        "/r308" => Response::redirect(308, "/final"),
        "/final" => Response::html(article_html("Redirect Final", "")),
        "/300" => Response::new(300)
            .with_header("Content-Type", "text/html")
            .with_header("Location", "/final")
            .with_body(b"<html><body>Multiple choices</body></html>".to_vec()),
        "/304" => Response::new(304)
            .with_header("Content-Type", "text/html")
            .with_body(Vec::new()),
        "/204" => Response::new(204)
            .with_header("Content-Type", "text/html")
            .with_body(Vec::new()),
        _ => Response::new(404).without_content_type(),
    });
    let dir = TestDir::new("edge-http");

    // 301, 303, 307, and 308 are followed like 302, recording the final URL.
    for status in [301u16, 303, 307, 308] {
        server.clear_logs();
        let path = format!("/r{status}");
        let dest = dir.join(&format!("r{status}"));
        let run = run_json(&dir, &dest, &["--no-render", &server.url(&path)], false);
        assert_eq!(
            run.code(),
            0,
            "status {status}\nstdout:\n{}\nstderr:\n{}",
            run.stdout,
            run.stderr
        );
        let report = run.json();
        let entry = &report["entries"][0];
        assert_eq!(entry["status"], "complete", "status {status}: {entry}");
        assert_eq!(
            entry["final_url"],
            server.url("/final"),
            "status {status}: {entry}"
        );
        assert_eq!(server.count(&path), 1, "status {status}");
        assert_eq!(server.count("/final"), 1, "status {status}");

        let bundle = bundle_path(&dest, &report);
        assert!(bundle.join("metadata.json").is_file(), "status {status}");
        assert!(bundle.join("raw.html").is_file(), "status {status}");
    }

    // 300 with a Location header is not one of the followed redirect statuses.
    server.clear_logs();
    let dest = dir.join("300");
    let run = run_json(&dir, &dest, &["--no-render", &server.url("/300")], false);
    assert_eq!(run.code(), 1, "{}", run.stderr);
    let report = run.json();
    let entry = &report["entries"][0];
    assert_eq!(entry["error"]["code"], "http_status", "{entry}");
    assert_eq!(entry["error"]["http_status"], 300, "{entry}");
    assert_eq!(server.count("/300"), 1);
    assert_eq!(
        server.count("/final"),
        0,
        "300 Location must not be followed"
    );

    // 304 and 204 have no usable body/content.
    let dest = dir.join("304");
    let run = run_json(&dir, &dest, &["--no-render", &server.url("/304")], false);
    assert_eq!(run.code(), 1, "{}", run.stderr);
    let report = run.json();
    let entry = &report["entries"][0];
    assert_eq!(entry["error"]["code"], "http_status", "{entry}");
    assert_eq!(entry["error"]["http_status"], 304, "{entry}");

    let dest = dir.join("204");
    let run = run_json(&dir, &dest, &["--no-render", &server.url("/204")], false);
    assert_eq!(run.code(), 1, "{}", run.stderr);
    let report = run.json();
    let entry = &report["entries"][0];
    assert_eq!(entry["error"]["code"], "no_usable_content", "{entry}");
    assert_eq!(entry["bundle"], Value::Null, "{entry}");
}

#[test]
fn gzip_deflate_and_chunked_bodies_keep_exact_decompressed_raw_bytes() {
    let body = article_html("Compressed Page", "").into_bytes();
    let gz = gzip(&body);
    let df = deflate(&body);
    let body_for_server = body.clone();
    let server = Server::new(move |req| match req.path.as_str() {
        "/gzip" => Response::new(200)
            .with_header("Content-Type", "text/html; charset=utf-8")
            .with_header("Content-Encoding", "gzip")
            .with_body(gz.clone()),
        "/deflate" => Response::new(200)
            .with_header("Content-Type", "text/html; charset=utf-8")
            .with_header("Content-Encoding", "deflate")
            .with_body(df.clone()),
        "/chunked" => Response::new(200)
            .with_header("Content-Type", "text/html; charset=utf-8")
            .with_body(body_for_server.clone())
            .chunked(64, Duration::ZERO),
        _ => Response::new(404).without_content_type(),
    });
    let dir = TestDir::new("compression-raw");

    for (index, path) in ["/gzip", "/deflate", "/chunked"].iter().enumerate() {
        let dest = dir.join(&format!("case-{index}"));
        let run = run_json(&dir, &dest, &["--no-render", &server.url(path)], false);
        assert_eq!(
            run.code(),
            0,
            "path {path}\nstdout:\n{}\nstderr:\n{}",
            run.stdout,
            run.stderr
        );
        let report = run.json();
        let entry = &report["entries"][0];
        assert_eq!(entry["status"], "complete", "path {path}: {entry}");
        let bundle = bundle_path(&dest, &report);
        assert_eq!(
            fs::read(bundle.join("raw.html")).unwrap(),
            body,
            "path {path}: raw.html must be the decompressed bytes"
        );
        let (index_text, metadata, _) = read_bundle(&bundle);
        assert!(
            index_text.contains("Compressed Page"),
            "path {path}: {index_text}"
        );
        assert_eq!(
            metadata["extraction"]["title"], "Compressed Page",
            "path {path}: {metadata}"
        );
    }
}

#[test]
fn robots_txt_empty_allows_and_oversized_disallows_the_origin() {
    let cases = [
        (
            "empty",
            Response::new(200)
                .with_header("Content-Type", "text/plain")
                .with_body(Vec::new()),
            true,
        ),
        (
            "oversized",
            Response::new(200)
                .with_header("Content-Type", "text/plain")
                .with_body(vec![b'#'; 512 * 1024 + 1]),
            false,
        ),
    ];
    let dir = TestDir::new("robots-boundaries");

    for (label, robots_response, followed) in cases {
        let server = Server::new(move |req| match req.path.as_str() {
            "/robots.txt" => robots_response.clone(),
            "/" => page_with_links("Seed", "<a href=\"/next\">the next page</a>"),
            "/next" => Response::html(article_html("Next Page", "")),
            _ => Response::new(404).without_content_type(),
        });
        let dest = dir.join(label);
        let run = run_json(
            &dir,
            &dest,
            &["--no-render", "--depth", "1", &server.url("/")],
            false,
        );
        assert_eq!(
            run.code(),
            0,
            "{label}\nstdout:\n{}\nstderr:\n{}",
            run.stdout,
            run.stderr
        );
        let report = run.json();
        assert_eq!(
            report["entries"].as_array().unwrap().len(),
            if followed { 2 } else { 1 },
            "{label}: {report}"
        );
        assert_eq!(server.count("/next"), usize::from(followed), "{label}");
        assert_eq!(
            report["links_not_followed"]["robots"],
            u64::from(!followed),
            "{label}: {report}"
        );
        assert_eq!(
            report["links_not_followed"]["budget"], 0,
            "{label}: {report}"
        );
    }
}

#[test]
fn host_scope_follows_same_hostname_on_another_port() {
    let other_url: Arc<OnceLock<String>> = Arc::new(OnceLock::new());
    let other_for_seed = Arc::clone(&other_url);
    let seed_server = Server::new(move |req| match req.path.as_str() {
        "/" => {
            let other = other_for_seed.get().expect("other server URL set");
            let links = format!(
                "<a href=\"{other}\">the other port page</a> and <a href=\"/local\">a local page</a>"
            );
            page_with_links("Seed Page", &links)
        }
        "/local" => Response::html(article_html("Local Page", "")),
        "/robots.txt" => allow_all_robots(),
        _ => Response::new(404).without_content_type(),
    });
    let other_server = Server::new(|req| match req.path.as_str() {
        "/other" => Response::html(article_html("Other Port Page", "")),
        "/robots.txt" => allow_all_robots(),
        _ => Response::new(404).without_content_type(),
    });
    let other = other_server.url("/other");
    other_url.set(other.clone()).unwrap();

    let dir = TestDir::new("scope-port");
    let dest = dir.join("out");
    let seed = seed_server.url("/");
    let run = run_json(&dir, &dest, &["--no-render", "--depth", "1", &seed], false);
    assert_eq!(
        run.code(),
        0,
        "stdout:\n{}\nstderr:\n{}",
        run.stdout,
        run.stderr
    );
    let report = run.json();
    assert_eq!(
        sources(&report),
        vec![
            seed.as_str(),
            other.as_str(),
            seed_server.url("/local").as_str()
        ]
    );
    assert_eq!(other_server.count("/other"), 1);
    assert_eq!(other_server.count("/robots.txt"), 1);
    assert_eq!(seed_server.count("/robots.txt"), 1);
    assert_eq!(
        report["links_not_followed"],
        serde_json::json!({"robots": 0, "budget": 0})
    );
}

#[test]
fn markdown_seed_follows_links_and_writes_discovered_list() {
    const MARKDOWN: &str = "---\ntitle: \"Markdown Seed\"\n---\n\n# Markdown Seed\n\n\
        This served Markdown page links [the next page](next) and a [reference page][ref], \
        and includes ![Diagram](diagram.png).\n\n[ref]: /ref\n";
    let image = b"\x89PNG\r\n\x1a\nmarkdown-diagram-bytes".to_vec();
    let server = Server::new(move |req| match req.path.as_str() {
        "/md" => Response::new(200)
            .with_header("Content-Type", "text/markdown; charset=utf-8")
            .with_body(MARKDOWN.as_bytes().to_vec()),
        "/next" => Response::html(article_html("Next Markdown Page", "")),
        "/ref" => Response::html(article_html("Reference Page", "")),
        "/diagram.png" => Response::new(200)
            .with_header("Content-Type", "image/png")
            .with_body(image.clone()),
        _ => Response::new(404).without_content_type(),
    });
    let dir = TestDir::new("follow-markdown-list");
    let dest = dir.join("out");
    let md_url = server.url("/md");
    let run = run_json(
        &dir,
        &dest,
        &["--no-render", "--depth", "1", &md_url],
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
    let next = server.url("/next");
    let reference = server.url("/ref");
    assert_eq!(
        sources(&report),
        vec![md_url.as_str(), next.as_str(), reference.as_str()]
    );

    let seed_entry = &report["entries"][0];
    assert_eq!(seed_entry["status"], "complete", "{seed_entry}");
    let bundle = dest.join(seed_entry["bundle"].as_str().unwrap());
    assert_eq!(
        fs::read(bundle.join("raw.md")).unwrap(),
        MARKDOWN.as_bytes()
    );
    assert!(!bundle.join("raw.html").exists());
    let (_, metadata, parsed) = read_bundle(&bundle);
    assert_eq!(metadata["extraction"]["mode"], "source_markdown");
    assert_eq!(metadata["extraction"]["title"], "Markdown Seed");
    assert_eq!(metadata["artifacts"]["raw"], "raw.md");
    assert_eq!(metadata["assets"].as_array().unwrap().len(), 1);
    assert_eq!(metadata["assets"][0]["url"], server.url("/diagram.png"));
    let discovered = metadata["discovered"].as_array().unwrap();
    assert_eq!(discovered.len(), 2, "{metadata}");
    assert_eq!(discovered[0]["url"], next.as_str());
    assert_eq!(discovered[0]["title"], "Next Markdown Page");
    assert_eq!(discovered[1]["url"], reference.as_str());
    assert_eq!(discovered[1]["title"], "Reference Page");
    assert_eq!(parsed.discovered.len(), 2);
    for item in &parsed.discovered {
        let linked = dest.join(item["path"].trim_start_matches("../"));
        assert!(linked.is_file(), "missing discovered path {}", item["path"]);
    }
}

#[test]
fn link_following_cycles_and_depth_limit_do_not_count_beyond_depth() {
    let server = Server::new(|req| match req.path.as_str() {
        "/" => page_with_links(
            "Seed",
            "<a href=\"/a\">A page</a> and <a href=\"/b\">B page</a>",
        ),
        "/a" => page_with_links(
            "A Page",
            "<a href=\"/c\">C page</a> and <a href=\"/\">home</a>",
        ),
        "/b" => page_with_links(
            "B Page",
            "<a href=\"/c\">C page again</a> and <a href=\"/a\">A page</a>",
        ),
        "/c" => page_with_links(
            "C Page",
            "<a href=\"/d\">D page</a> which is beyond the depth limit",
        ),
        "/d" => Response::html(article_html("D Page", "")),
        "/robots.txt" => allow_all_robots(),
        _ => Response::new(404).without_content_type(),
    });
    let dir = TestDir::new("follow-cycles-depth");
    let dest = dir.join("out");
    let seed = server.url("/");
    let run = run_json(&dir, &dest, &["--no-render", "--depth", "2", &seed], false);
    assert_eq!(
        run.code(),
        0,
        "stdout:\n{}\nstderr:\n{}",
        run.stdout,
        run.stderr
    );
    let report = run.json();
    assert_eq!(
        sources(&report),
        vec![
            seed.as_str(),
            server.url("/a").as_str(),
            server.url("/b").as_str(),
            server.url("/c").as_str()
        ]
    );
    for path in ["/", "/a", "/b", "/c"] {
        assert_eq!(server.count(path), 1, "{path}: {:?}", server.paths());
    }
    assert_eq!(server.count("/d"), 0, "depth 3 must not be fetched");
    assert_eq!(
        report["links_not_followed"],
        serde_json::json!({"robots": 0, "budget": 0}),
        "links beyond max depth are not counted"
    );
    let c = report["entries"]
        .as_array()
        .unwrap()
        .iter()
        .find(|entry| entry["source_url"] == server.url("/c"))
        .unwrap();
    assert_eq!(c["depth"], 2, "{c}");
    assert_eq!(c["discovered_from"], server.url("/a").as_str(), "{c}");
}

#[test]
fn content_image_challenge_signals_warn_and_mark_bundle_partial() {
    const CHALLENGE_BODY_SENTINEL: &str = "challenge-interstitial-body-sentinel";
    const HEADER_IMAGE_SENTINEL: &[u8] = b"challenge-header-image-payload-sentinel";
    let challenge_html = format!(
        "<!DOCTYPE html><html><head><title>Just a moment...</title></head><body>\
         <p>{CHALLENGE_BODY_SENTINEL}</p><script src=\"/challenge.js\"></script></body></html>"
    );
    let server = Server::new(move |req| match req.path.as_str() {
        "/" => Response::html(article_html(
            "Challenge Images",
            r#"<p><img src="/img/challenge-header.png" alt="header challenge"></p>
               <p><img src="/img/challenge-title.png" alt="title challenge"></p>"#,
        )),
        "/img/challenge-header.png" => Response::new(200)
            .with_header("Content-Type", "image/png")
            .with_header("cf-mitigated", "challenge")
            .with_body(HEADER_IMAGE_SENTINEL.to_vec()),
        "/img/challenge-title.png" => Response::new(403)
            .with_header("Content-Type", "text/html; charset=utf-8")
            .with_body(challenge_html.clone().into_bytes()),
        "/challenge.js" => Response::new(200)
            .with_header("Content-Type", "application/javascript")
            .with_body(b"challenge-script-sentinel".to_vec()),
        _ => Response::new(404).without_content_type(),
    });
    let dir = TestDir::new("edge-image-challenge");
    let dest = dir.join("out");
    let run = run_json(
        &dir,
        &dest,
        &["--no-render", "--retries", "0", &server.url("/")],
        false,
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
    assert_eq!(entry["warnings"], 2, "{entry}");
    assert_eq!(entry["error"], Value::Null, "{entry}");

    let header_url = server.url("/img/challenge-header.png");
    let title_url = server.url("/img/challenge-title.png");
    // Each challenge response is requested once: never retried, followed, or rendered.
    assert_eq!(server.paths().len(), 3, "{:?}", server.paths());
    assert_eq!(server.count("/"), 1);
    assert_eq!(server.count("/img/challenge-header.png"), 1);
    assert_eq!(server.count("/img/challenge-title.png"), 1);
    assert_eq!(server.count("/challenge.js"), 0);

    let bundle = bundle_path(&dest, &report);
    let (index_text, metadata, parsed) = read_bundle(&bundle);
    assert_eq!(metadata["status"], "partial", "{metadata}");
    assert_eq!(metadata["assets"], serde_json::json!([]), "{metadata}");
    assert!(!bundle.join("assets").exists());

    let warnings = metadata["warnings"].as_array().unwrap();
    assert_eq!(warnings.len(), 2, "{warnings:#?}");
    assert_eq!(warnings[0]["code"], "image_download_failed");
    assert_eq!(warnings[0]["url"], header_url);
    assert_eq!(warnings[1]["code"], "image_download_failed");
    assert_eq!(warnings[1]["url"], title_url);
    for warning in warnings {
        let message = warning["message"].as_str().unwrap();
        assert!(
            message.contains("human browser check"),
            "challenge signal must classify the image failure: {warning}"
        );
        assert!(
            message.len() < 512,
            "warning message stays bounded: {warning}"
        );
    }

    // Failed HTTP images are replaced by their resolved source URL; challenge bodies,
    // headers, and image payloads never leak into the bundle or report.
    let body = &parsed.body;
    assert!(body.contains(&header_url), "{body}");
    assert!(body.contains(&title_url), "{body}");
    assert!(!body.contains("cf-mitigated"), "{body}");
    let metadata_text = fs::read_to_string(bundle.join("metadata.json")).unwrap();
    for output in [&index_text, &metadata_text, &run.stdout] {
        assert!(!output.contains(CHALLENGE_BODY_SENTINEL), "{output}");
        assert!(!output.contains("Just a moment"), "{output}");
        assert!(
            !output.contains("challenge-header-image-payload-sentinel"),
            "{output}"
        );
        assert!(!output.contains("challenge-script-sentinel"), "{output}");
    }
    assert!(index_text.len() < 3000, "index output stays bounded");
    assert!(metadata_text.len() < 4000, "metadata output stays bounded");
    assert!(run.stdout.len() < 4000, "report output stays bounded");
}

#[cfg(feature = "browser")]
#[test]
fn discovered_js_shell_fails_with_browser_missing_when_cache_is_empty() {
    let shell = shell_unusable_html();
    let server = Server::new(move |req| match req.path.as_str() {
        "/" => page_with_links("Seed", "<a href=\"/app\">the app page</a>"),
        "/app" => Response::html(shell.clone()),
        _ => Response::new(404).without_content_type(),
    });
    let dir = TestDir::new("follow-missing-browser");
    let dest = dir.join("out");
    let seed = server.url("/");
    let run = run_json(&dir, &dest, &["--depth", "1", &seed], true);
    assert_eq!(
        run.code(),
        0,
        "seed is complete so the run exits 0: stdout:\n{}\nstderr:\n{}",
        run.stdout,
        run.stderr
    );
    let report = run.json();
    let entries = report["entries"].as_array().unwrap();
    assert_eq!(entries.len(), 2, "{report}");
    let app = entries
        .iter()
        .find(|entry| entry["source_url"] == server.url("/app"))
        .unwrap();
    assert_eq!(app["status"], "failed", "{app}");
    assert_eq!(app["error"]["code"], "browser_missing", "{app}");
    assert_eq!(app["depth"], 1, "{app}");
    assert_eq!(app["discovered_from"], seed.as_str(), "{app}");
    assert_eq!(app["bundle"], Value::Null, "{app}");
    assert_eq!(app["retained"], false, "{app}");
    assert_eq!(
        report["links_not_followed"],
        serde_json::json!({"robots": 0, "budget": 0}),
        "{report}"
    );
    let seed_bundle = dest.join(entries[0]["bundle"].as_str().unwrap());
    let (_, metadata, _) = read_bundle(&seed_bundle);
    assert_eq!(metadata["discovered"], serde_json::json!([]));
}
