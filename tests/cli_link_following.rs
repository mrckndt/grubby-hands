//! Link Following: `--depth`, `--max-pages`, `--scope`, robots.txt, Discovered Lists,
//! the deferred commit, and seed-only exit codes (`docs/specs/link-following.md`).

mod common;

use std::collections::HashMap;
use std::fs;
use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread;
use std::time::Duration;

use common::*;
use serde_json::Value;

/// A fixture site: exact request paths (query included) mapped to responses. Any other
/// path, `/robots.txt` included, is a 404.
fn site(routes: Vec<(&str, Response)>) -> Server {
    let routes: HashMap<String, Response> = routes
        .into_iter()
        .map(|(path, response)| (path.to_string(), response))
        .collect();
    Server::new(move |req| {
        routes
            .get(&req.path)
            .cloned()
            .unwrap_or_else(|| Response::new(404))
    })
}

/// An article page whose main content links to `links` (HTML anchors).
fn page(title: &str, links: &str) -> Response {
    Response::html(article_html(
        title,
        &format!(
            "<p>This paragraph points readers to further material: {links}. Each linked page expands on the topic.</p>"
        ),
    ))
}

fn anchor(href: &str, text: &str) -> String {
    format!("<a href=\"{href}\">{text}</a>")
}

fn robots(body: &str) -> Response {
    Response::new(200)
        .with_header("Content-Type", "text/plain")
        .with_body(body.as_bytes().to_vec())
}

/// Run a `--json --delay 0 --no-render` capture into `dest`.
fn capture(dir: &TestDir, dest: &Path, args: &[&str]) -> CliRun {
    let mut all = vec!["--no-render"];
    all.extend_from_slice(args);
    run_json(dir, dest, &all, false)
}

fn entries(report: &Value) -> &Vec<Value> {
    report["entries"].as_array().expect("entries array")
}

fn entry<'a>(report: &'a Value, source_url: &str) -> &'a Value {
    entries(report)
        .iter()
        .find(|entry| entry["source_url"] == source_url)
        .unwrap_or_else(|| panic!("no entry for {source_url}: {report:#}"))
}

fn sources(report: &Value) -> Vec<String> {
    entries(report)
        .iter()
        .map(|entry| entry["source_url"].as_str().unwrap().to_string())
        .collect()
}

fn bundle_of(dest: &Path, entry: &Value) -> std::path::PathBuf {
    dest.join(
        entry["bundle"]
            .as_str()
            .unwrap_or_else(|| panic!("entry has no bundle: {entry}")),
    )
}

fn sorted(mut paths: Vec<String>) -> Vec<String> {
    paths.sort();
    paths
}

fn log_of(server: &Server, path: &str) -> RequestLog {
    server
        .logs()
        .into_iter()
        .find(|log| log.path == path)
        .unwrap_or_else(|| panic!("{path} was not requested: {:?}", server.paths()))
}

#[test]
fn default_run_follows_no_links_and_leaves_discovery_fields_empty() {
    let server = site(vec![
        ("/", page("Seed", &anchor("/a", "A page"))),
        ("/a", page("A Page", "")),
    ]);
    let dir = TestDir::new("follow-default");
    let dest = dir.join("out");
    let run = capture(&dir, &dest, &[&server.url("/")]);
    assert_eq!(run.code(), 0, "{}", run.stderr);
    assert_eq!(server.paths(), vec!["/"], "no robots.txt, no followed page");

    let report = run.json();
    assert_eq!(report["schema_version"], 3);
    assert_eq!(report["links_not_followed"]["robots"], 0);
    assert_eq!(report["links_not_followed"]["budget"], 0);
    assert_eq!(entries(&report).len(), 1);
    assert_eq!(report["entries"][0]["depth"], 0);
    assert!(report["entries"][0]["discovered_from"].is_null());

    let (_, metadata, parsed) = read_bundle_index(&dest, &report);
    assert_eq!(metadata["schema_version"], 4);
    assert_eq!(metadata["discovered"], serde_json::json!([]));
    assert!(parsed.discovered.is_empty());
    assert!(!parsed.frontmatter_order.contains(&"discovered".to_string()));
}

#[test]
fn link_following_options_need_a_depth_and_valid_values() {
    let server = site(vec![("/", page("Seed", ""))]);
    let dir = TestDir::new("follow-usage");
    let dest = dir.join("out");
    let url = server.url("/");
    for args in [
        vec!["--max-pages", "5"],
        vec!["--scope", "any"],
        vec!["--depth", "0", "--scope", "host"],
        vec!["--depth", "1", "--max-pages", "0"],
        vec!["--depth", "1", "--scope", "bogus"],
        vec!["--depth", "-1"],
    ] {
        let mut all = args.clone();
        all.push(&url);
        let run = capture(&dir, &dest, &all);
        assert_eq!(run.code(), 2, "{args:?}: {}", run.stderr);
        assert!(run.stdout.is_empty(), "{args:?}: no JSON report");
    }
    assert!(server.paths().is_empty(), "usage errors make no requests");
}

#[test]
fn depth_one_follows_main_content_links_and_lists_them() {
    let body = format!(
        "<!DOCTYPE html><html><head><title>Seed</title></head><body>\
         <nav><ul><li>{}</li></ul></nav>\
         <main><article><h1>Seed</h1>\
         <p>This technical article has enough readable prose for readability extraction to keep it as the main content.</p>\
         <p>Further reading covers {} and {} in more depth for curious readers of this article.</p>\
         <p>Trailing paragraph with additional words so the article is clearly the main content block.</p>\
         </article></main></body></html>",
        anchor("/nav", "Navigation target"),
        anchor("/a", "the A page"),
        anchor("/b", "the B page"),
    );
    let routes = || {
        vec![
            ("/", Response::html(body.clone())),
            ("/nav", page("Nav Page", "")),
            ("/a", page("A Page", "")),
            ("/b", page("B Page", "")),
        ]
    };
    let server = site(routes());
    let dir = TestDir::new("follow-depth-one");
    let dest = dir.join("out");
    let seed = server.url("/");
    let run = capture(&dir, &dest, &["--depth", "1", &seed]);
    assert_eq!(run.code(), 0, "{}", run.stderr);
    assert_eq!(
        sorted(server.paths()),
        vec!["/", "/a", "/b", "/robots.txt"],
        "navigation dropped by extraction is never followed"
    );

    let report = run.json();
    let a_url = server.url("/a");
    let b_url = server.url("/b");
    assert_eq!(
        sources(&report),
        vec![seed.clone(), a_url.clone(), b_url.clone()]
    );
    for url in [&a_url, &b_url] {
        let followed = entry(&report, url);
        assert_eq!(followed["status"], "complete");
        assert_eq!(followed["depth"], 1);
        assert_eq!(followed["discovered_from"], seed.as_str());
    }

    let seed_entry = entry(&report, &seed);
    let seed_bundle = bundle_of(&dest, seed_entry);
    let (_, metadata, parsed) = read_bundle(&seed_bundle);
    assert_eq!(parsed.frontmatter_order.last().unwrap(), "discovered");
    let titles: Vec<&str> = parsed
        .discovered
        .iter()
        .map(|d| d["title"].as_str())
        .collect();
    assert_eq!(titles, vec!["A Page", "B Page"]);
    for (item, url) in parsed.discovered.iter().zip([&a_url, &b_url]) {
        assert_eq!(&item["url"], url);
        let linked = entry(&report, url)["bundle"].as_str().unwrap().to_string();
        assert_eq!(item["path"], format!("../{linked}/index.md"));
        assert!(
            seed_bundle.join(&item["path"]).is_file(),
            "{}",
            item["path"]
        );
    }
    let listed = metadata["discovered"].as_array().unwrap();
    assert_eq!(listed.len(), 2);
    assert_eq!(listed[0]["url"], a_url.as_str());
    assert_eq!(listed[0]["title"], "A Page");
    assert_eq!(listed[0]["bundle"], entry(&report, &a_url)["bundle"]);

    let (_, a_metadata, a_parsed) = read_bundle(&bundle_of(&dest, entry(&report, &a_url)));
    assert_eq!(a_metadata["discovered"], serde_json::json!([]));
    assert!(a_parsed.discovered.is_empty());

    // `--full` keeps the navigation, so its links are followed too.
    let server = site(routes());
    let dest = dir.join("full");
    let run = capture(&dir, &dest, &["--full", "--depth", "1", &server.url("/")]);
    assert_eq!(run.code(), 0, "{}", run.stderr);
    assert_eq!(server.count("/nav"), 1, "{:?}", server.paths());
}

#[test]
fn unfollowable_links_are_never_requested_or_counted() {
    let links = [
        anchor("mailto:someone@example.com", "mail"),
        anchor("#section", "fragment"),
        anchor("/", "self"),
        anchor("/#top", "self fragment"),
        anchor("/doc.pdf", "pdf"),
        anchor("/archive.zip", "archive"),
        anchor("/photo.jpg", "photo"),
        anchor("/clip.mp4", "video"),
        anchor("/font.woff2", "font"),
        anchor("/ok", "an ordinary page"),
    ]
    .join(", ");
    let seed_html = article_html(
        "Seed",
        &format!(
            "<p>This paragraph links to many targets: {links}. Only some of them are pages.</p>\
             <p><img src=\"/inline.png\" alt=\"Inline diagram\"></p>"
        ),
    );
    let markdown = "# Markdown Seed\n\nA served Markdown page links [an inline target](/from-md) and \
                    has raw HTML <a href=\"/raw-html\">anchor</a> in prose that is long enough.\n";
    let server = site(vec![
        ("/", Response::html(seed_html)),
        ("/ok", page("Ok Page", "")),
        ("/from-md", page("From Markdown", "")),
        (
            "/inline.png",
            Response::new(200)
                .with_header("Content-Type", "image/png")
                .with_body(b"\x89PNG\r\n\x1a\npng".to_vec()),
        ),
        (
            "/md",
            Response::new(200)
                .with_header("Content-Type", "text/markdown; charset=utf-8")
                .with_body(markdown.as_bytes().to_vec()),
        ),
    ]);
    let dir = TestDir::new("follow-unfollowable");
    let dest = dir.join("out");
    let run = capture(
        &dir,
        &dest,
        &[
            "--depth",
            "1",
            "--no-documents",
            &server.url("/"),
            &server.url("/md"),
        ],
    );
    assert_eq!(run.code(), 0, "{}", run.stderr);
    assert_eq!(
        sorted(server.paths()),
        vec!["/", "/from-md", "/inline.png", "/md", "/ok", "/robots.txt"],
        "images, mail, fragments, self-links, files, and raw HTML anchors are not followed"
    );
    let report = run.json();
    assert_eq!(report["links_not_followed"]["robots"], 0);
    assert_eq!(report["links_not_followed"]["budget"], 0);
}

#[test]
fn query_variants_are_distinct_pages() {
    let server = site(vec![
        (
            "/",
            page(
                "Seed",
                &format!(
                    "{} and {}",
                    anchor("/list?page=1", "page one"),
                    anchor("/list?page=2", "page two")
                ),
            ),
        ),
        ("/list?page=1", page("List One", "")),
        ("/list?page=2", page("List Two", "")),
    ]);
    let dir = TestDir::new("follow-query");
    let dest = dir.join("out");
    let run = capture(&dir, &dest, &["--depth", "1", &server.url("/")]);
    assert_eq!(run.code(), 0, "{}", run.stderr);
    let report = run.json();
    let one = entry(&report, &server.url("/list?page=1"));
    let two = entry(&report, &server.url("/list?page=2"));
    assert_ne!(one["bundle"], two["bundle"]);
}

#[test]
fn depth_two_visits_level_by_level_in_document_order_once_each() {
    let server = site(vec![
        (
            "/",
            page(
                "Seed",
                &format!("{} then {}", anchor("/a", "A"), anchor("/b", "B")),
            ),
        ),
        (
            "/a",
            page(
                "A Page",
                &format!("{} and {}", anchor("/a1", "A1"), anchor("/b", "B again")),
            ),
        ),
        (
            "/b",
            page(
                "B Page",
                &format!("{} and {}", anchor("/b1", "B1"), anchor("/", "home")),
            )
            .with_delay(Duration::from_millis(300)),
        ),
        ("/a1", page("A1 Page", "")),
        ("/b1", page("B1 Page", "")),
    ]);
    let dir = TestDir::new("follow-depth-two");
    let dest = dir.join("out");
    let seed = server.url("/");
    let run = capture(&dir, &dest, &["--depth", "2", &seed]);
    assert_eq!(run.code(), 0, "{}", run.stderr);
    for path in ["/", "/a", "/b", "/a1", "/b1", "/robots.txt"] {
        assert_eq!(server.count(path), 1, "{path}: {:?}", server.paths());
    }
    let level_one_done = [log_of(&server, "/a"), log_of(&server, "/b")]
        .iter()
        .map(|log| log.finished.expect("finished"))
        .max()
        .unwrap();
    for path in ["/a1", "/b1"] {
        assert!(
            log_of(&server, path).started >= level_one_done,
            "{path} started before depth 1 finished"
        );
    }

    let report = run.json();
    let url = |path: &str| server.url(path);
    assert_eq!(
        sources(&report),
        vec![seed.clone(), url("/a"), url("/b"), url("/a1"), url("/b1")]
    );
    assert_eq!(entry(&report, &url("/a1"))["depth"], 2);
    assert_eq!(
        entry(&report, &url("/a1"))["discovered_from"],
        url("/a").as_str()
    );
    assert_eq!(
        entry(&report, &url("/b1"))["discovered_from"],
        url("/b").as_str()
    );

    // Lists hold every captured direct link: pages found via another parent and seeds.
    let listed = |source: &str| -> Vec<String> {
        let (_, _, parsed) = read_bundle(&bundle_of(&dest, entry(&report, source)));
        parsed.discovered.iter().map(|d| d["url"].clone()).collect()
    };
    assert_eq!(listed(&url("/a")), vec![url("/a1"), url("/b")]);
    assert_eq!(listed(&url("/b")), vec![url("/b1"), seed.clone()]);
    assert!(listed(&url("/a1")).is_empty());
}

#[test]
fn page_budget_is_shared_counts_attempts_and_never_drops_seeds() {
    let server = site(vec![
        (
            "/s1",
            page(
                "Seed One",
                &format!(
                    "{}, {}, {}",
                    anchor("/p1", "P1"),
                    anchor("/p2", "P2"),
                    anchor("/p3", "P3")
                ),
            ),
        ),
        (
            "/s2",
            page(
                "Seed Two",
                &format!("{} and {}", anchor("/q1", "Q1"), anchor("/q2", "Q2")),
            ),
        ),
        ("/p1", page("P1", "")),
        ("/p2", Response::new(500)),
        ("/p3", page("P3", "")),
        ("/q1", page("Q1", "")),
        ("/q2", page("Q2", "")),
    ]);
    let dir = TestDir::new("follow-budget");
    let dest = dir.join("out");
    let run = capture(
        &dir,
        &dest,
        &[
            "--depth",
            "1",
            "--max-pages",
            "3",
            "--retries",
            "0",
            &server.url("/s1"),
            &server.url("/s2"),
        ],
    );
    assert_eq!(
        run.code(),
        0,
        "a failed followed page does not fail the run: {}",
        run.stderr
    );
    assert_eq!(
        server.count("/q1") + server.count("/q2"),
        0,
        "{:?}",
        server.paths()
    );
    let report = run.json();
    assert_eq!(entries(&report).len(), 5, "two seeds plus three attempts");
    assert_eq!(entry(&report, &server.url("/p2"))["status"], "failed");
    assert_eq!(report["links_not_followed"]["budget"], 2);
    assert_eq!(report["links_not_followed"]["robots"], 0);
}

#[test]
fn host_scope_limits_hosts_and_any_scope_follows_them() {
    // The fixture answers on 127.0.0.1 and localhost; scope compares hostnames.
    let localhost_other: Arc<std::sync::OnceLock<String>> = Arc::new(std::sync::OnceLock::new());
    let other = Arc::clone(&localhost_other);
    let server = Server::new(move |req| match req.path.as_str() {
        "/" => page(
            "Seed",
            &format!(
                "{} and {}",
                anchor(other.get().expect("other URL set"), "another host"),
                anchor("/local", "a local page")
            ),
        ),
        "/other" => page("Other Host", ""),
        "/local" => page("Local Page", ""),
        _ => Response::new(404),
    });
    localhost_other
        .set(server.url_on("localhost", "/other"))
        .unwrap();
    let dir = TestDir::new("follow-scope");

    let run = capture(&dir, &dir.join("host"), &["--depth", "1", &server.url("/")]);
    assert_eq!(run.code(), 0, "{}", run.stderr);
    assert_eq!(server.count("/local"), 1);
    assert_eq!(
        server.count("/other"),
        0,
        "other hosts are out of scope by default"
    );

    server.clear_logs();
    let run = capture(
        &dir,
        &dir.join("any"),
        &["--depth", "1", "--scope", "any", &server.url("/")],
    );
    assert_eq!(run.code(), 0, "{}", run.stderr);
    let other_log = log_of(&server, "/other");
    assert_eq!(other_log.host.as_deref(), Some("localhost"));
    assert!(
        server
            .logs()
            .iter()
            .any(|log| log.path == "/robots.txt" && log.host.as_deref() == Some("localhost")),
        "robots.txt is read per origin"
    );
}

#[test]
fn robots_txt_of_a_levels_origins_is_fetched_concurrently() {
    // Two origins (127.0.0.1 and localhost) whose robots.txt answers slowly: the
    // level's robots.txt requests overlap instead of running one after another.
    let localhost: Arc<std::sync::OnceLock<String>> = Arc::new(std::sync::OnceLock::new());
    let other = Arc::clone(&localhost);
    let server = Server::new(move |req| {
        let on_localhost = req
            .header("host")
            .is_some_and(|host| host.starts_with("localhost"));
        match (req.path.as_str(), on_localhost) {
            ("/robots.txt", false) => {
                robots("User-agent: *\nDisallow: /private\n").with_delay(Duration::from_millis(800))
            }
            ("/robots.txt", true) => {
                robots("User-agent: *\nAllow: /\n").with_delay(Duration::from_millis(800))
            }
            ("/", false) => {
                let other = other.get().expect("localhost base set");
                page(
                    "Seed",
                    &format!(
                        "{}, {} and {}",
                        anchor("/private/x", "private x"),
                        anchor(&format!("{other}/b"), "localhost b"),
                        anchor("/open", "open page")
                    ),
                )
            }
            ("/b", true) => page("Localhost B", ""),
            ("/open", false) => page("Open", ""),
            _ => Response::new(404),
        }
    });
    localhost.set(server.url_on("localhost", "")).unwrap();
    let dir = TestDir::new("follow-robots-concurrent");
    let seed = server.url("/");
    let run = capture(
        &dir,
        &dir.join("out"),
        &["--depth", "1", "--scope", "any", &seed],
    );
    assert_eq!(run.code(), 0, "{}", run.stderr);

    let robots_logs: Vec<RequestLog> = server
        .logs()
        .into_iter()
        .filter(|log| log.path == "/robots.txt")
        .collect();
    assert_eq!(robots_logs.len(), 2, "one robots.txt per origin");
    assert_eq!(
        max_overlap(&robots_logs),
        2,
        "robots.txt requests of one level overlap: {robots_logs:?}"
    );
    assert_eq!(server.count("/private/x"), 0);

    // Selection keeps run order then link order and the same not-followed counts.
    let report = run.json();
    assert_eq!(
        sources(&report),
        vec![seed, server.url_on("localhost", "/b"), server.url("/open")]
    );
    assert_eq!(report["links_not_followed"]["robots"], 1);
    assert_eq!(report["links_not_followed"]["budget"], 0);
}

#[test]
fn scope_follows_seed_redirects_and_stops_at_out_of_scope_redirects() {
    let base: Arc<std::sync::OnceLock<(String, String)>> = Arc::new(std::sync::OnceLock::new());
    let urls = Arc::clone(&base);
    let server = Server::new(move |req| {
        let (local, other) = urls.get().expect("urls set");
        match req.path.as_str() {
            // A seed that redirects to another hostname: that host is in scope.
            "/hop" => Response::redirect(302, &format!("{other}/landing")),
            "/landing" => page("Landing", &anchor("/near", "near page")),
            "/near" => page("Near Page", ""),
            // A followed page that redirects out of scope is captured, not expanded.
            "/" => page("Seed", &anchor("/away", "away page")),
            "/away" => Response::redirect(302, &format!("{other}/far")),
            "/far" => page("Far Page", &anchor(&format!("{other}/farther"), "farther")),
            "/farther" => page("Farther", &anchor(&format!("{local}/"), "home")),
            _ => Response::new(404),
        }
    });
    base.set((
        server.url_on("127.0.0.1", ""),
        server.url_on("localhost", ""),
    ))
    .unwrap();
    let dir = TestDir::new("follow-scope-redirects");

    let run = capture(
        &dir,
        &dir.join("seed"),
        &["--depth", "1", &server.url("/hop")],
    );
    assert_eq!(run.code(), 0, "{}", run.stderr);
    let near = log_of(&server, "/near");
    assert_eq!(near.host.as_deref(), Some("localhost"));

    server.clear_logs();
    let run = capture(&dir, &dir.join("away"), &["--depth", "2", &server.url("/")]);
    assert_eq!(run.code(), 0, "{}", run.stderr);
    assert_eq!(server.count("/far"), 1, "{:?}", server.paths());
    assert_eq!(
        server.count("/farther"),
        0,
        "links of an out-of-scope page are not followed"
    );
    let report = run.json();
    let away = entry(&report, &server.url("/away"));
    assert_eq!(away["status"], "complete");
    assert_eq!(
        away["final_url"],
        server.url_on("localhost", "/far").as_str()
    );
}

#[test]
fn robots_txt_gates_discovered_urls_only() {
    let server = site(vec![
        (
            "/robots.txt",
            robots(
                "User-agent: grubby-hands\nDisallow: /private\n\nUser-agent: *\nDisallow: /open\n",
            ),
        ),
        (
            "/private/seed",
            page(
                "Private Seed",
                &format!(
                    "{}, {} and {}",
                    anchor("/private/x", "private x"),
                    anchor("/private/y", "private y"),
                    anchor("/open", "open page")
                ),
            ),
        ),
        ("/private/x", page("X", "")),
        ("/private/y", page("Y", "")),
        ("/open", page("Open", "")),
    ]);
    let dir = TestDir::new("follow-robots");
    let dest = dir.join("out");
    let seed = server.url("/private/seed");
    // A non-zero --delay: robots.txt, a scheduler page request, waits for the spacing.
    let run = run_cli(
        &[
            "--dir",
            dest.to_str().unwrap(),
            "--json",
            "--delay",
            "300ms",
            "--no-render",
            "--depth",
            "1",
            &seed,
        ],
        dir.path(),
    );
    assert_eq!(run.code(), 0, "{}", run.stderr);
    assert_eq!(
        server.count("/private/seed"),
        1,
        "seeds are exempt from robots.txt"
    );
    assert_eq!(server.count("/private/x") + server.count("/private/y"), 0);
    assert_eq!(
        server.count("/open"),
        1,
        "the grubby-hands group wins over *"
    );
    assert_eq!(server.count("/robots.txt"), 1, "fetched once per origin");
    let robots_started = log_of(&server, "/robots.txt").started;
    let seed_finished = log_of(&server, "/private/seed").finished.unwrap();
    assert!(
        robots_started.duration_since(seed_finished) >= Duration::from_millis(250),
        "robots.txt is a scheduler page request spaced by --delay after the seed: {:?}",
        robots_started.duration_since(seed_finished)
    );
    let report = run.json();
    assert_eq!(sources(&report), vec![seed, server.url("/open")]);
    assert_eq!(report["links_not_followed"]["robots"], 2);
    assert_eq!(report["links_not_followed"]["budget"], 0);
}

#[test]
fn unreachable_robots_txt_disallows_the_origin_and_missing_allows_it() {
    for (label, robots_response, followed) in [
        ("missing", Response::new(404), true),
        ("forbidden", Response::new(403), true),
        ("unavailable", Response::new(503), false),
        ("rate-limited", Response::new(429), false),
        ("dropped", Response::drop_connection(), false),
    ] {
        let server = site(vec![
            ("/robots.txt", robots_response),
            ("/", page("Seed", &anchor("/next", "next page"))),
            ("/next", page("Next", "")),
        ]);
        let dir = TestDir::new(&format!("follow-robots-{label}"));
        let run = capture(
            &dir,
            &dir.join("out"),
            &["--depth", "1", "--retries", "0", &server.url("/")],
        );
        assert_eq!(run.code(), 0, "{label}: {}", run.stderr);
        assert_eq!(server.count("/next"), usize::from(followed), "{label}");
        let report = run.json();
        assert_eq!(
            report["links_not_followed"]["robots"],
            if followed { 0 } else { 1 },
            "{label}"
        );
    }
}

#[test]
fn crawl_delay_spaces_followed_pages_and_overlong_delays_disallow() {
    let server = site(vec![
        ("/robots.txt", robots("User-agent: *\nCrawl-delay: 1\n")),
        (
            "/",
            page(
                "Seed",
                &format!("{} and {}", anchor("/c1", "C1"), anchor("/c2", "C2")),
            ),
        ),
        ("/c1", page("C1", "")),
        ("/c2", page("C2", "")),
    ]);
    let dir = TestDir::new("follow-crawl-delay");
    let run = capture(&dir, &dir.join("out"), &["--depth", "1", &server.url("/")]);
    assert_eq!(run.code(), 0, "{}", run.stderr);
    let first = log_of(&server, "/c1").finished.unwrap();
    let second = log_of(&server, "/c2").started;
    assert!(
        second.duration_since(first) >= Duration::from_millis(950),
        "Crawl-delay spacing not honored: {:?}",
        second.duration_since(first)
    );

    let server = site(vec![
        ("/robots.txt", robots("User-agent: *\nCrawl-delay: 60\n")),
        (
            "/",
            page(
                "Seed",
                &format!("{} and {}", anchor("/c1", "C1"), anchor("/c2", "C2")),
            ),
        ),
    ]);
    let run = capture(&dir, &dir.join("slow"), &["--depth", "1", &server.url("/")]);
    assert_eq!(run.code(), 0, "{}", run.stderr);
    assert_eq!(server.count("/c1") + server.count("/c2"), 0);
    assert_eq!(run.json()["links_not_followed"]["robots"], 2);
}

#[test]
fn crawl_delay_spaces_the_first_followed_page_from_robots_txt() {
    let server = site(vec![
        ("/robots.txt", robots("User-agent: *\nCrawl-delay: 2\n")),
        ("/", page("Seed", &anchor("/c1", "C1"))),
        ("/c1", page("C1", "")),
    ]);
    let dir = TestDir::new("follow-crawl-delay-first");
    let dest = dir.join("out");
    let run = run_cli(
        &[
            "--dir",
            dest.to_str().unwrap(),
            "--json",
            "--delay",
            "100ms",
            "--no-render",
            "--depth",
            "1",
            &server.url("/"),
        ],
        dir.path(),
    );
    assert_eq!(run.code(), 0, "{}", run.stderr);
    let robots_done = log_of(&server, "/robots.txt").finished.unwrap();
    let followed = log_of(&server, "/c1").started;
    assert!(
        followed.duration_since(robots_done) >= Duration::from_millis(1950),
        "first followed page started {:?} after robots.txt",
        followed.duration_since(robots_done)
    );
}

#[test]
fn duplicates_and_failures_shape_discovered_lists() {
    let server = site(vec![
        (
            "/",
            page(
                "Seed",
                &format!(
                    "{}, {}, {} and {}",
                    anchor("/x", "X"),
                    anchor("/y", "Y"),
                    anchor("/gone", "gone"),
                    anchor("/z", "Z")
                ),
            ),
        ),
        ("/x", page("X Page", "")),
        ("/y", Response::redirect(301, "/x")),
        ("/z", page("Z Page", "")),
    ]);
    let dir = TestDir::new("follow-duplicates");
    let dest = dir.join("out");
    let seed = server.url("/");
    let run = capture(&dir, &dest, &["--depth", "1", "--max-pages", "3", &seed]);
    assert_eq!(run.code(), 0, "{}", run.stderr);
    let report = run.json();
    assert_eq!(
        sources(&report),
        vec![seed.clone(), server.url("/x"), server.url("/gone")],
        "the duplicate gets no entry"
    );
    assert_eq!(entry(&report, &server.url("/gone"))["status"], "failed");
    assert_eq!(
        report["links_not_followed"]["budget"], 1,
        "the duplicate used budget"
    );
    assert_eq!(server.count("/z"), 0);
    let bundles: Vec<_> = fs::read_dir(&dest)
        .unwrap()
        .filter_map(Result::ok)
        .filter(|e| !e.file_name().to_string_lossy().starts_with('.'))
        .collect();
    assert_eq!(bundles.len(), 2, "seed and /x only");

    let (_, metadata, parsed) = read_bundle(&bundle_of(&dest, entry(&report, &seed)));
    let urls: Vec<&str> = parsed
        .discovered
        .iter()
        .map(|d| d["url"].as_str())
        .collect();
    assert_eq!(
        urls,
        vec![server.url("/x").as_str()],
        "one entry per bundle; failed pages unlisted"
    );
    assert_eq!(metadata["discovered"].as_array().unwrap().len(), 1);
}

#[test]
fn links_to_a_redirecting_duplicate_list_the_earlier_page() {
    let server = site(vec![
        ("/a", page("Seed A", &anchor("/x", "X"))),
        ("/b", page("Seed B", &anchor("/y", "Y"))),
        ("/x", page("X Page", "")),
        ("/y", Response::redirect(301, "/x")),
    ]);
    let dir = TestDir::new("follow-duplicate-alias");
    let dest = dir.join("out");
    let (seed_a, seed_b) = (server.url("/a"), server.url("/b"));
    let run = capture(&dir, &dest, &["--depth", "1", &seed_a, &seed_b]);
    assert_eq!(run.code(), 0, "{}", run.stderr);
    let report = run.json();
    assert_eq!(
        sources(&report),
        vec![seed_a.clone(), seed_b.clone(), server.url("/x")],
        "the duplicate gets no entry"
    );
    let x_bundle = entry(&report, &server.url("/x"))["bundle"].clone();

    let (_, metadata, parsed) = read_bundle(&bundle_of(&dest, entry(&report, &seed_b)));
    let alias = server.url("/y");
    assert_eq!(
        parsed.discovered.len(),
        1,
        "the alias lists the earlier page: {:?}",
        parsed.discovered
    );
    assert_eq!(
        parsed.discovered[0]["url"], alias,
        "named by its first link"
    );
    assert_eq!(parsed.discovered[0]["title"], "X Page");
    let listed = metadata["discovered"].as_array().unwrap();
    assert_eq!(listed.len(), 1, "{metadata:#}");
    assert_eq!(listed[0]["url"], alias.as_str());
    assert_eq!(listed[0]["bundle"], x_bundle);
}

#[test]
fn followed_page_failures_retain_prior_bundles_and_stay_unlisted() {
    let failing = Arc::new(AtomicBool::new(false));
    let flag = Arc::clone(&failing);
    let server = Server::new(move |req| match req.path.as_str() {
        "/" => page("Seed", &anchor("/a", "A")),
        "/a" if flag.load(Ordering::SeqCst) => Response::new(503),
        "/a" => page("A Page", ""),
        _ => Response::new(404),
    });
    let dir = TestDir::new("follow-retained");
    let dest = dir.join("out");
    let first = capture(&dir, &dest, &[&server.url("/a")]);
    assert_eq!(first.code(), 0, "{}", first.stderr);
    let prior = bundle_of(&dest, &first.json()["entries"][0]);
    let prior_index = fs::read(prior.join("index.md")).unwrap();

    failing.store(true, Ordering::SeqCst);
    let run = capture(
        &dir,
        &dest,
        &["--depth", "1", "--retries", "0", &server.url("/")],
    );
    assert_eq!(run.code(), 0, "{}", run.stderr);
    let report = run.json();
    let a = entry(&report, &server.url("/a"));
    assert_eq!(a["status"], "failed");
    assert_eq!(a["retained"], true);
    assert_eq!(fs::read(prior.join("index.md")).unwrap(), prior_index);
    let (_, _, parsed) = read_bundle(&bundle_of(&dest, entry(&report, &server.url("/"))));
    assert!(
        parsed.discovered.is_empty(),
        "retained bundles are not listed"
    );
}

/// The bundle name `url` gets, learned from a plain capture into a scratch destination.
fn bundle_name_of(dir: &TestDir, scratch: &str, url: &str) -> String {
    let run = capture(dir, &dir.join(scratch), &[url]);
    assert_eq!(run.code(), 0, "{}", run.stderr);
    run.json()["entries"][0]["bundle"]
        .as_str()
        .expect("scratch capture has a bundle")
        .to_string()
}

#[test]
fn discovered_preflight_collisions_use_page_budget() {
    let server = site(vec![
        (
            "/",
            page(
                "Seed",
                &format!(
                    "{}, {} and {}",
                    anchor("/p1", "P1"),
                    anchor("/p2", "P2"),
                    anchor("/p3", "P3")
                ),
            ),
        ),
        ("/p1", page("P1", "")),
        ("/p2", page("P2", "")),
        ("/p3", page("P3", "")),
    ]);
    let dir = TestDir::new("follow-collision-budget");
    let p1_bundle = bundle_name_of(&dir, "scratch", &server.url("/p1"));
    server.clear_logs();
    let dest = dir.join("out");
    let foreign = dest.join(&p1_bundle);
    fs::create_dir_all(&foreign).unwrap();
    fs::write(foreign.join("metadata.json"), "{not json").unwrap();
    fs::write(foreign.join("index.md"), "user index").unwrap();

    let seed = server.url("/");
    let run = capture(&dir, &dest, &["--depth", "1", "--max-pages", "2", &seed]);
    assert_eq!(run.code(), 0, "{}", run.stderr);
    let report = run.json();
    assert_eq!(
        sources(&report),
        vec![seed.clone(), server.url("/p1"), server.url("/p2")]
    );
    let collision = entry(&report, &server.url("/p1"));
    assert_eq!(collision["status"], "failed");
    assert_eq!(collision["error"]["code"], "collision");
    assert_eq!(collision["depth"], 1);
    assert_eq!(collision["discovered_from"], seed.as_str());
    assert_eq!(server.count("/p1"), 0, "collision found before any request");
    assert_eq!(entry(&report, &server.url("/p2"))["status"], "complete");
    assert_eq!(server.count("/p3"), 0, "{:?}", server.paths());
    assert_eq!(
        report["links_not_followed"]["budget"], 1,
        "the collision used budget"
    );
    assert_eq!(
        fs::read(foreign.join("metadata.json")).unwrap(),
        b"{not json"
    );
    assert_eq!(fs::read(foreign.join("index.md")).unwrap(), b"user index");
}

#[test]
fn staging_left_by_an_interrupted_follow_run_is_removed_next_run() {
    let server = site(vec![
        ("/", page("Seed", &anchor("/a", "A"))),
        ("/a", page("A Page", "")),
    ]);
    let dir = TestDir::new("follow-staging-orphans");
    let seed = server.url("/");
    let seed_bundle = bundle_name_of(&dir, "scratch-seed", &seed);
    let a_bundle = bundle_name_of(&dir, "scratch-a", &server.url("/a"));
    let dest = dir.join("out");
    fs::create_dir_all(&dest).unwrap();
    let orphans: Vec<_> = [
        (&seed_bundle, "0123456789abcdef"),
        (&a_bundle, "fedcba9876543210"),
    ]
    .into_iter()
    .map(|(bundle, nonce)| {
        let staging = dest.join(format!(".grubby-hands.staging.{bundle}.{nonce}"));
        fs::create_dir_all(&staging).unwrap();
        fs::write(staging.join("index.md"), "staged, never committed").unwrap();
        staging
    })
    .collect();

    let run = capture(&dir, &dest, &["--depth", "1", &seed]);
    assert_eq!(run.code(), 0, "{}", run.stderr);
    for staging in &orphans {
        assert!(!staging.exists(), "{} left behind", staging.display());
    }
    let leftovers: Vec<String> = fs::read_dir(&dest)
        .unwrap()
        .filter_map(Result::ok)
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .filter(|name| name.starts_with(".grubby-hands.staging."))
        .collect();
    assert!(leftovers.is_empty(), "{leftovers:?}");
    let report = run.json();
    for url in [&seed, &server.url("/a")] {
        assert!(
            bundle_of(&dest, entry(&report, url))
                .join("index.md")
                .is_file()
        );
    }
}

#[test]
fn exit_code_reflects_seeds_only() {
    let server = site(vec![
        ("/", page("Seed", &anchor("/broken", "broken link"))),
        ("/broken", Response::new(404)),
    ]);
    let dir = TestDir::new("follow-exit");
    let run = capture(&dir, &dir.join("ok"), &["--depth", "1", &server.url("/")]);
    assert_eq!(run.code(), 0, "{}", run.stderr);
    assert_eq!(
        entry(&run.json(), &server.url("/broken"))["status"],
        "failed"
    );

    let run = capture(
        &dir,
        &dir.join("bad"),
        &[
            "--depth",
            "1",
            &server.url("/"),
            &server.url("/missing-seed"),
        ],
    );
    assert_eq!(run.code(), 1, "a failed seed fails the run");
}

#[test]
fn bundles_are_committed_only_after_link_following_finishes() {
    let server = site(vec![
        ("/", page("Seed", &anchor("/slow", "slow page"))),
        (
            "/slow",
            page("Slow", "").with_delay(Duration::from_millis(1500)),
        ),
    ]);
    let dir = TestDir::new("follow-deferred");
    let dest = dir.join("out");
    let dest_for_run = dest.clone();
    let url = server.url("/");
    let cwd = dir.path().to_path_buf();
    let handle = thread::spawn(move || {
        run_cli(
            &[
                "--dir",
                dest_for_run.to_str().unwrap(),
                "--json",
                "--delay",
                "0",
                "--no-render",
                "--depth",
                "1",
                &url,
            ],
            &cwd,
        )
    });
    assert!(
        wait_until(Duration::from_secs(10), || server.count("/slow") == 1),
        "followed page requested"
    );
    let visible: Vec<String> = fs::read_dir(&dest)
        .unwrap()
        .filter_map(Result::ok)
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .filter(|name| !name.starts_with('.'))
        .collect();
    assert!(
        visible.is_empty(),
        "seed bundle committed early: {visible:?}"
    );
    let run = handle.join().unwrap();
    assert_eq!(run.code(), 0, "{}", run.stderr);
    let report = run.json();
    assert!(
        bundle_of(&dest, entry(&report, &server.url("/")))
            .join("index.md")
            .is_file()
    );
    let leftovers = fs::read_dir(&dest)
        .unwrap()
        .filter_map(Result::ok)
        .filter(|e| {
            e.file_name()
                .to_string_lossy()
                .starts_with(".grubby-hands.staging.")
        })
        .count();
    assert_eq!(leftovers, 0);
}

#[test]
fn human_output_lists_followed_pages_with_depth_and_not_followed_counts() {
    let server = site(vec![
        (
            "/",
            page(
                "Seed",
                &format!("{} and {}", anchor("/a", "A"), anchor("/b", "B")),
            ),
        ),
        ("/a", page("A Page", "")),
        ("/b", page("B Page", "")),
    ]);
    let dir = TestDir::new("follow-human");
    let dest = dir.join("out");
    let run = run_cli(
        &[
            "--dir",
            dest.to_str().unwrap(),
            "--delay",
            "0",
            "--no-render",
            "--depth",
            "1",
            "--max-pages",
            "1",
            &server.url("/"),
        ],
        dir.path(),
    );
    assert_eq!(run.code(), 0, "{}", run.stderr);
    let lines: Vec<&str> = run.stdout.lines().collect();
    assert_eq!(lines.len(), 3, "{}", run.stdout);
    assert!(lines[0].contains(&server.url("/")) && !lines[0].contains("depth"));
    assert!(
        lines[1].contains(&server.url("/a")) && lines[1].contains("depth 1"),
        "{}",
        lines[1]
    );
    assert!(
        lines[2].contains("not followed") && lines[2].contains("budget: 1"),
        "{}",
        lines[2]
    );

    // Nothing left unfollowed: no extra line.
    let run = run_cli(
        &[
            "--dir",
            dir.join("out2").to_str().unwrap(),
            "--delay",
            "0",
            "--no-render",
            &server.url("/a"),
        ],
        dir.path(),
    );
    assert_eq!(run.stdout.lines().count(), 1, "{}", run.stdout);
}

#[test]
fn installer_extension_links_are_skipped_before_request_and_budget() {
    const SEED_MD: &str = "# Downloads\n\n\
        - [Linux x64](/downloads/app-linux-x86_64.AppImage)\n\
        - [Linux arm64](/downloads/app-linux-arm64.AppImage)\n\
        - [macOS package](/downloads/app.pkg)\n\
        - [Snap package](/downloads/app.snap)\n\
        - [Next page](/ok)\n";
    let server = site(vec![
        (
            "/",
            Response::new(200)
                .with_header("Content-Type", "text/markdown; charset=utf-8")
                .with_body(SEED_MD.as_bytes().to_vec()),
        ),
        ("/ok", page("Ok Page", "")),
        ("/robots.txt", robots("User-agent: *\nAllow: /\n")),
    ]);
    let dir = TestDir::new("follow-installer-extensions");
    let dest = dir.join("out");
    let run = capture(
        &dir,
        &dest,
        &["--depth", "1", "--max-pages", "1", &server.url("/")],
    );
    assert_eq!(
        run.code(),
        0,
        "stdout:\n{}\nstderr:\n{}",
        run.stdout,
        run.stderr
    );
    let report = run.json();
    assert_eq!(sources(&report), vec![server.url("/"), server.url("/ok")]);
    assert_eq!(
        report["links_not_followed"],
        serde_json::json!({"robots": 0, "budget": 0})
    );
    assert_eq!(server.count("/ok"), 1);
    assert_eq!(server.count("/robots.txt"), 1);
    for path in server.paths() {
        assert!(
            !path.ends_with(".AppImage") && !path.ends_with(".pkg") && !path.ends_with(".snap"),
            "installer path was requested: {path}"
        );
    }
}
