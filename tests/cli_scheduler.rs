mod common;

use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use common::*;

fn plain_article() -> String {
    "<!DOCTYPE html><html><head><title>Article</title></head><body><main><article><h1>Article</h1><p>This is an ordinary technical article with enough readable prose for readability extraction to keep it as the main content block of the page.</p></article></main></body></html>".to_string()
}

fn image_article(img: &str) -> String {
    format!(
        "<!DOCTYPE html><html><head><title>Article</title></head><body><main><article><h1>Article</h1><p>This technical article has enough readable prose for readability extraction and references one content image below.</p><img src=\"{img}\" alt=\"diagram\"><p>Trailing paragraph with more technical detail so the article is clearly the main content of this page.</p></article></main></body></html>"
    )
}

#[test]
fn global_concurrency_limits_parallel_hosts() {
    let servers: Vec<Server> = (0..4)
        .map(|_| {
            Server::new(|_| Response::html(plain_article()).with_delay(Duration::from_millis(300)))
        })
        .collect();
    let dir = TestDir::new("global-concurrency");
    let dest = dir.join("dest");
    let urls: Vec<String> = servers.iter().map(|s| s.url("/p")).collect();
    let mut args: Vec<String> = vec![
        "--dir".into(),
        dest.to_str().unwrap().into(),
        "--json".into(),
        "--delay".into(),
        "0".into(),
        "--retries".into(),
        "0".into(),
        "--concurrency".into(),
        "2".into(),
        "--no-render".into(),
    ];
    args.extend(urls.iter().cloned());
    let arg_refs: Vec<&str> = args.iter().map(String::as_str).collect();
    let run = run_cli(&arg_refs, dir.path());
    assert_eq!(
        run.code(),
        0,
        "stdout:\n{}\nstderr:\n{}",
        run.stdout,
        run.stderr
    );
    let report = run.json();
    for entry in report["entries"].as_array().unwrap() {
        assert_eq!(entry["status"], "complete", "{entry}");
    }
    let mut all_logs = Vec::new();
    for server in &servers {
        all_logs.extend(server.logs());
        assert_eq!(server.logs().len(), 1);
    }
    let overlap = max_overlap(&all_logs);
    assert_eq!(
        overlap, 2,
        "global permits should cap overlap at --concurrency 2"
    );
}

#[test]
fn per_host_gate_serializes_pages_and_assets() {
    let server = Server::new(|req| match req.path.as_str() {
        "/p1" | "/p2" => {
            Response::html(image_article("/img.png")).with_delay(Duration::from_millis(150))
        }
        "/img.png" => Response::new(200)
            .with_header("Content-Type", "image/png")
            .with_body(b"png-bytes".to_vec())
            .with_delay(Duration::from_millis(150)),
        _ => Response::new(404).without_content_type(),
    });
    let dir = TestDir::new("per-host-gate");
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
            "--concurrency",
            "4",
            "--no-render",
            &server.url("/p1"),
            &server.url("/p2"),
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
    assert_eq!(logs.len(), 4, "two pages and two image fetches: {logs:#?}");
    assert_eq!(server.count("/img.png"), 2);
    assert_eq!(
        max_overlap(&logs),
        1,
        "same host+port must never overlap requests: {logs:#?}"
    );
}

#[test]
fn page_request_spacing_applies_to_pages_and_redirect_hops_but_not_assets() {
    let server = Server::new(|req| match req.path.as_str() {
        "/one" | "/two" | "/r2" => Response::html(plain_article()),
        "/r1" => Response::redirect(302, "/r2"),
        "/doc" => Response::html(image_article("/img.png")),
        "/img.png" => Response::new(200)
            .with_header("Content-Type", "image/png")
            .with_body(b"png-bytes".to_vec()),
        _ => Response::new(404).without_content_type(),
    });
    let dir = TestDir::new("page-spacing");

    // Two page URLs to the same host start at least --delay after the first completes.
    let dest = dir.join("pages");
    let run = run_cli(
        &[
            "--dir",
            dest.to_str().unwrap(),
            "--json",
            "--delay",
            "250ms",
            "--retries",
            "0",
            "--no-render",
            &server.url("/one"),
            &server.url("/two"),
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
    let mut logs = server.logs();
    logs.sort_by_key(|l| l.started);
    assert_eq!(logs.len(), 2);
    let gap = logs[1].started.duration_since(logs[0].finished.unwrap());
    assert!(
        gap >= Duration::from_millis(200),
        "page spacing gap was {gap:?}"
    );

    // Redirect hops are page requests subject to the same spacing.
    server.clear_logs();
    let dest = dir.join("redirect");
    let run = run_cli(
        &[
            "--dir",
            dest.to_str().unwrap(),
            "--json",
            "--delay",
            "250ms",
            "--retries",
            "0",
            "--no-render",
            &server.url("/r1"),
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
    assert_eq!(report["entries"][0]["final_url"], server.url("/r2"));
    let r1 = server.logs().into_iter().find(|l| l.path == "/r1").unwrap();
    let r2 = server.logs().into_iter().find(|l| l.path == "/r2").unwrap();
    let gap = r2.started.duration_since(r1.finished.unwrap());
    assert!(
        gap >= Duration::from_millis(200),
        "redirect hop spacing gap was {gap:?}"
    );

    // Content images use the gates without the page-request spacing delay.
    server.clear_logs();
    let dest = dir.join("asset");
    let run = run_cli(
        &[
            "--dir",
            dest.to_str().unwrap(),
            "--json",
            "--delay",
            "700ms",
            "--retries",
            "0",
            "--no-render",
            &server.url("/doc"),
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
    let page = server
        .logs()
        .into_iter()
        .find(|l| l.path == "/doc")
        .unwrap();
    let img = server
        .logs()
        .into_iter()
        .find(|l| l.path == "/img.png")
        .unwrap();
    let gap = img.started.duration_since(page.finished.unwrap());
    assert!(
        gap < Duration::from_millis(450),
        "asset fetch must not wait the 700ms page spacing; gap was {gap:?}"
    );
}

#[test]
fn host_cooldown_blocks_host_requests_and_releases_global_permits() {
    let retry_count = Arc::new(AtomicUsize::new(0));
    let retry_for_a = retry_count.clone();
    let server_a = Server::new(move |req| match req.path.as_str() {
        "/retry" => {
            let n = retry_for_a.fetch_add(1, Ordering::SeqCst);
            if n == 0 {
                Response::new(503)
                    .with_header("Content-Type", "text/html")
                    .with_header("Retry-After", "1")
            } else {
                Response::html(plain_article())
            }
        }
        "/other" => Response::html(plain_article()),
        _ => Response::new(404).without_content_type(),
    });
    let server_b = Server::new(|req| match req.path.as_str() {
        "/slow" => Response::html(plain_article()).with_delay(Duration::from_millis(250)),
        _ => Response::new(404).without_content_type(),
    });
    let dir = TestDir::new("cooldown");
    let dest = dir.join("dest");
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
            "10s",
            "--concurrency",
            "1",
            "--no-render",
            &server_a.url("/retry"),
            &server_b.url("/slow"),
            &server_a.url("/other"),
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
    for entry in report["entries"].as_array().unwrap() {
        assert_eq!(entry["status"], "complete", "{entry}");
    }
    let a_logs = server_a.logs();
    let retries: Vec<_> = a_logs.iter().filter(|l| l.path == "/retry").collect();
    assert_eq!(retries.len(), 2, "{a_logs:#?}");
    let other = a_logs.iter().find(|l| l.path == "/other").unwrap();
    let b_log = &server_b.logs()[0];
    let first_done = retries[0].finished.unwrap();

    // The other-host request ran to completion during the first host's cooldown,
    // which requires the single global permit to be released while waiting.
    assert!(
        b_log.started < first_done + Duration::from_millis(400),
        "other-host request did not start during cooldown: start {:?} vs first finish {:?}",
        b_log.started.duration_since(retries[0].started),
        first_done.duration_since(retries[0].started)
    );
    assert!(
        b_log.finished.unwrap() < first_done + Duration::from_millis(850),
        "other-host request did not finish during cooldown"
    );
    // No request to the cooled host may start before the 1s cooldown expires.
    let retry2_delay = retries[1].started.duration_since(first_done);
    let other_delay = other.started.duration_since(first_done);
    assert!(
        retry2_delay >= Duration::from_millis(750),
        "retry started after {retry2_delay:?}"
    );
    assert!(
        other_delay >= Duration::from_millis(750),
        "other host request started after {other_delay:?}"
    );
}

#[test]
fn content_images_resolve_concurrently_with_preserved_first_appearance_order() {
    let targets: Vec<Server> = [
        ("img1.png", 250u64, b"image-one".to_vec()),
        ("img2.png", 50, b"image-two".to_vec()),
        ("img3.png", 50, b"image-three".to_vec()),
    ]
    .into_iter()
    .map(|(_path, delay, body)| {
        Server::new(move |_| {
            Response::new(200)
                .with_header("Content-Type", "image/png")
                .with_body(body.clone())
                .with_delay(Duration::from_millis(delay))
        })
    })
    .collect();
    let images = targets
        .iter()
        .enumerate()
        .map(|(idx, server)| {
            format!(
                r#"<p><img src="{}" alt="image {}"></p>"#,
                server.url(&format!("/img{}.png", idx + 1)),
                idx + 1
            )
        })
        .collect::<String>();
    let page_html = format!(
        "<!DOCTYPE html><html><head><meta charset=\"utf-8\"><title>Image Concurrency</title></head><body><main><article><h1>Image Concurrency</h1><p>This technical article has enough readable prose for readability extraction to keep it as the main content of the page.</p>{images}<p>Trailing paragraph with additional words so the article is clearly the main content block.</p></article></main></body></html>"
    );
    let page_server = Server::new(move |_| Response::html(page_html.clone()));
    let dir = TestDir::new("image-concurrency");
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
            "--concurrency",
            "2",
            "--no-render",
            &page_server.url("/page"),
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
    assert_eq!(report["entries"][0]["status"], "complete", "{report}");
    let bundle = dest.join(report["entries"][0]["bundle"].as_str().unwrap());
    let metadata = read_json(&bundle.join("metadata.json"));
    let assets = metadata["assets"].as_array().unwrap();
    assert_eq!(assets.len(), 3, "{assets:#?}");
    for (idx, asset) in assets.iter().enumerate() {
        assert_eq!(
            asset["url"],
            targets[idx].url(&format!("/img{}.png", idx + 1)),
            "assets must stay in first-appearance order: {assets:#?}"
        );
    }
    let mut all_image_logs = Vec::new();
    for (idx, target) in targets.iter().enumerate() {
        let logs = target.logs();
        assert_eq!(logs.len(), 1, "target {idx} logs: {logs:#?}");
        all_image_logs.extend(logs);
    }
    assert_eq!(
        max_overlap(&all_image_logs),
        2,
        "content image resolution must be concurrent but bounded by --concurrency: {all_image_logs:#?}"
    );
}

#[test]
fn cross_host_redirects_serialize_on_the_target_host() {
    let target =
        Server::new(|_| Response::html(plain_article()).with_delay(Duration::from_millis(200)));
    let target_base = target.base();
    let source = Server::new(move |req| match req.path.as_str() {
        "/redir1" | "/redir2" => Response::redirect(302, &format!("{target_base}/target")),
        _ => Response::new(404).without_content_type(),
    });
    let dir = TestDir::new("cross-host-redirect");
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
            "--concurrency",
            "4",
            "--no-render",
            &source.url("/redir1"),
            &source.url("/redir2"),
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
        assert_eq!(entry["final_url"], target.url("/target"));
    }
    let target_logs = target.logs();
    assert_eq!(target_logs.len(), 2, "{target_logs:#?}");
    assert_eq!(
        max_overlap(&target_logs),
        1,
        "target host gate must serialize converging redirects: {target_logs:#?}"
    );
    assert_eq!(max_overlap(&source.logs()), 1);
}

#[test]
fn giving_up_on_retry_after_keeps_the_host_cooling_down() {
    let server = Server::new(|req| match req.path.as_str() {
        "/limited" => Response::new(429)
            .with_header("Content-Type", "text/html")
            .with_header("Retry-After", "2"),
        "/next" => Response::html(plain_article()),
        _ => Response::new(404).without_content_type(),
    });
    let dir = TestDir::new("cooldown-after-give-up");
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
            "--concurrency",
            "1",
            "--no-render",
            &server.url("/limited"),
            &server.url("/next"),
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
    assert_eq!(report["entries"][0]["error"]["code"], "http_status");
    assert_eq!(report["entries"][1]["status"], "complete");
    let logs = server.logs();
    let limited = logs.iter().find(|l| l.path == "/limited").unwrap();
    let next = logs.iter().find(|l| l.path == "/next").unwrap();
    let gap = next
        .started
        .saturating_duration_since(limited.finished.unwrap());
    assert!(
        gap >= Duration::from_millis(1_800),
        "same-host request must wait out the Retry-After the run gave up on; gap was {gap:?}"
    );
}
