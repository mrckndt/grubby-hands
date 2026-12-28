mod common;

use std::fs;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, Instant, SystemTime};

use common::*;

fn valid_page() -> String {
    article_html("Sample Page", "")
}

#[test]
fn custom_user_agent_is_sent_on_pages_redirects_and_images() {
    let server = Server::new(|req| match req.path.as_str() {
        "/start" => Response::redirect(302, "/page"),
        "/page" => Response::html(
            "<!DOCTYPE html><html><head><title>UA</title></head><body><main><article><h1>UA</h1><p>This page checks that the configured user agent reaches every plain HTTP request including redirect hops and content images.</p><img src=\"/img.png\" alt=\"img\"></article></main></body></html>",
        ),
        "/img.png" => Response::new(200)
            .with_header("Content-Type", "image/png")
            .with_body(b"\x89PNG\r\n\x1a\npng".to_vec()),
        _ => Response::new(404).without_content_type(),
    });
    let dir = TestDir::new("user-agent");
    let dest = dir.join("dest");
    let agent = "CustomAgent/9.0 (+contact@example.test)";
    let run = run_cli(
        &[
            "--dir",
            dest.to_str().unwrap(),
            "--json",
            "--user-agent",
            agent,
            "--delay",
            "0",
            "--retries",
            "0",
            "--no-render",
            &server.url("/start"),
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
    let logs = server.logs();
    assert_eq!(logs.len(), 3, "{logs:#?}");
    for log in logs {
        assert_eq!(log.user_agent.as_deref(), Some(agent), "path {}", log.path);
    }
}

#[test]
fn preflight_usage_errors_exit_2_without_network_or_filesystem_effects() {
    let server = Server::new(|_| Response::html(valid_page()));
    let dir = TestDir::new("preflight");
    let dest = dir.join("dest");
    let dest_str = dest.to_str().unwrap();
    let url = server.url("/ok");
    let credentialed = format!("http://user:pass@127.0.0.1:{}/x", server.port());
    let cases: Vec<Vec<String>> = vec![
        vec![
            "--dir".into(),
            dest_str.into(),
            "--json".into(),
            "not a url".into(),
        ],
        vec![
            "--dir".into(),
            dest_str.into(),
            "--json".into(),
            "ftp://example.com/file".into(),
        ],
        vec![
            "--dir".into(),
            dest_str.into(),
            "--json".into(),
            "file:///etc/passwd".into(),
        ],
        vec![
            "--dir".into(),
            dest_str.into(),
            "--json".into(),
            credentialed,
        ],
        vec![
            "--dir".into(),
            dest_str.into(),
            "--json".into(),
            "--render".into(),
            "--no-render".into(),
            url.clone(),
        ],
        vec![
            "--dir".into(),
            dest_str.into(),
            "--json".into(),
            "--delay".into(),
            "nope".into(),
            url.clone(),
        ],
        vec![
            "--dir".into(),
            dest_str.into(),
            "--json".into(),
            "--concurrency".into(),
            "0".into(),
            url.clone(),
        ],
        vec![
            "--dir".into(),
            dest_str.into(),
            "--json".into(),
            "--concurrency".into(),
            "abc".into(),
            url.clone(),
        ],
        vec![
            "--dir".into(),
            dest_str.into(),
            "--json".into(),
            "--concurrency".into(),
            usize::MAX.to_string(),
            url.clone(),
        ],
        vec![
            "--dir".into(),
            dest_str.into(),
            "--json".into(),
            "--delay".into(),
            "1000000000s".into(),
            url.clone(),
        ],
        vec![
            "--dir".into(),
            dest_str.into(),
            "--json".into(),
            "--timeout".into(),
            "1000000000s".into(),
            url.clone(),
        ],
        vec![
            "--dir".into(),
            dest_str.into(),
            "--json".into(),
            "--retries".into(),
            "-1".into(),
            url.clone(),
        ],
        vec![
            "--dir".into(),
            dest_str.into(),
            "--json".into(),
            "--timeout".into(),
            "0s".into(),
            url.clone(),
        ],
        vec!["--dir".into(), dest_str.into(), "--json".into()],
        vec![
            "--dir".into(),
            dest_str.into(),
            "--unknown-flag".into(),
            url.clone(),
        ],
    ];
    for args in cases {
        let arg_refs: Vec<&str> = args.iter().map(String::as_str).collect();
        let run = run_cli(&arg_refs, dir.path());
        assert_eq!(
            run.code(),
            2,
            "args {args:?}\nstdout:\n{}\nstderr:\n{}",
            run.stdout,
            run.stderr
        );
        assert!(
            run.stdout.is_empty(),
            "preflight errors must emit no JSON/prose on stdout for {args:?}: {}",
            run.stdout
        );
        assert!(
            !run.stderr.is_empty(),
            "usage error should explain itself: {args:?}"
        );
        assert!(
            !dest.exists(),
            "destination must not be created for {args:?}"
        );
        assert!(
            server.logs().is_empty(),
            "no request may start for {args:?}"
        );
    }

    let help = run_cli(&["--help"], dir.path());
    assert_eq!(help.code(), 0);
    assert!(
        help.stdout.contains("Usage: grubby-hands"),
        "{}",
        help.stdout
    );
    assert!(help.stdout.contains("--delay"));
    assert!(help.stdout.contains("--concurrency"));
    assert!(help.stdout.contains("--no-render"));
    let version = run_cli(&["--version"], dir.path());
    assert_eq!(version.code(), 0);
    assert!(version.stdout.trim().ends_with(env!("CARGO_PKG_VERSION")));
}

#[test]
fn invalid_user_agent_is_rejected_as_preflight_config_error() {
    let server = Server::new(|_| Response::html(valid_page()));
    let dir = TestDir::new("invalid-user-agent");
    let dest = dir.join("dest");
    let dest_str = dest.to_str().unwrap();
    let url = server.url("/ok");
    let agents = ["bad\nagent", "bad\ragent", "bad\u{7f}agent", "", "агент"];
    for agent in agents {
        let run = run_cli(
            &["--dir", dest_str, "--json", "--user-agent", agent, &url],
            dir.path(),
        );
        assert_eq!(
            run.code(),
            2,
            "agent {agent:?}\nstdout:\n{}\nstderr:\n{}",
            run.stdout,
            run.stderr
        );
        assert!(
            run.stdout.is_empty(),
            "preflight config error must emit no JSON for {agent:?}: {}",
            run.stdout
        );
        assert!(
            run.stderr.to_ascii_lowercase().contains("user agent"),
            "stderr should explain the user-agent error for {agent:?}: {}",
            run.stderr
        );
        assert!(
            !dest.exists(),
            "preflight config errors must not create the destination"
        );
        assert!(
            server.logs().is_empty(),
            "preflight config errors must make no requests"
        );
    }
}

#[test]
fn credential_bearing_input_urls_are_not_echoed_in_config_errors() {
    let server = Server::new(|_| Response::html(valid_page()));
    let dir = TestDir::new("credential-redaction");
    let dest = dir.join("dest");
    let dest_str = dest.to_str().unwrap();
    let port = server.port();
    let cases = [
        format!("http://alice-s3cr3t:pass-s3cr3t@127.0.0.1:{port}/x"),
        "http://alice-s3cr3t:pass-s3cr3t@127.0.0.1:notaport/x".to_string(),
        "http://alice-s3cr3t:pass-s3cr3t@".to_string(),
        "https://alice-s3cr3t:pass-s3cr3t@[::1/x".to_string(),
    ];
    for bad in cases {
        let run = run_cli(&["--dir", dest_str, "--json", &bad], dir.path());
        assert_eq!(
            run.code(),
            2,
            "url {bad:?}\nstdout:\n{}\nstderr:\n{}",
            run.stdout,
            run.stderr
        );
        assert!(
            run.stdout.is_empty(),
            "preflight config error must emit no JSON for {bad:?}: {}",
            run.stdout
        );
        assert!(
            !run.stderr.is_empty(),
            "preflight config error should explain itself for {bad:?}"
        );
        assert!(
            !run.stderr.contains("s3cr3t"),
            "credential secret leaked into stderr for {bad:?}: {}",
            run.stderr
        );
        assert!(
            !dest.exists(),
            "preflight config errors must not create the destination"
        );
    }
    assert!(
        server.logs().is_empty(),
        "preflight config errors must make no requests"
    );
}

#[test]
fn destination_unusable_and_lock_failed_are_run_level_errors() {
    let server = Server::new(|_| Response::html(valid_page()));
    let dir = TestDir::new("dest-errors");
    let url = server.url("/ok");

    // Regular file destination -> destination_unusable (JSON report, exit 1, zero requests).
    let file_dest = dir.join("regular-file");
    fs::write(&file_dest, b"keep me").unwrap();
    let run = run_cli(
        &[
            "--dir",
            file_dest.to_str().unwrap(),
            "--json",
            "--delay",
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
    assert_eq!(report["error"]["code"], "destination_unusable");
    assert_eq!(report["entries"], serde_json::json!([]));
    // The run-error report keeps the full Capture Report shape.
    let mut keys: Vec<&str> = report
        .as_object()
        .unwrap()
        .keys()
        .map(String::as_str)
        .collect();
    keys.sort_unstable();
    assert_eq!(
        keys,
        [
            "destination",
            "entries",
            "error",
            "finished_at",
            "links_not_followed",
            "schema_version",
            "started_at",
            "tool_version"
        ]
    );
    assert_eq!(report["schema_version"], 3);
    assert_eq!(report["tool_version"], env!("CARGO_PKG_VERSION"));
    assert_eq!(report["destination"], file_dest.to_str().unwrap());
    assert!(
        report["error"]["message"]
            .as_str()
            .is_some_and(|m| !m.is_empty())
    );
    for field in ["started_at", "finished_at"] {
        let stamp = report[field].as_str().unwrap();
        assert!(
            stamp.ends_with('Z') && stamp.len() == 20,
            "{field}: {stamp}"
        );
    }
    assert!(report["started_at"].as_str() <= report["finished_at"].as_str());
    assert_eq!(fs::read(&file_dest).unwrap(), b"keep me");
    assert!(server.logs().is_empty());

    // Human mode reports the error on stderr.
    let run = run_cli(
        &["--dir", file_dest.to_str().unwrap(), "--delay", "0", &url],
        dir.path(),
    );
    assert_eq!(run.code(), 1);
    assert!(
        run.stderr.contains("destination_unusable"),
        "{}",
        run.stderr
    );
    assert!(run.stdout.is_empty());
    assert!(server.logs().is_empty());

    // Directory occupying the lock path -> destination_lock_failed.
    let blocked = dir.join("blocked-dest");
    fs::create_dir_all(blocked.join(".grubby-hands.lock")).unwrap();
    let run = run_cli(
        &[
            "--dir",
            blocked.to_str().unwrap(),
            "--json",
            "--delay",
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
    assert_eq!(report["error"]["code"], "destination_lock_failed");
    assert_eq!(report["entries"], serde_json::json!([]));
    assert!(blocked.join(".grubby-hands.lock").is_dir());
    assert!(server.logs().is_empty());

    // Destination cannot be created because a parent is a file -> destination_unusable.
    let under_file = file_dest.join("child");
    let run = run_cli(
        &[
            "--dir",
            under_file.to_str().unwrap(),
            "--json",
            "--delay",
            "0",
            &url,
        ],
        dir.path(),
    );
    assert_eq!(run.code(), 1);
    let report = run.json();
    assert_eq!(report["error"]["code"], "destination_unusable");
    assert!(server.logs().is_empty());
}

#[test]
fn default_destination_is_cwd_and_human_summary_goes_to_stdout() {
    let server = Server::new(|_| Response::html(valid_page()));
    let dir = TestDir::new("default-cwd");
    let url = server.url("/ok");
    let run = run_cli(&["--delay", "0", &url], dir.path());
    assert_eq!(
        run.code(),
        0,
        "stdout:\n{}\nstderr:\n{}",
        run.stdout,
        run.stderr
    );
    assert!(
        run.stderr.is_empty(),
        "no logs expected on success: {}",
        run.stderr
    );
    assert!(run.stdout.contains("complete"), "{}", run.stdout);
    assert!(!run.stdout.contains("manifest:"), "{}", run.stdout);
    assert!(
        !run.stdout.contains("grubby-hands-manifest.json"),
        "{}",
        run.stdout
    );
    assert!(
        !run.stdout.contains("\"schema_version\""),
        "human output must not be JSON"
    );
    assert!(
        !dir.join("grubby-hands-manifest.json").exists(),
        "no destination-root manifest is written"
    );
    let bundles: Vec<String> = fs::read_dir(dir.path())
        .unwrap()
        .filter_map(Result::ok)
        .map(|entry| entry.file_name().to_string_lossy().into_owned())
        .filter(|name| name.starts_with("127.0.0.1-"))
        .collect();
    assert_eq!(bundles.len(), 1);
    let bundle = &bundles[0];
    assert!(run.stdout.contains(bundle), "{}", run.stdout);
    assert!(dir.join(bundle).join("index.md").is_file());
    assert!(dir.join(".grubby-hands.lock").is_file());
}

#[test]
fn dedupe_normalized_urls_and_deterministic_bundle_names() {
    let server = Server::new(|_| Response::html(valid_page()));
    let base = server.base();
    let dir = TestDir::new("dedupe-naming");
    let dest = dir.join("dest");
    let port: u16 = base.rsplit(':').next().unwrap().parse().unwrap();
    let u1 = format!("HTTP://127.0.0.1:{port}/a/./page#frag");
    let u2 = format!("http://127.0.0.1:{port}/a/page#other");
    let u3 = format!("http://127.0.0.1:{port}/a/page?x=1");
    let u4 = format!("http://127.0.0.1:{port}/a/page?x=2");
    let run = run_cli(
        &[
            "--dir",
            dest.to_str().unwrap(),
            "--json",
            "--delay",
            "0",
            "--retries",
            "0",
            &u1,
            &u2,
            &u3,
            &u4,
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
    assert_eq!(entries.len(), 3);
    assert_eq!(entries[0]["source_url"], u1);
    assert_eq!(
        entries[0]["final_url"],
        format!("http://127.0.0.1:{port}/a/page")
    );
    assert_eq!(entries[1]["source_url"], u3);
    assert_eq!(entries[1]["final_url"], u3);
    assert_eq!(entries[2]["source_url"], u4);
    assert_eq!(entries[2]["final_url"], u4);
    // Only three network fetches: the two normalized duplicates collapse.
    assert_eq!(server.paths().len(), 3);
    assert_eq!(server.count("/a/page"), 1);
    assert_eq!(server.count("/a/page?x=1"), 1);
    assert_eq!(server.count("/a/page?x=2"), 1);

    let host = format!("127.0.0.1-{port}");
    let expected_plain = format!(
        "{host}-page-{}",
        &sha256_hex(format!("http://127.0.0.1:{port}/a/page").as_bytes())[..8]
    );
    let expected_x1 = format!("{host}-page-{}", &sha256_hex(u3.as_bytes())[..8]);
    let expected_x2 = format!("{host}-page-{}", &sha256_hex(u4.as_bytes())[..8]);
    assert_eq!(entries[0]["bundle"], expected_plain);
    assert_eq!(entries[1]["bundle"], expected_x1);
    assert_eq!(entries[2]["bundle"], expected_x2);
    assert_ne!(expected_x1, expected_x2);
    for name in [&expected_plain, &expected_x1, &expected_x2] {
        assert!(dest.join(name).join("metadata.json").is_file(), "{name}");
    }
    // First occurrence keeps its source_url in metadata.
    let metadata = read_json(&dest.join(&expected_plain).join("metadata.json"));
    assert_eq!(metadata["source_url"], u1);
    assert_eq!(
        metadata["final_url"],
        format!("http://127.0.0.1:{port}/a/page")
    );

    // Re-running a fragment variant fetches again and overwrites the same owned bundle.
    let run = run_cli(
        &[
            "--dir",
            dest.to_str().unwrap(),
            "--json",
            "--delay",
            "0",
            "--retries",
            "0",
            &u2,
        ],
        dir.path(),
    );
    assert_eq!(run.code(), 0);
    let report = run.json();
    assert_eq!(report["entries"].as_array().unwrap().len(), 1);
    assert_eq!(report["entries"][0]["bundle"], expected_plain);
    assert_eq!(report["entries"][0]["retained"], false);
    assert_eq!(server.count("/a/page"), 2);
    let metadata = read_json(&dest.join(&expected_plain).join("metadata.json"));
    assert_eq!(metadata["source_url"], u2);
    // No destination-level manifest exists; per-bundle metadata was updated in place.
    assert!(!dest.join("grubby-hands-manifest.json").exists());
}

fn charset_server() -> Server {
    Server::new(|req| match req.path.as_str() {
        "/win1252" => {
            let mut body = Vec::new();
            body.extend_from_slice(b"<!DOCTYPE html><html><head><title>Caf\xe9 page</title></head><body><article><h1>Charset</h1><p>");
            body.extend_from_slice(b"Caf\xe9 r\xe9sum\xe9 na\xefve d\xe9j\xe0 vu. This paragraph is long enough for readability with plenty of words and details. ");
            body.extend_from_slice(b"Caf\xe9 r\xe9sum\xe9 na\xefve d\xe9j\xe0 vu. Another sentence with enough content so the article is kept as the main readable body.</p></article></body></html>");
            Response::new(200)
                .with_header("Content-Type", "text/html; charset=windows-1252")
                .with_body(body)
        }
        "/sjis" => {
            let (jp, _, _) = encoding_rs::SHIFT_JIS.encode("テスト ドキュメント 日本語の技術記事");
            let mut body = Vec::new();
            body.extend_from_slice(
                b"<!DOCTYPE html><html><head><meta charset=\"shift_jis\"><title>",
            );
            body.extend_from_slice(&jp);
            body.extend_from_slice(b"</title></head><body><article><h1>Guide</h1><p>");
            body.extend_from_slice(&jp);
            body.extend_from_slice(b" This paragraph is long enough for readability to keep the article as main content with lots of technical words and details.</p><p>");
            body.extend_from_slice(&jp);
            body.extend_from_slice(b"</p></article></body></html>");
            Response::new(200)
                .with_header("Content-Type", "text/html")
                .with_body(body)
        }
        "/utf16bom" => {
            let html = "<!DOCTYPE html><html><head><title>UTF16</title></head><body><article><h1>BOM Page</h1><p>Hello 世界 - this paragraph is long enough for readability to keep as main content with many technical words and details.</p></article></body></html>";
            let mut bytes = vec![0xff, 0xfe];
            for unit in html.encode_utf16() {
                bytes.extend_from_slice(&unit.to_le_bytes());
            }
            Response::new(200)
                .with_header("Content-Type", "text/html; charset=windows-1252")
                .with_body(bytes)
        }
        "/conflict" => {
            let mut body = Vec::new();
            body.extend_from_slice(b"<!DOCTYPE html><html><head><meta charset=\"utf-8\"><title>Conflict</title></head><body><article><h1>HTTP wins</h1><p>Caf\xe9 r\xe9sum\xe9 with a sufficiently long sentence for the readability extraction to keep this article as the main readable content of the page.</p></article></body></html>");
            Response::new(200)
                .with_header("Content-Type", "text/html; charset=windows-1252")
                .with_body(body)
        }
        "/nocharset" => {
            let mut body = Vec::new();
            body.extend_from_slice(b"<!DOCTYPE html><html><head><title>No charset</title></head><body><article><h1>Detection</h1><p>");
            for _ in 0..8 {
                body.extend_from_slice(
                    b"na\xefve caf\xe9 r\xe9sum\xe9 d\xe9j\xe0 vu \xe0 la cr\xe8me br\xfbl\xe9e. ",
                );
            }
            body.extend_from_slice(b"</p></article></body></html>");
            Response::new(200)
                .with_header("Content-Type", "text/html")
                .with_body(body)
        }
        "/metacomment" => {
            let html = "<!DOCTYPE html><html><head><!-- <meta charset=\"windows-1252\"> --><meta charset=\"utf-8\"><title>Comment Meta</title></head><body><article><h1>Comment Meta</h1><p>Café 日本語 résumé naïve déjà vu. This paragraph is long enough for readability extraction with plenty of technical words and details.</p></article></body></html>";
            Response::new(200)
                .with_header("Content-Type", "text/html")
                .with_body(html.as_bytes().to_vec())
        }
        _ => Response::new(404).without_content_type(),
    })
}

#[test]
fn charset_decoding_precedence_keeps_raw_html_byte_exact() {
    let server = charset_server();
    let dir = TestDir::new("charset");
    let cases: Vec<(&str, Vec<&str>)> = vec![
        ("/win1252", vec!["Café", "résumé", "naïve", "déjà"]),
        ("/sjis", vec!["テスト", "ドキュメント", "日本語の技術記事"]),
        ("/utf16bom", vec!["Hello 世界"]),
        ("/conflict", vec!["Café", "résumé"]),
        ("/nocharset", vec!["naïve", "café", "résumé"]),
        ("/metacomment", vec!["Café", "日本語", "résumé"]),
    ];
    for (index, (path, expected)) in cases.iter().enumerate() {
        let dest = dir.join(&format!("dest-{index}"));
        let url = server.url(path);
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
            "path {path}\nstdout:\n{}\nstderr:\n{}",
            run.stdout,
            run.stderr
        );
        let report = run.json();
        assert_eq!(
            report["entries"][0]["status"], "complete",
            "path {path}: {report}"
        );
        let bundle = bundle_path(&dest, &report);
        let index_text = fs::read_to_string(bundle.join("index.md")).unwrap();
        let parsed = parse_index_md(&index_text);
        for needle in expected {
            assert!(
                parsed.body.contains(needle)
                    || parsed.frontmatter.values().any(|v| v.contains(needle)),
                "path {path}: missing {needle:?} in index.md:\n{index_text}"
            );
        }
        let raw = fs::read(bundle.join("raw.html")).unwrap();
        // raw.html is byte-exact; in particular for UTF-16 it starts with the BOM bytes.
        if *path == "/utf16bom" {
            assert_eq!(&raw[..2], &[0xff, 0xfe]);
        } else {
            assert!(
                raw.starts_with(b"<!DOCTYPE html>") || raw.starts_with(b"<html>"),
                "path {path}"
            );
        }
        assert!(!raw.is_empty());
    }

    // Verify raw bytes are exact for a declared windows-1252 response.
    let dest = dir.join("raw-exact");
    let url = server.url("/win1252");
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
    assert_eq!(run.code(), 0);
    let report = run.json();
    let bundle = bundle_path(&dest, &report);
    let raw = fs::read(bundle.join("raw.html")).unwrap();
    assert!(
        raw.contains(&0xe9),
        "raw bytes must retain windows-1252 0xE9"
    );
    assert!(
        !raw.contains(&0xc3),
        "raw bytes must not be re-encoded as UTF-8"
    );
}

#[test]
fn streaming_size_bounds_apply_to_chunked_and_compressed_bodies() {
    const MAX_HTML: usize = 8 * 1024 * 1024;
    const MAX_IMAGE: usize = 4 * 1024 * 1024;

    let server = Server::new(move |req| match req.path.as_str() {
        "/chunked-big" => {
            let mut body = Vec::with_capacity(MAX_HTML + 200);
            body.extend_from_slice(b"<html><body><article><p>");
            body.resize(MAX_HTML + 100, b'a');
            body.extend_from_slice(b"</p></article></body></html>");
            Response::html("")
                .with_body(body)
                .chunked(64 * 1024, Duration::ZERO)
        }
        "/gzip-big" => {
            let mut raw = Vec::with_capacity(MAX_HTML + 200);
            raw.extend_from_slice(b"<html><body><article><p>");
            raw.resize(MAX_HTML + 100, b'a');
            raw.extend_from_slice(b"</p></article></body></html>");
            let compressed = gzip(&raw);
            assert!(compressed.len() < 1024 * 1024);
            Response::new(200)
                .with_header("Content-Type", "text/html")
                .with_header("Content-Encoding", "gzip")
                .with_body(compressed)
        }
        "/header-too-big" => {
            Response::html(valid_page()).with_header("Content-Length", "999999999")
        }
        "/doc-img" => Response::html(article_html(
            "Image page",
            "<img src=\"/big.png\" alt=\"big image\">",
        )),
        "/big.png" => {
            let mut body = Vec::with_capacity(MAX_IMAGE + 10);
            body.resize(MAX_IMAGE + 5, b'B');
            Response::new(200)
                .with_header("Content-Type", "image/png")
                .with_body(body)
                .chunked(512 * 1024, Duration::ZERO)
        }
        _ => Response::new(404).without_content_type(),
    });
    let dir = TestDir::new("bounds");

    for path in ["/chunked-big", "/gzip-big", "/header-too-big"] {
        let dest = dir.join(path.trim_start_matches('/'));
        let url = server.url(path);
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
            1,
            "path {path}\nstdout:\n{}\nstderr:\n{}",
            run.stdout,
            run.stderr
        );
        let report = run.json();
        let entry = &report["entries"][0];
        assert_eq!(entry["status"], "failed", "path {path}: {entry}");
        assert_eq!(entry["bundle"], serde_json::Value::Null);
        assert_eq!(entry["retained"], false);
        assert_eq!(entry["warnings"], 0);
        assert_eq!(
            entry["error"]["code"], "body_too_large",
            "path {path}: {entry}"
        );
        assert!(entry["error"].get("http_status").is_none());
        // No new bundle directory exists.
        let bundle_dirs: Vec<_> = fs::read_dir(&dest)
            .unwrap()
            .filter_map(Result::ok)
            .filter(|e| e.file_name().to_string_lossy().starts_with("127.0.0.1-"))
            .collect();
        assert!(bundle_dirs.is_empty(), "path {path}");

        // Gzip stream really decoded and exceeded the bound in decoded bytes.
        if path == "/gzip-big" {
            assert_eq!(server.count(path), 1);
        }
    }

    // Oversized content image: partial bundle with image_too_large warning.
    let dest = dir.join("image-big");
    let url = server.url("/doc-img");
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
        1,
        "stdout:\n{}\nstderr:\n{}",
        run.stdout,
        run.stderr
    );
    let report = run.json();
    let entry = &report["entries"][0];
    assert_eq!(entry["status"], "partial", "{entry}");
    assert_eq!(entry["retained"], false);
    assert_eq!(entry["warnings"], 1);
    assert!(entry["error"].is_null());
    let bundle = dest.join(entry["bundle"].as_str().unwrap());
    let (index_text, metadata, _) = read_bundle(&bundle);
    assert_eq!(metadata["status"], "partial");
    assert_eq!(metadata["assets"], serde_json::json!([]));
    assert_eq!(metadata["warnings"][0]["code"], "image_too_large");
    assert_eq!(metadata["warnings"][0]["url"], server.url("/big.png"));
    assert!(
        !bundle.join("assets").exists(),
        "no assets directory when nothing was saved"
    );
    assert!(index_text.contains(&server.url("/big.png")), "{index_text}");
}

#[test]
fn redirects_media_types_and_final_status_failures_are_classified() {
    let server = Server::new(|req| {
        let path = req.path.as_str();
        if let Some(rest) = path.strip_prefix("/ok") {
            let n: u32 = rest.parse().unwrap_or(99);
            if n >= 10 {
                return Response::html(valid_page());
            }
            return Response::redirect(302, &format!("/ok{}", n + 1));
        }
        if let Some(rest) = path.strip_prefix("/bad") {
            let n: u32 = rest.parse().unwrap_or(99);
            return Response::redirect(302, &format!("/bad{}", n + 1));
        }
        match path {
            "/nonhttp" => Response::redirect(302, "ftp://example.com/file"),
            "/credredirect" => Response::redirect(
                302,
                &format!("http://user:pass@127.0.0.1:{}/secret", req.header("host").unwrap().rsplit(':').next().unwrap()),
            ),
            "/secret" => Response::html(valid_page()),
            "/forbidden" => Response::new(403).with_header("Content-Type", "text/html").with_body(b"<html><body><p>Forbidden</p></body></html>".to_vec()),
            "/unauthorized" => Response::new(401).with_header("Content-Type", "text/html").with_body(b"<html><body><p>Unauthorized</p></body></html>".to_vec()),
            "/notfound" => Response::new(404).with_header("Content-Type", "text/html").with_body(b"<html><body><p>Not found</p></body></html>".to_vec()),
            "/servererror" => Response::new(500).with_header("Content-Type", "text/html").with_body(b"<html><body><p>Server error</p></body></html>".to_vec()),
            "/limited" => Response::new(429).with_header("Content-Type", "text/html").with_body(b"<html><body><p>Limited</p></body></html>".to_vec()),
            "/plain" => Response::new(200).with_header("Content-Type", "text/plain").with_body(b"just text".to_vec()),
            "/notype" => Response::new(200).without_content_type().with_body(b"<html><body><p>No content type</p></body></html>".to_vec()),
            "/xhtml" => Response::new(200)
                .with_header("Content-Type", "application/xhtml+xml; charset=utf-8")
                .with_body(
                    b"<html xmlns=\"http://www.w3.org/1999/xhtml\"><head><title>XHTML</title></head><body><article><h1>XHTML Doc</h1><p>This XHTML document has enough technical prose for readability extraction to keep this article as the main content of the page.</p></article></body></html>".to_vec(),
                ),
            "/empty" => Response::html("<html><head><title>Empty</title></head><body></body></html>"),
            "/imageonly" => Response::html("<html><body><img src=\"/tiny.png\" alt=\"Only an image with alt text\"></body></html>"),
            "/tiny.png" => Response::new(200).with_header("Content-Type", "image/png").with_body(vec![1, 2, 3, 4]),
            _ => Response::new(404).without_content_type(),
        }
    });
    let dir = TestDir::new("redirects-media");

    // 10 redirects followed is allowed.
    let run = run_cli(
        &[
            "--dir",
            dir.join("ok10").to_str().unwrap(),
            "--json",
            "--delay",
            "0",
            "--retries",
            "0",
            "--no-render",
            &server.url("/ok0"),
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
    assert_eq!(report["entries"][0]["source_url"], server.url("/ok0"));
    assert_eq!(report["entries"][0]["final_url"], server.url("/ok10"));
    assert_eq!(server.count("/ok10"), 1);

    // 11 redirects -> too_many_redirects and the target after the 11th is never requested.
    let run = run_cli(
        &[
            "--dir",
            dir.join("bad11").to_str().unwrap(),
            "--json",
            "--delay",
            "0",
            "--retries",
            "0",
            "--no-render",
            &server.url("/bad0"),
        ],
        dir.path(),
    );
    assert_eq!(run.code(), 1);
    let report = run.json();
    let entry = &report["entries"][0];
    assert_eq!(entry["status"], "failed");
    assert_eq!(entry["error"]["code"], "too_many_redirects");
    assert!(entry["error"].get("http_status").is_none());
    assert_eq!(server.count("/bad0"), 1);
    assert_eq!(server.count("/bad10"), 1);
    assert_eq!(server.count("/bad11"), 0);

    // Non-HTTP redirect target.
    let run = run_cli(
        &[
            "--dir",
            dir.join("nonhttp").to_str().unwrap(),
            "--json",
            "--delay",
            "0",
            "--retries",
            "0",
            "--no-render",
            &server.url("/nonhttp"),
        ],
        dir.path(),
    );
    assert_eq!(run.code(), 1);
    let report = run.json();
    assert_eq!(report["entries"][0]["error"]["code"], "non_http_url");
    assert!(report["entries"][0]["error"].get("http_status").is_none());

    // Credential-bearing redirect target is never requested.
    let run = run_cli(
        &[
            "--dir",
            dir.join("cred").to_str().unwrap(),
            "--json",
            "--delay",
            "0",
            "--retries",
            "0",
            "--no-render",
            &server.url("/credredirect"),
        ],
        dir.path(),
    );
    assert_eq!(run.code(), 1);
    let report = run.json();
    assert_eq!(report["entries"][0]["error"]["code"], "credentials_in_url");
    assert_eq!(server.count("/secret"), 0);

    // Final status failures carry http_status; 401/403/500 are never retried.
    for (path, status) in [
        ("/forbidden", 403),
        ("/unauthorized", 401),
        ("/notfound", 404),
        ("/servererror", 500),
    ] {
        server.clear_logs();
        let dest = dir.join(path.trim_start_matches('/'));
        let run = run_cli(
            &[
                "--dir",
                dest.to_str().unwrap(),
                "--json",
                "--delay",
                "0",
                "--retries",
                "2",
                "--no-render",
                &server.url(path),
            ],
            dir.path(),
        );
        assert_eq!(run.code(), 1, "path {path}");
        let report = run.json();
        let entry = &report["entries"][0];
        assert_eq!(entry["status"], "failed", "path {path}: {entry}");
        assert_eq!(
            entry["error"]["code"], "http_status",
            "path {path}: {entry}"
        );
        assert_eq!(
            entry["error"]["http_status"], status,
            "path {path}: {entry}"
        );
        assert_eq!(entry["bundle"], serde_json::Value::Null);
        assert_eq!(entry["retained"], false);
        assert_eq!(server.count(path), 1, "path {path} must not be retried");
        assert_eq!(report["error"], serde_json::Value::Null);
    }
    // A 429 with no retries left reports the final http_status, not render fallback.
    server.clear_logs();
    let dest = dir.join("limited");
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
            &server.url("/limited"),
        ],
        dir.path(),
    );
    assert_eq!(run.code(), 1);
    let report = run.json();
    assert_eq!(report["entries"][0]["error"]["code"], "http_status");
    assert_eq!(report["entries"][0]["error"]["http_status"], 429);
    assert_eq!(server.count("/limited"), 1);

    // Seed HTML bytes on missing media type still fail unsupported_media_type (HTML byte guard).
    {
        let dest = dir.join("notype");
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
                &server.url("/notype"),
            ],
            dir.path(),
        );
        assert_eq!(run.code(), 1);
        let report = run.json();
        let entry = &report["entries"][0];
        assert_eq!(entry["error"]["code"], "unsupported_media_type", "{entry}");
        assert!(entry["error"].get("http_status").is_none());
        assert_eq!(entry["bundle"], serde_json::Value::Null);
    }
    // Seed text/plain non-HTML body is now a file-only raw.txt bundle; Discovered non-HTML
    // URLs still fail unsupported_media_type.
    {
        let dest = dir.join("plain-file-only");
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
                &server.url("/plain"),
            ],
            dir.path(),
        );
        assert_eq!(run.code(), 0, "Seed text/plain file-only: {}", run.stdout);
        let report = run.json();
        let bundle = dest.join(report["entries"][0]["bundle"].as_str().unwrap());
        assert_eq!(fs::read(bundle.join("raw.txt")).unwrap(), b"just text");
        assert_eq!(
            read_json(&bundle.join("metadata.json"))["extraction"]["mode"],
            "source_document"
        );
    }
    let disc_server = Server::new(|req| match req.path.as_str() {
        "/links" => Response::html(
            "<!DOCTYPE html><html><head><title>L</title></head><body><main><article><h1>L</h1><p>This page links non-page media types for discovery checks and has enough prose to extract.</p><p><a href=\"/plain\">plain</a> <a href=\"/notype\">notype</a></p><p>Trailing words for the article body.</p></article></main></body></html>",
        ),
        "/plain" => Response::new(200)
            .with_header("Content-Type", "text/plain")
            .with_body(b"just text".to_vec()),
        "/notype" => Response::new(200)
            .without_content_type()
            .with_body(b"untyped body".to_vec()),
        _ => Response::new(404).without_content_type(),
    });
    let dest_disc = dir.join("disc-nonhtml-types");
    let run_disc = run_cli(
        &[
            "--dir",
            dest_disc.to_str().unwrap(),
            "--json",
            "--delay",
            "0",
            "--retries",
            "0",
            "--depth",
            "1",
            "--no-render",
            &disc_server.url("/links"),
        ],
        dir.path(),
    );
    assert_eq!(run_disc.code(), 0, "discovered failures leave exit 0");
    let disc_report = run_disc.json();
    for path in ["/plain", "/notype"] {
        let entry = disc_report["entries"]
            .as_array()
            .unwrap()
            .iter()
            .find(|e| e["source_url"] == disc_server.url(path))
            .unwrap_or_else(|| panic!("missing discovered entry for {path}: {disc_report}"));
        assert_eq!(
            entry["error"]["code"], "unsupported_media_type",
            "{path}: {entry}"
        );
        assert!(entry["error"].get("http_status").is_none());
        assert_eq!(entry["bundle"], serde_json::Value::Null);
    }

    // application/xhtml+xml is accepted.
    let run = run_cli(
        &[
            "--dir",
            dir.join("xhtml").to_str().unwrap(),
            "--json",
            "--delay",
            "0",
            "--retries",
            "0",
            "--no-render",
            &server.url("/xhtml"),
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
    let bundle = dir
        .join("xhtml")
        .join(report["entries"][0]["bundle"].as_str().unwrap());
    let index_text = fs::read_to_string(bundle.join("index.md")).unwrap();
    assert!(index_text.contains("XHTML Doc") || index_text.contains("XHTML"));

    // Empty and image-only HTML pages are not JavaScript shells: they fail no_usable_content.
    for path in ["/empty", "/imageonly"] {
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
        assert_eq!(
            entry["error"]["code"], "no_usable_content",
            "path {path}: {entry}"
        );
        assert_eq!(entry["bundle"], serde_json::Value::Null);
        assert_eq!(entry["retained"], false);
    }
}

#[test]
fn redirect_failures_do_not_echo_raw_locations() {
    let page_html = format!(
        "<!DOCTYPE html><html><head><title>Image Redirect</title></head><body><article><h1>Image Redirect</h1><p>{}</p><img src=\"/img/redirect\" alt=\"redirected image\"></article></body></html>",
        "This article paragraph has enough readable technical prose to keep the article as the main content during extraction. ".repeat(4)
    );
    let server = Server::new(move |req| match req.path.as_str() {
        "/cred" => Response::redirect(302, "http://user:secret@exa mple.invalid/"),
        "/data" => Response::redirect(302, "data:text/plain;base64,SECRETPAYLOAD123"),
        "/img-page" => Response::html(page_html.clone()),
        "/img/redirect" => Response::redirect(302, "data:image/png;base64,IMGDATALEAK456"),
        _ => Response::new(404).without_content_type(),
    });
    let dir = TestDir::new("redirect-message-redaction");

    for path in ["/cred", "/data"] {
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
        assert_eq!(
            run.code(),
            1,
            "path {path}\nstdout:\n{}\nstderr:\n{}",
            run.stdout,
            run.stderr
        );
        let report = run.json();
        assert_eq!(
            report["entries"][0]["error"]["code"], "non_http_url",
            "path {path}: {report}"
        );
        for forbidden in ["user:secret", "SECRETPAYLOAD123", "exa mple.invalid"] {
            assert!(
                !run.stdout.contains(forbidden),
                "path {path}: raw location leaked {forbidden:?}: {}",
                run.stdout
            );
        }
    }

    let dest = dir.join("image");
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
            &server.url("/img-page"),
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
    assert_eq!(entry["status"], "partial", "{entry}");
    assert_eq!(entry["warnings"], 1, "{entry}");
    let bundle = dest.join(entry["bundle"].as_str().unwrap());
    let metadata_text = fs::read_to_string(bundle.join("metadata.json")).unwrap();
    let index_text = fs::read_to_string(bundle.join("index.md")).unwrap();
    assert!(!metadata_text.contains("IMGDATALEAK456"), "{metadata_text}");
    assert!(!index_text.contains("IMGDATALEAK456"), "{index_text}");
}

#[test]
fn retry_policy_retry_after_and_transport_failures() {
    let count503 = Arc::new(AtomicUsize::new(0));
    let count429 = Arc::new(AtomicUsize::new(0));
    let count502 = Arc::new(AtomicUsize::new(0));
    let count504 = Arc::new(AtomicUsize::new(0));
    let count_always_429 = Arc::new(AtomicUsize::new(0));
    let count_long = Arc::new(AtomicUsize::new(0));
    let count_zero = Arc::new(AtomicUsize::new(0));
    let count_after_1s = Arc::new(AtomicUsize::new(0));
    let count_http_date = Arc::new(AtomicUsize::new(0));
    let count_chain_a = Arc::new(AtomicUsize::new(0));
    let count_chain_b = Arc::new(AtomicUsize::new(0));
    let count_drop = Arc::new(AtomicUsize::new(0));
    let count_slow = Arc::new(AtomicUsize::new(0));

    let c503 = count503.clone();
    let c429 = count429.clone();
    let c502 = count502.clone();
    let c504 = count504.clone();
    let c_always_429 = count_always_429.clone();
    let c_long = count_long.clone();
    let c_zero = count_zero.clone();
    let c_after_1s = count_after_1s.clone();
    let c_http_date = count_http_date.clone();
    let c_chain_a = count_chain_a.clone();
    let c_chain_b = count_chain_b.clone();
    let c_drop = count_drop.clone();
    let c_slow = count_slow.clone();
    let server = Server::new(move |req| {
        let path = req.path.as_str();
        // `Retry-After: 0` keeps retry-count checks fast; backoff without the header is
        // exercised by the transport-failure and cross-host cases below.
        let html_fail = || {
            Response::new(503)
                .with_header("Content-Type", "text/html")
                .with_header("Retry-After", "0")
                .with_body(b"<html><body>unavailable</body></html>".to_vec())
        };
        match path {
            "/retry503" => {
                let n = c503.fetch_add(1, Ordering::SeqCst);
                if n < 2 {
                    html_fail()
                } else {
                    Response::html(valid_page())
                }
            }
            "/retry429" => {
                let n = c429.fetch_add(1, Ordering::SeqCst);
                if n == 0 {
                    Response::new(429)
                        .with_header("Content-Type", "text/html")
                        .with_header("Retry-After", "0")
                } else {
                    Response::html(valid_page())
                }
            }
            "/retry502" => {
                let n = c502.fetch_add(1, Ordering::SeqCst);
                if n == 0 {
                    Response::new(502).with_header("Retry-After", "0")
                } else {
                    Response::html(valid_page())
                }
            }
            "/retry504" => {
                let n = c504.fetch_add(1, Ordering::SeqCst);
                if n == 0 {
                    Response::new(504).with_header("Retry-After", "0")
                } else {
                    Response::html(valid_page())
                }
            }
            "/always500" => Response::new(500).with_header("Content-Type", "text/html"),
            "/always403" => Response::new(403).with_header("Content-Type", "text/html"),
            "/always401" => Response::new(401).with_header("Content-Type", "text/html"),
            "/always429" => {
                c_always_429.fetch_add(1, Ordering::SeqCst);
                Response::new(429)
                    .with_header("Content-Type", "text/html")
                    .with_header("Retry-After", "0")
            }
            "/zero429" => {
                c_zero.fetch_add(1, Ordering::SeqCst);
                Response::new(429)
                    .with_header("Content-Type", "text/html")
                    .with_header("Retry-After", "120")
            }
            "/long429" => {
                c_long.fetch_add(1, Ordering::SeqCst);
                Response::new(429)
                    .with_header("Content-Type", "text/html")
                    .with_header("Retry-After", "120")
            }
            "/long503" => {
                c_long.fetch_add(1, Ordering::SeqCst);
                Response::new(503)
                    .with_header("Content-Type", "text/html")
                    .with_header("Retry-After", "120")
            }
            "/after1s" => {
                let n = c_after_1s.fetch_add(1, Ordering::SeqCst);
                if n == 0 {
                    Response::new(503)
                        .with_header("Content-Type", "text/html")
                        .with_header("Retry-After", "1")
                } else {
                    Response::html(valid_page())
                }
            }
            "/httpdate" => {
                let n = c_http_date.fetch_add(1, Ordering::SeqCst);
                if n == 0 {
                    let when = SystemTime::now() + Duration::from_secs(2);
                    Response::new(503)
                        .with_header("Content-Type", "text/html")
                        .with_header("Retry-After", &httpdate::fmt_http_date(when))
                } else {
                    Response::html(valid_page())
                }
            }
            "/chain-a" => {
                c_chain_a.fetch_add(1, Ordering::SeqCst);
                Response::redirect(302, "/chain-b")
            }
            "/chain-b" => {
                let n = c_chain_b.fetch_add(1, Ordering::SeqCst);
                if n == 0 {
                    Response::new(503)
                        .with_header("Content-Type", "text/html")
                        .with_header("Retry-After", "0")
                } else {
                    Response::html(valid_page())
                }
            }
            "/drop" => {
                let n = c_drop.fetch_add(1, Ordering::SeqCst);
                if n == 0 {
                    Response::drop_connection()
                } else {
                    Response::html(valid_page())
                }
            }
            "/slow" => {
                let n = c_slow.fetch_add(1, Ordering::SeqCst);
                if n == 0 {
                    Response::html(valid_page()).with_delay(Duration::from_millis(600))
                } else {
                    Response::html(valid_page())
                }
            }
            _ => Response::new(404).without_content_type(),
        }
    });
    let dir = TestDir::new("retries");

    // 429/502/503/504 and transport failures are retried; retries recover.
    let batch = [
        ("/retry503", 3usize),
        ("/retry429", 2),
        ("/retry502", 2),
        ("/retry504", 2),
        ("/drop", 2),
    ];
    for (path, expected_count) in batch {
        let dest = dir.join(path.trim_start_matches('/'));
        let run = run_cli(
            &[
                "--dir",
                dest.to_str().unwrap(),
                "--json",
                "--delay",
                "0",
                "--retries",
                "2",
                "--no-render",
                &server.url(path),
            ],
            dir.path(),
        );
        assert_eq!(
            run.code(),
            0,
            "path {path}\nstdout:\n{}\nstderr:\n{}",
            run.stdout,
            run.stderr
        );
        let report = run.json();
        assert_eq!(
            report["entries"][0]["status"], "complete",
            "path {path}: {report}"
        );
        assert_eq!(server.count(path), expected_count, "path {path} count");
        server.clear_logs();
    }

    // 500/403/401 are not retried.
    for (path, status) in [
        ("/always500", 500),
        ("/always403", 403),
        ("/always401", 401),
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
                "2",
                "--no-render",
                &server.url(path),
            ],
            dir.path(),
        );
        assert_eq!(run.code(), 1, "path {path}");
        let report = run.json();
        assert_eq!(report["entries"][0]["error"]["code"], "http_status");
        assert_eq!(report["entries"][0]["error"]["http_status"], status);
        assert_eq!(server.count(path), 1, "path {path} must not be retried");
        server.clear_logs();
    }

    // Retries exhausted on 429 / zero retries report final http_status, not retry_after_too_long.
    let dest = dir.join("always429");
    let run = run_cli(
        &[
            "--dir",
            dest.to_str().unwrap(),
            "--json",
            "--delay",
            "0",
            "--retries",
            "2",
            "--no-render",
            &server.url("/always429"),
        ],
        dir.path(),
    );
    assert_eq!(run.code(), 1);
    let report = run.json();
    assert_eq!(report["entries"][0]["error"]["code"], "http_status");
    assert_eq!(report["entries"][0]["error"]["http_status"], 429);
    assert_eq!(count_always_429.load(Ordering::SeqCst), 3);
    server.clear_logs();

    let dest = dir.join("zero429");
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
            &server.url("/zero429"),
        ],
        dir.path(),
    );
    assert_eq!(run.code(), 1);
    let report = run.json();
    assert_eq!(report["entries"][0]["error"]["code"], "http_status");
    assert_eq!(report["entries"][0]["error"]["http_status"], 429);
    assert_eq!(count_zero.load(Ordering::SeqCst), 1);
    server.clear_logs();

    // Retry-After > 60 seconds fails immediately only when a retry would otherwise happen.
    let start = Instant::now();
    let dest = dir.join("long429");
    let run = run_cli(
        &[
            "--dir",
            dest.to_str().unwrap(),
            "--json",
            "--delay",
            "0",
            "--retries",
            "2",
            "--no-render",
            &server.url("/long429"),
        ],
        dir.path(),
    );
    assert_eq!(run.code(), 1);
    assert!(
        start.elapsed() < Duration::from_secs(5),
        "must not wait for a 120s Retry-After"
    );
    let report = run.json();
    let entry = &report["entries"][0];
    assert_eq!(entry["error"]["code"], "retry_after_too_long");
    assert_eq!(entry["error"]["http_status"], 429);
    assert_eq!(count_long.load(Ordering::SeqCst), 1);
    server.clear_logs();

    count_long.store(0, Ordering::SeqCst);
    let dest = dir.join("long503");
    let run = run_cli(
        &[
            "--dir",
            dest.to_str().unwrap(),
            "--json",
            "--delay",
            "0",
            "--retries",
            "1",
            "--no-render",
            &server.url("/long503"),
        ],
        dir.path(),
    );
    assert_eq!(run.code(), 1);
    let report = run.json();
    assert_eq!(
        report["entries"][0]["error"]["code"],
        "retry_after_too_long"
    );
    assert_eq!(report["entries"][0]["error"]["http_status"], 503);
    assert_eq!(count_long.load(Ordering::SeqCst), 1);
    server.clear_logs();

    // Retry-After seconds <= 60 is honored as a cooldown before the retry.
    let dest = dir.join("after1s");
    let run = run_cli(
        &[
            "--dir",
            dest.to_str().unwrap(),
            "--json",
            "--delay",
            "0",
            "--retries",
            "1",
            "--no-render",
            &server.url("/after1s"),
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
    let logs: Vec<_> = server
        .logs()
        .into_iter()
        .filter(|l| l.path == "/after1s")
        .collect();
    assert_eq!(logs.len(), 2);
    let gap = logs[1].started.duration_since(logs[0].finished.unwrap());
    assert!(
        gap >= Duration::from_millis(850),
        "Retry-After gap was {gap:?}"
    );
    server.clear_logs();

    // Retry-After HTTP-date is honored.
    let dest = dir.join("httpdate");
    let run = run_cli(
        &[
            "--dir",
            dest.to_str().unwrap(),
            "--json",
            "--delay",
            "0",
            "--retries",
            "1",
            "--no-render",
            &server.url("/httpdate"),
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
    let logs: Vec<_> = server
        .logs()
        .into_iter()
        .filter(|l| l.path == "/httpdate")
        .collect();
    assert_eq!(logs.len(), 2);
    let gap = logs[1].started.duration_since(logs[0].finished.unwrap());
    assert!(
        gap >= Duration::from_millis(700),
        "HTTP-date Retry-After gap was {gap:?}"
    );
    server.clear_logs();

    // Retry restarts from the original URL (redirect chain re-followed).
    let dest = dir.join("chain");
    let run = run_cli(
        &[
            "--dir",
            dest.to_str().unwrap(),
            "--json",
            "--delay",
            "0",
            "--retries",
            "1",
            "--no-render",
            &server.url("/chain-a"),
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
    assert_eq!(count_chain_a.load(Ordering::SeqCst), 2);
    assert_eq!(count_chain_b.load(Ordering::SeqCst), 2);
    let paths = server.paths();
    assert_eq!(paths, vec!["/chain-a", "/chain-b", "/chain-a", "/chain-b"]);
    server.clear_logs();

    // Per-attempt timeout is a retryable transport failure.
    let dest = dir.join("slow");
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
            "150ms",
            "--no-render",
            &server.url("/slow"),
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
    assert_eq!(count_slow.load(Ordering::SeqCst), 2);

    // Retries through a cross-host redirect wait out Retry-After/backoff before
    // restarting from the original host, while the failed host keeps its cooldown.
    let cross_fail_count = Arc::new(AtomicUsize::new(0));
    let cross_fail_for_handler = cross_fail_count.clone();
    let cross_backoff_count = Arc::new(AtomicUsize::new(0));
    let cross_backoff_for_handler = cross_backoff_count.clone();
    let cross_target = Server::new(move |req| match req.path.as_str() {
        "/fail-retry-after" => {
            let n = cross_fail_for_handler.fetch_add(1, Ordering::SeqCst);
            if n == 0 {
                Response::new(503)
                    .with_header("Content-Type", "text/html")
                    .with_header("Retry-After", "1")
            } else {
                Response::html(valid_page())
            }
        }
        "/fail-backoff" => {
            let n = cross_backoff_for_handler.fetch_add(1, Ordering::SeqCst);
            if n == 0 {
                Response::new(503).with_header("Content-Type", "text/html")
            } else {
                Response::html(valid_page())
            }
        }
        _ => Response::new(404).without_content_type(),
    });
    let cross_target_base = cross_target.base();
    let cross_source = Server::new({
        let base = cross_target_base.clone();
        move |req| match req.path.as_str() {
            "/start-retry-after" => Response::redirect(302, &format!("{base}/fail-retry-after")),
            "/start-backoff" => Response::redirect(302, &format!("{base}/fail-backoff")),
            _ => Response::new(404).without_content_type(),
        }
    });
    let dest = dir.join("cross-host-retry-after");
    let run = run_cli(
        &[
            "--dir",
            dest.to_str().unwrap(),
            "--json",
            "--delay",
            "0",
            "--retries",
            "1",
            "--no-render",
            &cross_source.url("/start-retry-after"),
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
    let source_logs: Vec<_> = cross_source
        .logs()
        .into_iter()
        .filter(|log| log.path == "/start-retry-after")
        .collect();
    let target_logs: Vec<_> = cross_target
        .logs()
        .into_iter()
        .filter(|log| log.path == "/fail-retry-after")
        .collect();
    assert_eq!(source_logs.len(), 2);
    assert_eq!(target_logs.len(), 2);
    let gap = source_logs[1]
        .started
        .duration_since(target_logs[0].finished.unwrap());
    assert!(
        gap >= Duration::from_millis(850),
        "cross-host Retry-After gap was {gap:?}"
    );
    cross_source.clear_logs();
    cross_target.clear_logs();

    let dest = dir.join("cross-host-backoff");
    let run = run_cli(
        &[
            "--dir",
            dest.to_str().unwrap(),
            "--json",
            "--delay",
            "0",
            "--retries",
            "1",
            "--no-render",
            &cross_source.url("/start-backoff"),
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
    let source_logs: Vec<_> = cross_source
        .logs()
        .into_iter()
        .filter(|log| log.path == "/start-backoff")
        .collect();
    let target_logs: Vec<_> = cross_target
        .logs()
        .into_iter()
        .filter(|log| log.path == "/fail-backoff")
        .collect();
    assert_eq!(source_logs.len(), 2);
    assert_eq!(target_logs.len(), 2);
    let gap = source_logs[1]
        .started
        .duration_since(target_logs[0].finished.unwrap());
    assert!(
        gap >= Duration::from_millis(100),
        "cross-host backoff gap was {gap:?}"
    );

    // Transport failure exhausted -> http_request_failed (no http_status).
    let drop_server = Server::new(|req| match req.path.as_str() {
        "/always-drop" => Response::drop_connection(),
        _ => Response::new(404).without_content_type(),
    });
    let dest = dir.join("always-drop");
    let run = run_cli(
        &[
            "--dir",
            dest.to_str().unwrap(),
            "--json",
            "--delay",
            "0",
            "--retries",
            "1",
            "--no-render",
            &drop_server.url("/always-drop"),
        ],
        dir.path(),
    );
    assert_eq!(run.code(), 1);
    let report = run.json();
    assert_eq!(report["entries"][0]["error"]["code"], "http_request_failed");
    assert!(report["entries"][0]["error"].get("http_status").is_none());
    assert_eq!(drop_server.count("/always-drop"), 2);
}

#[test]
fn page_and_image_requests_send_honest_accept_headers() {
    let seen: Arc<std::sync::Mutex<Vec<Request>>> = Arc::default();
    let record = Arc::clone(&seen);
    let server = Server::new(move |req| {
        record.lock().unwrap().push(req.clone());
        match req.path.as_str() {
            "/page" => Response::html(article_html(
                "Headers",
                "<img src=\"/img.png\" alt=\"img\">",
            )),
            "/img.png" => Response::new(200)
                .with_header("Content-Type", "image/png")
                .with_body(b"\x89PNG\r\n\x1a\npng".to_vec()),
            _ => Response::new(404).without_content_type(),
        }
    });
    let dir = TestDir::new("accept-headers");
    let dest = dir.join("dest");
    let run = run_cli(
        &[
            "--dir",
            dest.to_str().unwrap(),
            "--json",
            "--delay",
            "0",
            "--no-render",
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
    let seen = seen.lock().unwrap().clone();
    assert_eq!(seen.len(), 2, "{seen:#?}");
    for req in seen {
        let path = req.path.as_str();
        let expected_accept = match path {
            "/page" => "text/markdown, text/html;q=0.9, application/xhtml+xml;q=0.9",
            "/img.png" => "image/avif,image/webp,image/png,image/svg+xml,image/*;q=0.8",
            other => panic!("unexpected request {other}"),
        };
        assert_eq!(req.header("accept"), Some(expected_accept), "path {path}");
        assert_eq!(
            req.header("accept-language"),
            Some("en, *;q=0.5"),
            "path {path}"
        );
    }
}

fn challenge_title_page(title: &str) -> Vec<u8> {
    format!(
        "<!DOCTYPE html><html><head><title>{title}</title></head><body><noscript>Enable JavaScript and cookies to continue</noscript><script src=\"/challenge.js\"></script></body></html>"
    )
    .into_bytes()
}

/// Run one URL in the default render mode with an empty browser cache, so any
/// browser attempt would surface as `browser_missing` instead of the expected code.
fn run_default_mode(dir: &TestDir, label: &str, url: &str, retries: &str) -> serde_json::Value {
    let run = run_json(dir, &dir.join(label), &["--retries", retries, url], true);
    assert_eq!(
        run.code(),
        1,
        "stdout:\n{}\nstderr:\n{}",
        run.stdout,
        run.stderr
    );
    let report = run.json();
    assert!(report["error"].is_null(), "{report}");
    report["entries"][0].clone()
}

fn assert_bot_challenge(entry: &serde_json::Value, status: u16) {
    assert_eq!(entry["status"], "failed", "{entry}");
    assert!(entry["bundle"].is_null(), "{entry}");
    assert_eq!(entry["error"]["code"], "bot_challenge", "{entry}");
    assert_eq!(entry["error"]["http_status"], status, "{entry}");
    let message = entry["error"]["message"].as_str().unwrap();
    assert!(message.contains("human browser check"), "{message}");
}

#[test]
fn vendor_challenge_headers_fail_as_bot_challenge_without_retry_or_browser() {
    let shell = shell_unusable_html();
    let server = Server::new(move |req| match req.path.as_str() {
        "/cf-403" => Response::new(403)
            .with_header("Content-Type", "text/html")
            .with_header("cf-mitigated", "challenge")
            .with_body(challenge_title_page("Checking")),
        "/cf-503" => Response::new(503)
            .with_header("Content-Type", "text/html")
            .with_header("cf-mitigated", "challenge")
            .with_body(b"<html></html>".to_vec()),
        // A 2xx challenge response is not a JavaScript shell to render.
        "/cf-200" => Response::html(shell.clone()).with_header("cf-mitigated", "challenge"),
        "/waf-202" => Response::new(202)
            .with_header("Content-Type", "text/html")
            .with_header("x-amzn-waf-action", "challenge")
            .with_body(Vec::new()),
        _ => Response::new(404).without_content_type(),
    });
    let dir = TestDir::new("bot-challenge-headers");
    for (path, status) in [
        ("/cf-403", 403),
        ("/cf-503", 503),
        ("/cf-200", 200),
        ("/waf-202", 202),
    ] {
        let entry = run_default_mode(&dir, &path[1..], &server.url(path), "2");
        assert_bot_challenge(&entry, status);
        assert_eq!(server.count(path), 1, "{path} must not be retried");
    }
}

#[test]
fn failure_diagnostics_report_matched_response_facts() {
    let long_title = "A".repeat(150);
    let long_page = format!(
        "<!DOCTYPE html><html><head><title>{long_title}</title></head><body>forbidden</body></html>"
    );
    let server = Server::new(move |req| {
        match req.path.as_str() {
        "/cf-header" => Response::new(403)
            .with_header("Content-Type", "text/html; charset=utf-8")
            .with_header("cf-mitigated", "challenge")
            .with_body(challenge_title_page("Checking")),
        "/waf-captcha" => Response::new(202)
            .with_header("Content-Type", "text/html")
            .with_header("x-amzn-waf-action", "captcha")
            .with_body(Vec::new()),
        "/moment" => Response::new(403)
            .with_header("Content-Type", "text/html; charset=utf-8")
            .with_body(b"<html><head><title>  Just a   moment... </title></head><body>checking</body></html>".to_vec()),
        "/forbidden" => Response::new(403)
            .with_header("Content-Type", "text/html; charset=utf-8")
            .with_body(b"<html><head><title>Access denied</title></head><body>no</body></html>".to_vec()),
        "/missing" => Response::new(404)
            .with_header("Content-Type", "text/html")
            .with_body(b"<html><head><title>Page not found</title></head><body>missing</body></html>".to_vec()),
        "/long429" => Response::new(429)
            .with_header("Content-Type", "text/html")
            .with_header("Retry-After", "120")
            .with_body(b"<html><head><title>Slow Down</title></head><body>wait</body></html>".to_vec()),
        "/links" => Response::html(
            "<!DOCTYPE html><html><head><title>Links</title></head><body><main><article><h1>Links</h1><p>This page links to a plain text target so plain text is captured as a discovered URL and fails media type policy.</p><p><a href=\"/plain\">plain target</a></p><p>More trailing prose words for main extraction.</p></article></main></body></html>",
        ),
        "/plain" => Response::new(200)
            .with_header("Content-Type", "text/plain")
            .with_body(b"plain text".to_vec()),
        "/blank" => Response::html(
            "<!DOCTYPE html><html><head><title>Blank Page</title></head><body></body></html>",
        ),
        "/long-title" => Response::new(403)
            .with_header("Content-Type", "text/html")
            .with_body(long_page.clone().into_bytes()),
        _ => Response::new(404).without_content_type(),
    }
    });
    let dir = TestDir::new("failure-diagnostics");
    let dest = dir.join("dest");
    let paths = [
        ("cf-header", "/cf-header"),
        ("waf-captcha", "/waf-captcha"),
        ("moment", "/moment"),
        ("forbidden", "/forbidden"),
        ("missing", "/missing"),
        ("links", "/links"),
        ("blank", "/blank"),
        ("long-title", "/long-title"),
    ];
    let mut args: Vec<String> = vec![
        "--dir".into(),
        dest.to_str().unwrap().into(),
        "--json".into(),
        "--delay".into(),
        "0".into(),
        "--retries".into(),
        "2".into(),
        "--no-render".into(),
        "--depth".into(),
        "1".into(),
    ];
    args.extend(paths.iter().map(|(_, path)| server.url(path)));
    let arg_refs: Vec<&str> = args.iter().map(String::as_str).collect();
    let run = run_cli(&arg_refs, dir.path());
    assert_eq!(
        run.code(),
        1,
        "stdout:\n{}\nstderr:\n{}",
        run.stdout,
        run.stderr
    );
    let report = run.json();
    assert_eq!(report["schema_version"], 3, "{report}");
    let entries = report["entries"].as_array().unwrap();
    let entry = |label: &str| -> &serde_json::Value {
        entries
            .iter()
            .find(|entry| entry["source_url"] == server.url(&format!("/{label}")))
            .unwrap_or_else(|| panic!("missing entry {label}: {entries:?}"))
    };

    // Challenge header: structured signal and content type, specific message.
    let cf = &entry("cf-header")["error"];
    assert_eq!(cf["code"], "bot_challenge", "{cf}");
    assert_eq!(cf["http_status"], 403, "{cf}");
    assert_eq!(
        cf["diagnostics"],
        serde_json::json!({
            "content_type": "text/html; charset=utf-8",
            "challenge_signal": {"kind": "header", "name": "cf-mitigated", "value": "challenge"}
        }),
        "{cf}"
    );
    let message = cf["message"].as_str().unwrap();
    assert!(message.contains("human browser check"), "{message}");
    assert!(message.contains("cf-mitigated: challenge"), "{message}");

    let waf = &entry("waf-captcha")["error"];
    assert_eq!(waf["code"], "bot_challenge", "{waf}");
    assert_eq!(waf["http_status"], 202, "{waf}");
    assert_eq!(
        waf["diagnostics"]["challenge_signal"],
        serde_json::json!({"kind": "header", "name": "x-amzn-waf-action", "value": "captcha"}),
        "{waf}"
    );

    // Challenge title: normalized title plus title signal.
    let moment = &entry("moment")["error"];
    assert_eq!(moment["code"], "bot_challenge", "{moment}");
    assert_eq!(moment["http_status"], 403, "{moment}");
    assert_eq!(
        moment["diagnostics"],
        serde_json::json!({
            "content_type": "text/html; charset=utf-8",
            "title": "Just a moment...",
            "challenge_signal": {"kind": "title"}
        }),
        "{moment}"
    );
    assert!(
        moment["message"]
            .as_str()
            .unwrap()
            .contains("Just a moment..."),
        "{moment}"
    );

    // Ordinary error responses keep content type and title for the message.
    for (label, status, title) in [
        ("forbidden", 403, "Access denied"),
        ("missing", 404, "Page not found"),
    ] {
        let err = &entry(label)["error"];
        assert_eq!(err["code"], "http_status", "{err}");
        assert_eq!(err["http_status"], status, "{err}");
        assert_eq!(err["diagnostics"]["title"], title, "{err}");
        assert!(err["diagnostics"]["content_type"].is_string(), "{err}");
        assert!(err["message"].as_str().unwrap().contains(title), "{err}");
    }

    // Discovered non-HTML media type failure keeps response facts too (`links` seed
    // links to `/plain`, so the entry with source_url `/plain` is Discovered).
    let plain = &entry("plain")["error"];
    assert_eq!(plain["code"], "unsupported_media_type", "{plain}");
    assert_eq!(
        plain["diagnostics"],
        serde_json::json!({"content_type": "text/plain"}),
        "{plain}"
    );
    let blank = &entry("blank")["error"];
    assert_eq!(blank["code"], "no_usable_content", "{blank}");
    assert_eq!(
        blank["diagnostics"],
        serde_json::json!({"content_type": "text/html; charset=utf-8", "title": "Blank Page"}),
        "{blank}"
    );
    assert!(
        blank["message"].as_str().unwrap().contains("Blank Page"),
        "{blank}"
    );

    // Titles are whitespace collapsed and bounded.
    let long_err = &entry("long-title")["error"];
    let title = long_err["diagnostics"]["title"].as_str().unwrap();
    assert!(title.ends_with("..."), "{long_err}");
    assert!(title.chars().count() <= 123, "{long_err}");

    // Retry-After over the limit keeps the actual delay. Run separately so the
    // resulting 60-second host cooldown does not slow the rest of the test.
    let long_dest = dir.join("dest-long");
    let long_run = run_cli(
        &[
            "--dir",
            long_dest.to_str().unwrap(),
            "--json",
            "--delay",
            "0",
            "--retries",
            "2",
            "--no-render",
            &server.url("/long429"),
        ],
        dir.path(),
    );
    assert_eq!(
        long_run.code(),
        1,
        "stdout:\n{}\nstderr:\n{}",
        long_run.stdout,
        long_run.stderr
    );
    let long_report = long_run.json();
    let long = &long_report["entries"][0]["error"];
    assert_eq!(long["code"], "retry_after_too_long", "{long}");
    assert_eq!(long["http_status"], 429, "{long}");
    assert_eq!(
        long["diagnostics"],
        serde_json::json!({
            "content_type": "text/html",
            "title": "Slow Down",
            "retry_after_seconds": 120
        }),
        "{long}"
    );
    assert!(
        long["message"].as_str().unwrap().contains("120 seconds"),
        "{long}"
    );
}

#[test]
fn interstitial_titles_on_blocking_statuses_fail_as_bot_challenge() {
    let server = Server::new(|req| match req.path.as_str() {
        "/moment-503" => Response::new(503)
            .with_header("Content-Type", "text/html; charset=utf-8")
            .with_body(challenge_title_page("Just a moment...")),
        "/moment-429" => Response::new(429)
            .with_header("Content-Type", "text/html")
            .with_body(challenge_title_page("  Just a   moment... ")),
        "/attention-403" => Response::new(403)
            .with_header("Content-Type", "text/html")
            .with_body(challenge_title_page("Attention Required! | Cloudflare")),
        // An ordinary 403 page is still a plain HTTP status failure.
        "/forbidden" => Response::new(403)
            .with_header("Content-Type", "text/html")
            .with_body(challenge_title_page("403 Forbidden")),
        // The interstitial title only counts on blocking statuses.
        "/not-found" => Response::new(404)
            .with_header("Content-Type", "text/html")
            .with_body(challenge_title_page("Just a moment...")),
        _ => Response::new(404).without_content_type(),
    });
    let dir = TestDir::new("bot-challenge-titles");
    for (path, status) in [
        ("/moment-503", 503),
        ("/moment-429", 429),
        ("/attention-403", 403),
    ] {
        let entry = run_default_mode(&dir, &path[1..], &server.url(path), "2");
        assert_bot_challenge(&entry, status);
        assert_eq!(server.count(path), 1, "{path} must not be retried");
    }
    for (path, status) in [("/forbidden", 403), ("/not-found", 404)] {
        let entry = run_default_mode(&dir, &path[1..], &server.url(path), "2");
        assert_eq!(entry["error"]["code"], "http_status", "{entry}");
        assert_eq!(entry["error"]["http_status"], status, "{entry}");
    }
    assert_eq!(server.count("/challenge.js"), 0);
}

#[test]
fn foreign_namespace_titles_are_not_html_document_titles() {
    let svg_challenge =
        b"<!DOCTYPE html><html><head></head><body><svg><title>Just a moment...</title></svg><p>Forbidden</p></body></html>".to_vec();
    let svg_diagram =
        b"<!DOCTYPE html><html><head></head><body><svg><title>Diagram</title></svg><p>Not found</p></body></html>".to_vec();
    let head_and_svg =
        b"<!DOCTYPE html><html><head><title>Access denied</title></head><body><svg><title>Just a moment...</title></svg><p>Forbidden</p></body></html>".to_vec();
    let server = Server::new(move |req| match req.path.as_str() {
        "/svg-403" => Response::new(403)
            .with_header("Content-Type", "text/html; charset=utf-8")
            .with_body(svg_challenge.clone()),
        "/svg-404" => Response::new(404)
            .with_header("Content-Type", "text/html; charset=utf-8")
            .with_body(svg_diagram.clone()),
        "/head-and-svg-403" => Response::new(403)
            .with_header("Content-Type", "text/html; charset=utf-8")
            .with_body(head_and_svg.clone()),
        _ => Response::new(404).without_content_type(),
    });
    let dir = TestDir::new("foreign-title");
    let run_case = |path: &str| -> serde_json::Value {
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
        assert_eq!(
            run.code(),
            1,
            "path {path}\nstdout:\n{}\nstderr:\n{}",
            run.stdout,
            run.stderr
        );
        let report = run.json();
        report["entries"][0]["error"].clone()
    };

    // An SVG <title> is not an HTML document title, so "Just a moment..." is not
    // a challenge signal on a blocking status.
    let err = run_case("/svg-403");
    assert_eq!(err["code"], "http_status", "{err}");
    assert_eq!(err["http_status"], 403, "{err}");
    assert_eq!(
        err["diagnostics"],
        serde_json::json!({"content_type": "text/html; charset=utf-8"}),
        "{err}"
    );
    assert!(
        err["diagnostics"].get("challenge_signal").is_none(),
        "{err}"
    );

    // Ordinary failure diagnostics do not report an SVG <title> as the page title.
    let err = run_case("/svg-404");
    assert_eq!(err["code"], "http_status", "{err}");
    assert_eq!(err["http_status"], 404, "{err}");
    assert_eq!(
        err["diagnostics"],
        serde_json::json!({"content_type": "text/html; charset=utf-8"}),
        "{err}"
    );

    // An HTML <head> title still wins over a later SVG <title>.
    let err = run_case("/head-and-svg-403");
    assert_eq!(err["code"], "http_status", "{err}");
    assert_eq!(err["http_status"], 403, "{err}");
    assert_eq!(
        err["diagnostics"],
        serde_json::json!({
            "content_type": "text/html; charset=utf-8",
            "title": "Access denied"
        }),
        "{err}"
    );
}

#[test]
fn oversized_challenge_titles_are_detected_before_status_and_size_rejection() {
    const MAX_HTML: usize = 8 * 1024 * 1024;
    fn oversized_html(title: &str) -> Vec<u8> {
        let mut body = Vec::with_capacity(MAX_HTML + 512);
        body.extend_from_slice(
            format!("<!DOCTYPE html><html><head><title>{title}</title></head><body><p>").as_bytes(),
        );
        body.resize(body.len() + MAX_HTML + 100, b'x');
        body.extend_from_slice(b"</p></body></html>");
        body
    }
    let server = Server::new(|req| match req.path.as_str() {
        "/moment-403" => Response::new(403)
            .with_header("Content-Type", "text/html; charset=utf-8")
            .with_body(oversized_html("Just a moment...")),
        "/forbidden-403" => Response::new(403)
            .with_header("Content-Type", "text/html")
            .with_body(oversized_html("Access denied")),
        "/notfound-404" => Response::new(404)
            .with_header("Content-Type", "text/html")
            .with_body(oversized_html("Just a moment...")),
        "/ok-big" => Response::html("").with_body(oversized_html("Big Page")),
        _ => Response::new(404).without_content_type(),
    });
    let dir = TestDir::new("oversized-challenge-title");
    let run_case = |path: &str| -> (CliRun, serde_json::Value) {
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
        assert_eq!(
            run.code(),
            1,
            "path {path}\nstdout:\n{}\nstderr:\n{}",
            run.stdout,
            run.stderr
        );
        let report = run.json();
        let bundle_dirs: Vec<_> = fs::read_dir(&dest)
            .unwrap()
            .filter_map(Result::ok)
            .filter(|e| e.file_name().to_string_lossy().starts_with("127.0.0.1-"))
            .collect();
        assert!(bundle_dirs.is_empty(), "path {path} must leave no bundle");
        (run, report["entries"][0].clone())
    };

    // A blocking-status HTML response over the size bound is still a bot challenge.
    let (run, entry) = run_case("/moment-403");
    assert_bot_challenge(&entry, 403);
    assert_eq!(
        entry["error"]["diagnostics"],
        serde_json::json!({
            "content_type": "text/html; charset=utf-8",
            "title": "Just a moment...",
            "challenge_signal": {"kind": "title"}
        }),
        "{entry}"
    );
    assert!(
        !run.stdout.contains(&"x".repeat(200)),
        "raw response body leaked into the report"
    );

    // Ordinary blocking-status error pages over the size bound stay http_status.
    let (_, entry) = run_case("/forbidden-403");
    assert_eq!(entry["error"]["code"], "http_status", "{entry}");
    assert_eq!(entry["error"]["http_status"], 403, "{entry}");
    assert_eq!(
        entry["error"]["diagnostics"]["title"], "Access denied",
        "{entry}"
    );
    assert!(
        entry["error"]["diagnostics"]
            .get("challenge_signal")
            .is_none(),
        "{entry}"
    );

    // A challenge title on a non-blocking status is not a challenge signal.
    let (_, entry) = run_case("/notfound-404");
    assert_eq!(entry["error"]["code"], "http_status", "{entry}");
    assert_eq!(entry["error"]["http_status"], 404, "{entry}");
    assert_eq!(
        entry["error"]["diagnostics"]["title"], "Just a moment...",
        "{entry}"
    );
    assert!(
        entry["error"]["diagnostics"]
            .get("challenge_signal")
            .is_none(),
        "{entry}"
    );

    // Oversized 2xx HTML still fails body_too_large and is never captured.
    let (_, entry) = run_case("/ok-big");
    assert_eq!(entry["error"]["code"], "body_too_large", "{entry}");
    assert!(entry["error"].get("http_status").is_none(), "{entry}");
}
