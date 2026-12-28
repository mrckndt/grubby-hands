mod common;

use std::fs;
use std::path::Path;
use std::time::Duration;

use common::*;
use grubby_hands::{
    BrowserEngine, CaptureConfig, CaptureError, CaptureReport, ChallengeSignal, ConfigErrorCode,
    EntryError, EntryErrorCode, EntryStatus, ErrorDiagnostics, LinkScope, LinksNotFollowed,
    RenderMode, RunErrorCode, RunErrorInfo,
};

fn quiet_config(dest: &Path) -> CaptureConfig {
    CaptureConfig::new(dest)
        .with_render_mode(RenderMode::Never)
        .with_delay(Duration::ZERO)
        .with_retries(0)
        .with_concurrency(2)
        .with_timeout(Duration::from_secs(10))
}

fn expect_config_error(result: Result<CaptureReport, CaptureError>) -> grubby_hands::ConfigError {
    match result {
        Err(CaptureError::Config(err)) => err,
        other => panic!("expected CaptureError::Config, got {other:?}"),
    }
}

fn expect_run_error(
    result: Result<CaptureReport, CaptureError>,
) -> (RunErrorCode, String, CaptureReport) {
    match result {
        Err(CaptureError::Run {
            code,
            message,
            report,
        }) => (code, message, report),
        other => panic!("expected CaptureError::Run, got {other:?}"),
    }
}

/// A run error's report is a real report shell: the run's own start time, the
/// normalized destination, the run error, and only finalized entries.
fn assert_run_error_report(
    report: &CaptureReport,
    code: RunErrorCode,
    message: &str,
    destination: &str,
    called_at: &str,
) {
    assert_eq!(report.schema_version, 3);
    assert_eq!(report.tool_version, env!("CARGO_PKG_VERSION"));
    assert_eq!(report.destination, destination);
    assert!(report.started_at.ends_with('Z') && report.started_at.len() == 20);
    assert!(report.finished_at.ends_with('Z') && report.finished_at.len() == 20);
    assert!(
        called_at <= report.started_at.as_str() && report.started_at <= report.finished_at,
        "called {called_at}, started {}, finished {}",
        report.started_at,
        report.finished_at
    );
    assert_eq!(
        report.error,
        Some(RunErrorInfo {
            code,
            message: message.to_string(),
        })
    );
    assert!(report.entries.is_empty());
}

fn utc_now_second() -> String {
    let now = time::OffsetDateTime::now_utc();
    format!(
        "{:04}-{:02}-{:02}T{:02}:{:02}:{:02}Z",
        now.year(),
        u8::from(now.month()),
        now.day(),
        now.hour(),
        now.minute(),
        now.second()
    )
}

#[tokio::test]
async fn async_capture_writes_bundle_and_returns_report() {
    let png = b"\x89PNG\r\n\x1a\nlibrary-png".to_vec();
    let png_for_handler = png.clone();
    let server = Server::new(move |req| match req.path.as_str() {
        "/docs/page" => Response::html(
            "<!DOCTYPE html><html><head><title>Library Page</title><meta property=\"og:site_name\" content=\"Lib Docs\"></head><body><main><article><h1>Library Page</h1><p>This library fixture article has enough technical prose for readability extraction to keep it as the main content and includes an image below.</p><p><img src=\"/img/pic.png\" alt=\"Picture\"></p></article></main></body></html>",
        ),
        "/img/pic.png" => Response::new(200)
            .with_header("Content-Type", "image/png")
            .with_body(png_for_handler.clone()),
        _ => Response::new(404).without_content_type(),
    });
    let dir = TestDir::new("library-async");
    let dest = dir.join("dest");
    let config = quiet_config(&dest);
    let url = server.url("/docs/page");
    let report = grubby_hands::capture(std::slice::from_ref(&url), &config)
        .await
        .unwrap();

    assert_eq!(report.schema_version, 3);
    assert_eq!(report.tool_version, env!("CARGO_PKG_VERSION"));
    assert_eq!(report.destination, dest.to_str().unwrap());
    assert!(report.error.is_none());
    assert!(report.started_at.ends_with('Z') && report.started_at.len() == 20);
    assert!(report.finished_at.ends_with('Z') && report.finished_at.len() == 20);
    assert_eq!(report.entries.len(), 1);
    let entry = &report.entries[0];
    assert_eq!(entry.source_url, url);
    assert_eq!(entry.final_url.as_deref(), Some(url.as_str()));
    assert_eq!(entry.status, EntryStatus::Complete);
    assert!(!entry.retained);
    assert_eq!(entry.warnings, 0);
    assert!(entry.error.is_none());
    let bundle_name = entry.bundle.clone().unwrap();
    assert!(bundle_name.starts_with(&format!("127.0.0.1-{}-page-", server.port())));

    assert!(
        !dest.join("grubby-hands-manifest.json").exists(),
        "no destination-root manifest is written"
    );

    let bundle = dest.join(&bundle_name);
    let raw = fs::read(bundle.join("raw.html")).unwrap();
    assert!(raw.starts_with(b"<!DOCTYPE html>"));
    let (_, metadata, parsed) = read_bundle(&bundle);
    assert_eq!(metadata["schema_version"], 4);
    assert_eq!(metadata["status"], "complete");
    assert_eq!(metadata["source_url"], url);
    assert_eq!(metadata["final_url"], url);
    assert_eq!(metadata["http_status"], 200);
    assert_eq!(metadata["fetch"]["mode"], "http");
    assert!(metadata["fetch"]["browser"].is_null());
    assert_eq!(metadata["extraction"]["title"], "Library Page");
    let assets = metadata["assets"].as_array().unwrap();
    assert_eq!(assets.len(), 1);
    assert_eq!(assets[0]["url"], server.url("/img/pic.png"));
    assert_eq!(assets[0]["bytes"], png.len() as u64);
    assert_eq!(assets[0]["sha256"], sha256_hex(&png));
    assert_eq!(
        fs::read(bundle.join(assets[0]["path"].as_str().unwrap())).unwrap(),
        png
    );
    assert_eq!(
        parsed.frontmatter.get("title").map(String::as_str),
        Some("Library Page")
    );
    assert!(parsed.body.contains(assets[0]["path"].as_str().unwrap()));
}

#[tokio::test]
async fn relative_destination_display_is_lexically_normalized() {
    let server = Server::new(|_| Response::html(article_html("Relative", "")));
    let dir = TestDir::new("library-relative-dest");
    let raw_dest = dir.join("nested/../dest/./sub");
    let config = quiet_config(&raw_dest);
    let report = grubby_hands::capture(&[server.url("/p")], &config)
        .await
        .unwrap();
    let expected = dir.join("dest/sub");
    assert_eq!(report.destination, expected.to_str().unwrap());
    let bundle = expected.join(report.entries[0].bundle.as_ref().unwrap());
    assert!(bundle.join("metadata.json").is_file());
    assert!(!expected.join("grubby-hands-manifest.json").exists());
}

#[tokio::test]
async fn capture_one_returns_single_entry_report_without_writing_root_manifest() {
    let server = Server::new(|req| match req.path.as_str() {
        "/one" => Response::html(article_html("One", "")),
        "/two" => Response::html(article_html("Two", "")),
        _ => Response::new(404).without_content_type(),
    });
    let dir = TestDir::new("library-one");
    let dest = dir.join("dest");
    let config = quiet_config(&dest);
    let u1 = server.url("/one");
    let u2 = server.url("/two");

    let first = grubby_hands::capture(&[u1.clone(), u2.clone()], &config)
        .await
        .unwrap();
    assert_eq!(first.entries.len(), 2);
    let u1_bundle = first.entries[0].bundle.clone().unwrap();
    let u2_bundle = first.entries[1].bundle.clone().unwrap();
    assert!(!dest.join("grubby-hands-manifest.json").exists());

    let report = grubby_hands::capture_one(&u2, &config).await.unwrap();
    assert_eq!(report.entries.len(), 1);
    assert_eq!(report.entries[0].source_url, u2);
    assert_eq!(report.entries[0].status, EntryStatus::Complete);
    assert!(!dest.join("grubby-hands-manifest.json").exists());
    let u1_metadata = read_json(&dest.join(&u1_bundle).join("metadata.json"));
    assert_eq!(u1_metadata["source_url"], u1);
    assert!(dest.join(&u2_bundle).join("metadata.json").is_file());
}

#[test]
fn blocking_facade_works_from_synchronous_code() {
    let server = Server::new(|_| Response::html(article_html("Sync", "")));
    let dir = TestDir::new("library-blocking-sync");
    let dest = dir.join("dest");
    let config = quiet_config(&dest);
    let url = server.url("/sync");
    let report = grubby_hands::capture_one_blocking(&url, &config).unwrap();
    assert_eq!(report.entries.len(), 1);
    assert_eq!(report.entries[0].status, EntryStatus::Complete);
    assert!(!dest.join("grubby-hands-manifest.json").exists());
    let bundle = dest.join(report.entries[0].bundle.as_ref().unwrap());
    assert!(bundle.join("index.md").is_file());
    assert_eq!(
        fs::read(bundle.join("raw.html")).unwrap(),
        article_html("Sync", "").into_bytes()
    );
}

#[tokio::test]
async fn blocking_facade_works_inside_active_tokio_runtime_without_panicking() {
    let server = Server::new(|_| Response::html(article_html("InRuntime", "")));
    let dir = TestDir::new("library-blocking-runtime");
    let dest = dir.join("dest");
    let config = quiet_config(&dest);
    let url = server.url("/runtime");
    // This test body is already running inside an active Tokio runtime.
    let report = grubby_hands::capture_blocking(std::slice::from_ref(&url), &config).unwrap();
    assert_eq!(report.entries[0].source_url, url);
    assert_eq!(report.entries[0].status, EntryStatus::Complete);
    let report = grubby_hands::capture_one_blocking(&url, &config).unwrap();
    assert_eq!(report.entries.len(), 1);
    assert!(!dest.join("grubby-hands-manifest.json").exists());
}

#[tokio::test]
async fn config_and_input_errors_are_typed_and_have_no_side_effects() {
    let server = Server::new(|_| Response::html(article_html("Unused", "")));
    let dir = TestDir::new("library-config-errors");
    let dest = dir.join("dest");
    let server_url = server.url("/x");

    let base = CaptureConfig::new(&dest).with_render_mode(RenderMode::Never);
    let invalid_inputs: Vec<Vec<String>> = vec![
        vec![],
        vec!["not a url".into()],
        vec!["ftp://example.com/file".into()],
        vec!["http://user:pass@127.0.0.1/x".into()],
        vec!["http://user@127.0.0.1:1/x".to_string()],
        vec!["http://alice-s3cr3t:pass-s3cr3t@127.0.0.1:notaport/x".to_string()],
        vec!["http://alice-s3cr3t:pass-s3cr3t@".to_string()],
        vec!["".into()],
    ];
    for urls in invalid_inputs {
        let err = expect_config_error(grubby_hands::capture(&urls, &base).await);
        assert_eq!(err.code, ConfigErrorCode::InvalidInput, "urls {urls:?}");
        assert!(!err.message.is_empty());
        assert!(
            !err.message.contains("s3cr3t"),
            "credential secret leaked in config error for {urls:?}: {}",
            err.message
        );
    }
    for (config, expects_user_agent_message) in [
        (base.clone().with_concurrency(0), false),
        (base.clone().with_timeout(Duration::ZERO), false),
        (base.clone().with_user_agent("bad\nagent"), true),
        (base.clone().with_user_agent(""), true),
        (base.clone().with_user_agent("агент"), true),
    ] {
        let err = expect_config_error(
            grubby_hands::capture(std::slice::from_ref(&server_url), &config).await,
        );
        assert_eq!(err.code, ConfigErrorCode::InvalidInput);
        if expects_user_agent_message {
            assert!(
                err.message.to_ascii_lowercase().contains("user agent"),
                "config error should explain the user-agent problem: {}",
                err.message
            );
        }
    }
    assert!(!dest.exists(), "config errors create no destination");
    assert!(server.logs().is_empty(), "config errors make no requests");

    #[cfg(not(feature = "browser"))]
    {
        let always = base.clone().with_render_mode(RenderMode::Always);
        let err = expect_config_error(
            grubby_hands::capture(std::slice::from_ref(&server_url), &always).await,
        );
        assert_eq!(err.code, ConfigErrorCode::UnsupportedRenderMode);
        assert!(!dest.exists());
        assert!(server.logs().is_empty());
    }

    // Config errors are also returned from the blocking facade without panicking.
    let err = expect_config_error(grubby_hands::capture_one_blocking("bad url", &base));
    assert_eq!(err.code, ConfigErrorCode::InvalidInput);
    assert!(!dest.exists());
}

#[tokio::test]
async fn per_url_failures_are_entries_and_run_level_errors_carry_reports() {
    let server = Server::new(|req| match req.path.as_str() {
        "/good" => Response::html(article_html("Good", "")),
        "/missing" => Response::new(404).with_header("Content-Type", "text/html"),
        _ => Response::new(404).without_content_type(),
    });
    let dir = TestDir::new("library-outcomes");
    let u_good = server.url("/good");
    let u_missing = server.url("/missing");

    // Per-URL failures are entries in Ok(report).
    let dest = dir.join("mixed");
    let config = quiet_config(&dest);
    let report = grubby_hands::capture(&[u_good.clone(), u_missing.clone()], &config)
        .await
        .unwrap();
    assert!(report.error.is_none());
    assert_eq!(report.entries.len(), 2);
    assert_eq!(report.entries[0].status, EntryStatus::Complete);
    assert_eq!(report.entries[1].status, EntryStatus::Failed);
    assert_eq!(report.entries[1].bundle, None);
    assert!(!report.entries[1].retained);
    assert_eq!(report.entries[1].warnings, 0);
    let err = report.entries[1].error.as_ref().unwrap();
    assert_eq!(err.code, EntryErrorCode::HttpStatus);
    assert_eq!(err.http_status, Some(404));
    assert!(!dest.join("grubby-hands-manifest.json").exists());

    // destination_unusable -> Run error whose report has no entries. The destination
    // is lexically normalized in the report.
    let file_dest = dir.join("a-file");
    fs::write(&file_dest, b"file").unwrap();
    let dotted = dest.join("..").join("a-file");
    let called_at = utc_now_second();
    let (code, message, report) = expect_run_error(
        grubby_hands::capture(std::slice::from_ref(&u_good), &quiet_config(&dotted)).await,
    );
    assert_eq!(code, RunErrorCode::DestinationUnusable);
    assert!(!message.is_empty());
    assert_run_error_report(
        &report,
        code,
        &message,
        file_dest.to_str().unwrap(),
        &called_at,
    );

    // destination_lock_failed -> Run error whose report has no entries, also through
    // the blocking facade.
    let blocked = dir.join("blocked");
    fs::create_dir_all(blocked.join(".grubby-hands.lock")).unwrap();
    let called_at = utc_now_second();
    let (code, message, report) = expect_run_error(
        grubby_hands::capture(std::slice::from_ref(&u_good), &quiet_config(&blocked)).await,
    );
    assert_eq!(code, RunErrorCode::DestinationLockFailed);
    assert_run_error_report(
        &report,
        code,
        &message,
        blocked.to_str().unwrap(),
        &called_at,
    );
    let blocking_config = quiet_config(&blocked);
    let (code, message, report) = tokio::task::spawn_blocking(move || {
        expect_run_error(grubby_hands::capture_blocking(&[u_good], &blocking_config))
    })
    .await
    .unwrap();
    assert_eq!(code, RunErrorCode::DestinationLockFailed);
    assert_run_error_report(
        &report,
        code,
        &message,
        blocked.to_str().unwrap(),
        &called_at,
    );
}

#[tokio::test]
async fn library_builders_control_linked_file_buckets_like_cli() {
    let pdf = b"%PDF-1.7\nlib-pdf\n%%EOF\n".to_vec();
    let zip = {
        // Minimal empty EOCD ZIP is valid for `.zip` magic/structure checks.
        let mut bytes = b"PK\x05\x06".to_vec();
        bytes.extend_from_slice(&[0u8; 18]);
        bytes
    };
    let server = Server::new(move |req| match req.path.as_str() {
        "/page" => Response::html(article_html(
            "Lib Docs",
            r#"<a href="/a.pdf">pdf</a> <a href="/p.zip">zip</a>"#,
        )),
        "/a.pdf" => Response::new(200)
            .content_type("application/pdf")
            .with_body(pdf.clone()),
        "/p.zip" => Response::new(200)
            .content_type("application/zip")
            .with_body(zip.clone()),
        _ => Response::new(404),
    });
    let dir = TestDir::new("library-buckets");
    let dest = dir.join("dest");
    let url = server.url("/page");

    // Default: documents downloaded, zip off.
    let report = grubby_hands::capture(std::slice::from_ref(&url), &quiet_config(&dest))
        .await
        .unwrap();
    assert_eq!(report.schema_version, 3);
    let bundle = dest.join(report.entries[0].bundle.as_deref().unwrap());
    let (_, meta, parsed) = read_bundle(&bundle);
    assert_eq!(meta["schema_version"], 4);
    assert_eq!(meta["attachments"].as_array().unwrap().len(), 1);
    assert_eq!(meta["attachments"][0]["url"], server.url("/a.pdf"));
    assert!(parsed.body.contains("attachments/"));

    // Risky/documents independent override via builders: documents off, attachments on -> zip only.
    server.clear_logs();
    let config = quiet_config(&dir.join("dest2"))
        .with_documents(false)
        .with_risky_documents(false)
        .with_attachments(true);
    let report2 = grubby_hands::capture(std::slice::from_ref(&url), &config)
        .await
        .unwrap();
    let meta2 = read_bundle(
        &dir.join("dest2")
            .join(report2.entries[0].bundle.as_deref().unwrap()),
    )
    .1;
    assert_eq!(
        report2.entries[0].status,
        EntryStatus::Complete,
        "{report2:?} {meta2:?}"
    );
    assert_eq!(meta2["attachments"].as_array().unwrap().len(), 1);
    assert_eq!(meta2["attachments"][0]["url"], server.url("/p.zip"));
    assert_eq!(server.count("/a.pdf"), 0);
    assert_eq!(server.count("/p.zip"), 1);
}

#[test]
fn public_defaults_match_new_config_and_cli() {
    assert_eq!(CaptureConfig::DEFAULT_DELAY, Duration::from_secs(1));
    assert_eq!(CaptureConfig::DEFAULT_CONCURRENCY, 4);
    assert_eq!(CaptureConfig::DEFAULT_TIMEOUT, Duration::from_secs(30));
    assert_eq!(CaptureConfig::DEFAULT_RETRIES, 2);
    assert_eq!(
        CaptureConfig::DEFAULT_USER_AGENT,
        format!("grubby-hands/{}", env!("CARGO_PKG_VERSION"))
    );
    assert_eq!(CaptureConfig::DEFAULT_DEPTH, 0);
    assert_eq!(CaptureConfig::DEFAULT_MAX_PAGES, 15);
    assert_eq!(CaptureConfig::DEFAULT_SCOPE, LinkScope::Host);
    assert_eq!(LinkScope::default(), LinkScope::Host);
    assert_eq!(
        (
            CaptureConfig::DEFAULT_DOCUMENTS,
            CaptureConfig::DEFAULT_RISKY_DOCUMENTS,
            CaptureConfig::DEFAULT_ATTACHMENTS
        ),
        (true, false, false)
    );

    for code in [
        EntryErrorCode::AttachmentTooLarge,
        EntryErrorCode::AttachmentTypeMismatch,
    ] {
        assert_eq!(code.to_string(), code.as_str());
        assert_eq!(
            serde_json::to_value(code).unwrap(),
            serde_json::Value::String(code.as_str().to_string())
        );
    }
    for (code, wire) in [
        (
            grubby_hands::WarningCode::AttachmentDownloadFailed,
            "attachment_download_failed",
        ),
        (
            grubby_hands::WarningCode::AttachmentTooLarge,
            "attachment_too_large",
        ),
        (
            grubby_hands::WarningCode::AttachmentTypeMismatch,
            "attachment_type_mismatch",
        ),
    ] {
        assert_eq!(code.as_str(), wire);
        assert_eq!(code.to_string(), wire);
        assert_eq!(
            serde_json::to_value(code).unwrap(),
            serde_json::Value::String(wire.to_string())
        );
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn runs_sharing_destination_serialize_and_different_destinations_run_concurrently() {
    let server = Server::new(|req| match req.path.as_str() {
        "/a" | "/b" | "/c" | "/d" => {
            Response::html(article_html("Concurrency", "")).with_delay(Duration::from_millis(220))
        }
        _ => Response::new(404).without_content_type(),
    });
    let dir = TestDir::new("library-lock-concurrency");

    // Same destination: runs serialize across the whole run, so requests never overlap.
    let shared_dest = dir.join("shared");
    let config_a = quiet_config(&shared_dest);
    let config_b = quiet_config(&shared_dest);
    let urls_a = vec![server.url("/a")];
    let urls_b = vec![server.url("/b")];
    let (result_a, result_b) = tokio::join!(
        grubby_hands::capture(&urls_a, &config_a),
        grubby_hands::capture(&urls_b, &config_b)
    );
    let report_a = result_a.unwrap();
    let report_b = result_b.unwrap();
    assert_eq!(report_a.entries[0].status, EntryStatus::Complete);
    assert_eq!(report_b.entries[0].status, EntryStatus::Complete);
    let shared_logs = server.logs();
    assert_eq!(shared_logs.len(), 2, "{shared_logs:#?}");
    assert_eq!(
        max_overlap(&shared_logs),
        1,
        "same-destination runs must serialize"
    );
    assert!(!shared_dest.join("grubby-hands-manifest.json").exists());
    let shared_bundles: Vec<_> = fs::read_dir(&shared_dest)
        .unwrap()
        .filter_map(Result::ok)
        .filter(|e| e.file_name().to_string_lossy().starts_with("127.0.0.1-"))
        .collect();
    assert_eq!(shared_bundles.len(), 2);

    // Different destinations: runs proceed concurrently, so requests overlap.
    server.clear_logs();
    let dest_c = dir.join("dest-c");
    let dest_d = dir.join("dest-d");
    let config_c = quiet_config(&dest_c);
    let config_d = quiet_config(&dest_d);
    let urls_c = vec![server.url("/c")];
    let urls_d = vec![server.url("/d")];
    let (result_c, result_d) = tokio::join!(
        grubby_hands::capture(&urls_c, &config_c),
        grubby_hands::capture(&urls_d, &config_d)
    );
    assert_eq!(result_c.unwrap().entries[0].status, EntryStatus::Complete);
    assert_eq!(result_d.unwrap().entries[0].status, EntryStatus::Complete);
    let separate_logs = server.logs();
    assert_eq!(separate_logs.len(), 2);
    assert_eq!(
        max_overlap(&separate_logs),
        2,
        "different-destination runs should proceed concurrently: {separate_logs:#?}"
    );
}

#[test]
fn public_error_status_and_report_types_serialize_as_specified() {
    assert_eq!(
        serde_json::to_value(EntryStatus::Complete).unwrap(),
        "complete"
    );
    assert_eq!(
        serde_json::to_value(EntryStatus::Partial).unwrap(),
        "partial"
    );
    assert_eq!(serde_json::to_value(EntryStatus::Failed).unwrap(), "failed");

    let entry_errors = [
        (EntryErrorCode::HttpStatus, "http_status"),
        (EntryErrorCode::HttpRequestFailed, "http_request_failed"),
        (EntryErrorCode::RetryAfterTooLong, "retry_after_too_long"),
        (EntryErrorCode::BotChallenge, "bot_challenge"),
        (EntryErrorCode::TooManyRedirects, "too_many_redirects"),
        (EntryErrorCode::NonHttpUrl, "non_http_url"),
        (EntryErrorCode::CredentialsInUrl, "credentials_in_url"),
        (
            EntryErrorCode::UnsupportedMediaType,
            "unsupported_media_type",
        ),
        (EntryErrorCode::BodyTooLarge, "body_too_large"),
        (EntryErrorCode::NoUsableContent, "no_usable_content"),
        (EntryErrorCode::RenderRequired, "render_required"),
        (EntryErrorCode::BrowserMissing, "browser_missing"),
        (
            EntryErrorCode::BrowserCaptureFailed,
            "browser_capture_failed",
        ),
        (EntryErrorCode::Collision, "collision"),
        (
            EntryErrorCode::BundleAssemblyFailed,
            "bundle_assembly_failed",
        ),
    ];
    for (code, wire) in entry_errors {
        assert_eq!(serde_json::to_value(code).unwrap(), wire);
        let err = EntryError {
            code,
            message: "prose".to_string(),
            http_status: None,
            diagnostics: None,
        };
        let value = serde_json::to_value(&err).unwrap();
        assert_eq!(value["code"], wire);
        assert_eq!(value["message"], "prose");
        assert!(
            value.get("http_status").is_none(),
            "no http_status key when omitted"
        );
    }
    let with_status = EntryError {
        code: EntryErrorCode::HttpStatus,
        message: "failed".to_string(),
        http_status: Some(503),
        diagnostics: None,
    };
    let value = serde_json::to_value(&with_status).unwrap();
    assert_eq!(value["http_status"], 503);

    // Optional structured diagnostics round-trip and omit absent fields.
    let with_diagnostics = EntryError {
        code: EntryErrorCode::BotChallenge,
        message: "challenge".to_string(),
        http_status: Some(403),
        diagnostics: Some(ErrorDiagnostics {
            content_type: Some("text/html; charset=utf-8".to_string()),
            title: Some("Just a moment...".to_string()),
            challenge_signal: Some(ChallengeSignal::Title),
            retry_after_seconds: None,
        }),
    };
    let value = serde_json::to_value(&with_diagnostics).unwrap();
    assert_eq!(
        value["diagnostics"],
        serde_json::json!({
            "content_type": "text/html; charset=utf-8",
            "title": "Just a moment...",
            "challenge_signal": {"kind": "title"}
        })
    );
    let round_trip: EntryError = serde_json::from_value(value).unwrap();
    assert_eq!(round_trip, with_diagnostics);

    let header_signal = ChallengeSignal::Header {
        name: "cf-mitigated".to_string(),
        value: "challenge".to_string(),
    };
    assert_eq!(
        serde_json::to_value(&ErrorDiagnostics {
            content_type: Some("text/html".to_string()),
            title: None,
            challenge_signal: Some(header_signal),
            retry_after_seconds: Some(120),
        })
        .unwrap(),
        serde_json::json!({
            "content_type": "text/html",
            "challenge_signal": {"kind": "header", "name": "cf-mitigated", "value": "challenge"},
            "retry_after_seconds": 120
        })
    );
    let empty = EntryError::new(EntryErrorCode::HttpStatus, "failed")
        .with_diagnostics(ErrorDiagnostics::default());
    let value = serde_json::to_value(&empty).unwrap();
    assert!(
        value.get("diagnostics").is_none(),
        "empty diagnostics must be omitted: {value}"
    );

    let run_errors = [
        (RunErrorCode::DestinationUnusable, "destination_unusable"),
        (
            RunErrorCode::DestinationLockFailed,
            "destination_lock_failed",
        ),
        (RunErrorCode::InternalError, "internal_error"),
    ];
    for (code, wire) in run_errors {
        assert_eq!(serde_json::to_value(code).unwrap(), wire);
        let info = RunErrorInfo {
            code,
            message: "run failed".to_string(),
        };
        let value = serde_json::to_value(&info).unwrap();
        assert_eq!(value["code"], wire);
        assert_eq!(value["message"], "run failed");
    }

    // Public report/entry fields are plain data and round-trip.
    let report = CaptureReport {
        schema_version: 3,
        tool_version: "0.1.0".into(),
        destination: ".".into(),
        started_at: "2026-12-24T00:00:00Z".into(),
        finished_at: "2026-12-24T00:00:01Z".into(),
        error: None,
        entries: vec![grubby_hands::CaptureEntry {
            source_url: "https://example.com/".into(),
            final_url: Some("https://example.com/".into()),
            status: EntryStatus::Failed,
            bundle: Some("example.com-index-00000000".into()),
            retained: true,
            warnings: 2,
            error: Some(with_status),
            depth: 1,
            discovered_from: Some("https://example.com/start".into()),
        }],
        links_not_followed: LinksNotFollowed {
            robots: 3,
            budget: 4,
        },
    };
    let json = serde_json::to_value(&report).unwrap();
    assert_eq!(json["schema_version"], 3);
    assert_eq!(json["entries"][0]["depth"], 1);
    assert_eq!(
        json["entries"][0]["discovered_from"],
        "https://example.com/start"
    );
    assert_eq!(json["links_not_followed"]["robots"], 3);
    assert_eq!(json["links_not_followed"]["budget"], 4);
    assert_eq!(json["destination"], ".");
    assert!(json["error"].is_null());
    assert_eq!(json["entries"][0]["status"], "failed");
    assert_eq!(json["entries"][0]["retained"], true);
    assert_eq!(json["entries"][0]["warnings"], 2);
    assert_eq!(json["entries"][0]["error"]["http_status"], 503);
    let round_trip: CaptureReport = serde_json::from_value(json).unwrap();
    assert_eq!(round_trip, report);
}

#[cfg(feature = "browser")]
#[test]
fn browser_feature_exposes_installer_types_and_engine_enum() {
    use grubby_hands::{InstallError, InstallStage};
    let _installer = grubby_hands::install_browser;
    let install = InstallError {
        stage: InstallStage::Install,
        message: "install failed".into(),
    };
    assert!(install.to_string().contains("install"));
    let smoke = InstallError {
        stage: InstallStage::SmokeTest,
        message: "launch failed".into(),
    };
    assert!(smoke.to_string().contains("smoke test"));
    assert_eq!(BrowserEngine::Chromium.as_str(), "chromium");
    assert_eq!(BrowserEngine::Firefox.as_str(), "firefox");
    assert_eq!(BrowserEngine::WebKit.as_str(), "webkit");
}

#[cfg(feature = "browser")]
#[tokio::test]
async fn browser_build_accepts_forced_render_config_before_input_validation() {
    let dir = TestDir::new("library-browser-config");
    let dest = dir.join("dest");
    let config = CaptureConfig::new(&dest)
        .with_render_mode(RenderMode::Always)
        .with_browser(BrowserEngine::Firefox);
    let err = expect_config_error(grubby_hands::capture(&["not a url".into()], &config).await);
    assert_eq!(err.code, ConfigErrorCode::InvalidInput);
    assert!(!dest.exists());
}

#[cfg(not(feature = "browser"))]
#[tokio::test]
async fn http_only_build_auto_behaves_http_only_and_selection_is_inert() {
    let shell_usable = "<!DOCTYPE html><html><head><title>Shell</title></head><body><div id=\"root\"></div><script src=\"/app.js\"></script><p>Fallback paragraph with short meaningful prose.</p></body></html>";
    let shell_unusable = "<!DOCTYPE html><html><head><title>Shell Only</title></head><body><div id=\"root\"></div><script src=\"/app.js\"></script></body></html>";
    let server = Server::new(move |req| match req.path.as_str() {
        "/shell-usable" => Response::html(shell_usable),
        "/shell-unusable" => Response::html(shell_unusable),
        "/plain" => Response::html(article_html("Plain", "")),
        _ => Response::new(404).without_content_type(),
    });
    let dir = TestDir::new("library-http-only");

    // Auto on usable shell completes with render_skipped; browser selection is inert.
    let dest = dir.join("auto-usable");
    let config = CaptureConfig::new(&dest)
        .with_browser(BrowserEngine::WebKit)
        .with_delay(Duration::ZERO)
        .with_retries(0);
    let report = grubby_hands::capture(&[server.url("/shell-usable")], &config)
        .await
        .unwrap();
    assert_eq!(report.entries[0].status, EntryStatus::Complete);
    assert_eq!(report.entries[0].warnings, 1);
    let bundle = dest.join(report.entries[0].bundle.as_ref().unwrap());
    let metadata = read_json(&bundle.join("metadata.json"));
    assert_eq!(metadata["fetch"]["mode"], "http");
    assert!(metadata["fetch"]["browser"].is_null());
    assert!(metadata["fetch"]["render_reason"].is_null());
    assert_eq!(metadata["warnings"][0]["code"], "render_skipped");

    // Auto on unusable shell is a per-URL failure (still Ok(report)) with render_required.
    let dest = dir.join("auto-unusable");
    let config = quiet_config_http_only(&dest);
    let report = grubby_hands::capture(&[server.url("/shell-unusable")], &config)
        .await
        .unwrap();
    assert_eq!(report.entries[0].status, EntryStatus::Failed);
    assert_eq!(
        report.entries[0].error.as_ref().unwrap().code,
        EntryErrorCode::RenderRequired
    );
    assert_eq!(server.count("/app.js"), 0);

    // Plain capture works.
    let dest = dir.join("plain");
    let config = quiet_config_http_only(&dest);
    let report = grubby_hands::capture(&[server.url("/plain")], &config)
        .await
        .unwrap();
    assert_eq!(report.entries[0].status, EntryStatus::Complete);
}

#[cfg(not(feature = "browser"))]
fn quiet_config_http_only(dest: &Path) -> CaptureConfig {
    CaptureConfig::new(dest)
        .with_delay(Duration::ZERO)
        .with_retries(0)
        .with_browser(BrowserEngine::WebKit)
}

#[tokio::test]
async fn zero_page_budget_is_a_config_error_before_any_work() {
    let server = Server::new(|_| Response::html(article_html("Unused", "")));
    let dir = TestDir::new("lib-zero-budget");
    let dest = dir.join("out");
    let config = quiet_config(&dest).with_depth(1).with_max_pages(0);
    let err = expect_config_error(grubby_hands::capture(&[server.url("/")], &config).await);
    assert_eq!(err.code, ConfigErrorCode::InvalidInput);
    assert!(server.paths().is_empty());
    assert!(!dest.exists(), "no destination side effects");
}

#[tokio::test]
async fn link_following_through_the_library_matches_the_cli_contract() {
    let server = Server::new(|req| match req.path.as_str() {
        "/" => Response::html(article_html(
            "Seed",
            "<p>The seed article links to <a href=\"/a\">the A page</a> and \
             <a href=\"/b\">the B page</a> for readers who want more.</p>",
        )),
        "/a" => Response::html(article_html("A Page", "")),
        "/b" => Response::html(article_html("B Page", "")),
        _ => Response::new(404),
    });
    let dir = TestDir::new("lib-follow");
    let dest = dir.join("out");
    let seed = server.url("/");

    // Budget and scope are inert at depth 0.
    let inert = quiet_config(&dest)
        .with_max_pages(1)
        .with_scope(LinkScope::Any);
    let report = grubby_hands::capture(std::slice::from_ref(&seed), &inert)
        .await
        .unwrap();
    assert_eq!(report.entries.len(), 1);
    assert_eq!(server.paths(), vec!["/"]);

    let config = quiet_config(&dest)
        .with_depth(1)
        .with_max_pages(1)
        .with_scope(LinkScope::Host);
    let report = grubby_hands::capture(std::slice::from_ref(&seed), &config)
        .await
        .unwrap();
    assert_eq!(report.schema_version, 3);
    assert_eq!(report.entries.len(), 2);
    assert_eq!(report.entries[0].depth, 0);
    assert_eq!(report.entries[0].discovered_from, None);
    let followed = &report.entries[1];
    assert_eq!(followed.source_url, server.url("/a"));
    assert_eq!(followed.depth, 1);
    assert_eq!(followed.discovered_from.as_deref(), Some(seed.as_str()));
    assert_eq!(followed.status, EntryStatus::Complete);
    assert_eq!(
        report.links_not_followed,
        LinksNotFollowed {
            robots: 0,
            budget: 1
        }
    );
    let seed_bundle = dest.join(report.entries[0].bundle.as_deref().unwrap());
    let metadata = read_json(&seed_bundle.join("metadata.json"));
    assert_eq!(metadata["discovered"][0]["url"], server.url("/a").as_str());
    assert_eq!(metadata["discovered"][0]["title"], "A Page");
    assert_eq!(
        metadata["discovered"][0]["bundle"],
        followed.bundle.as_deref().unwrap()
    );
}
