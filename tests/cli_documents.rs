//! Linked document/risky/attachment downloads and file-only Seed bundles (CLI seam).

mod common;

use std::fs;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use common::*;

fn pdf_bytes(tag: &str) -> Vec<u8> {
    format!("%PDF-1.7\n{tag}\n%%EOF\n").into_bytes()
}

/// Pure-Rust stored ZIP builder (method 0) for document fixtures.
fn stored_zip(entries: &[(&str, &[u8])]) -> Vec<u8> {
    let mut out = Vec::new();
    let mut cd = Vec::new();
    for (name, data) in entries {
        let lho = out.len() as u32;
        let name_b = name.as_bytes();
        out.extend_from_slice(&0x04034b50u32.to_le_bytes());
        out.extend_from_slice(&20u16.to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes()); // flags
        out.extend_from_slice(&0u16.to_le_bytes()); // method 0
        out.extend_from_slice(&0u32.to_le_bytes()); // time/date
        out.extend_from_slice(&0u32.to_le_bytes()); // crc (not checked structurally)
        out.extend_from_slice(&(data.len() as u32).to_le_bytes());
        out.extend_from_slice(&(data.len() as u32).to_le_bytes());
        out.extend_from_slice(&(name_b.len() as u16).to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes()); // extra
        out.extend_from_slice(name_b);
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
        cd.extend_from_slice(&(name_b.len() as u16).to_le_bytes());
        cd.extend_from_slice(&0u16.to_le_bytes());
        cd.extend_from_slice(&0u16.to_le_bytes());
        cd.extend_from_slice(&0u16.to_le_bytes());
        cd.extend_from_slice(&0u16.to_le_bytes());
        cd.extend_from_slice(&0u32.to_le_bytes());
        cd.extend_from_slice(&lho.to_le_bytes());
        cd.extend_from_slice(name_b);
    }
    let cd_offset = out.len() as u32;
    let cd_size = cd.len() as u32;
    out.extend_from_slice(&cd);
    out.extend_from_slice(&0x06054b50u32.to_le_bytes());
    out.extend_from_slice(&0u16.to_le_bytes());
    out.extend_from_slice(&0u16.to_le_bytes());
    out.extend_from_slice(&(entries.len() as u16).to_le_bytes());
    out.extend_from_slice(&(entries.len() as u16).to_le_bytes());
    out.extend_from_slice(&cd_size.to_le_bytes());
    out.extend_from_slice(&cd_offset.to_le_bytes());
    out.extend_from_slice(&0u16.to_le_bytes());
    out
}

fn docx_bytes(with_vba: bool) -> Vec<u8> {
    if with_vba {
        stored_zip(&[
            ("[Content_Types].xml", b"<Types/>"),
            ("word/document.xml", b"<document/>"),
            ("word/vbaProject.bin", b"vba"),
        ])
    } else {
        stored_zip(&[
            ("[Content_Types].xml", b"<Types/>"),
            ("word/document.xml", b"<document/>"),
        ])
    }
}

fn epub_bytes() -> Vec<u8> {
    stored_zip(&[
        ("mimetype", b"application/epub+zip"),
        ("content.opf", b"<opf/>"),
    ])
}

fn file_response(content_type: &str, bytes: Vec<u8>) -> Response {
    let r = Response::new(200).with_body(bytes);
    if content_type.is_empty() {
        r.without_content_type()
    } else {
        r.content_type(content_type)
    }
}

fn assert_no_staging_or_temp(dest: &std::path::Path) {
    if !dest.exists() {
        return;
    }
    for entry in fs::read_dir(dest).unwrap() {
        let name = entry.unwrap().file_name().to_string_lossy().into_owned();
        assert!(
            !name.starts_with(".grubby-hands.staging.")
                && !name.starts_with(".grubby-hands.trash."),
            "leftover hidden dir in destination: {name}"
        );
    }
}

#[test]
fn documents_and_no_documents_conflict_exit_2_without_requests_or_json() {
    let requests = Arc::new(AtomicUsize::new(0));
    let counter = Arc::clone(&requests);
    let server = Server::new(move |_| {
        counter.fetch_add(1, Ordering::SeqCst);
        Response::html(article_html("Seed", ""))
    });
    let dir = TestDir::new("documents-flag-conflict");
    let dest = dir.join("out");
    let run = run_json(
        &dir,
        &dest,
        &["--documents", "--no-documents", &server.url("/page")],
        false,
    );
    assert_eq!(run.code(), 2, "stderr: {}", run.stderr);
    assert!(run.stdout.is_empty(), "no JSON on conflict: {}", run.stdout);
    assert_eq!(requests.load(Ordering::SeqCst), 0, "zero HTTP requests");
    assert_eq!(server.paths(), Vec::<String>::new());
}

#[test]
fn default_documents_download_and_rewrite_and_no_documents_disables_only_links() {
    let pdf = pdf_bytes("default-pdf");
    let csv = b"a,b\n1,2\n".to_vec();
    let epub = epub_bytes();
    let txt = b"Plain text document\n".to_vec();
    let docx = docx_bytes(false);
    let zip = stored_zip(&[("inner.txt", b"inside zip")]);
    let (pdf_s, csv_s, epub_s, txt_s) = (pdf.clone(), csv.clone(), epub.clone(), txt.clone());
    let html_for_raw = Arc::new(Mutex::new(String::new()));
    let html_for_raw_handler = Arc::clone(&html_for_raw);

    let server = Server::new(move |req| match req.path.as_str() {
        "/page" => {
            let html = article_html(
                "Docs Page",
                r#"<p>Links: <a href="/a.pdf">pdf</a> <a href="/b.csv">csv</a> <a href="/c.epub">epub</a> <a href="/d.txt">txt</a> <a href="/e.docx">docx</a> <a href="/f.zip">zip</a> <a href="/run.sh">sh</a></p>"#,
            );
            *html_for_raw_handler.lock().unwrap() = html.clone();
            Response::html(html)
        }
        "/a.pdf" => file_response("application/pdf; charset=binary", pdf_s.clone()),
        "/b.csv" => file_response("text/csv", csv_s.clone()),
        "/c.epub" => file_response("application/epub+zip", epub_s.clone()),
        "/d.txt" => file_response("text/plain; charset=utf-8", txt_s.clone()),
        "/e.docx" => file_response(
            "application/vnd.openxmlformats-officedocument.wordprocessingml.document",
            docx.clone(),
        ),
        "/f.zip" => file_response("application/zip", zip.clone()),
        _ => Response::new(404),
    });
    let dir = TestDir::new("default-docs");
    let dest = dir.join("default");
    let run = run_json(&dir, &dest, &["--no-render", &server.url("/page")], false);
    assert_eq!(run.code(), 0, "stdout {} stderr {}", run.stdout, run.stderr);
    let report = run.json();
    assert_eq!(report["schema_version"], 3);
    assert_eq!(report["entries"][0]["status"], "complete");
    let bundle = bundle_path(&dest, &report);
    let (_, metadata, parsed) = read_bundle(&bundle);
    assert_eq!(metadata["schema_version"], 4, "{metadata}");
    assert_eq!(metadata["status"], "complete");
    assert_eq!(
        metadata["attachments"].as_array().unwrap().len(),
        4,
        "{metadata}"
    );
    assert_eq!(metadata["warnings"], serde_json::json!([]));
    let attachments = metadata["attachments"].as_array().unwrap();
    let expected = [
        ("/a.pdf", &pdf, "application/pdf"),
        ("/b.csv", &csv, "text/csv"),
        ("/c.epub", &epub, "application/epub+zip"),
        ("/d.txt", &txt, "text/plain"),
    ];
    for (att, (path, bytes, essence)) in attachments.iter().zip(expected.iter()) {
        assert_eq!(att["url"], server.url(path));
        assert_eq!(att["media_type"], *essence);
        assert_eq!(att["bytes"], bytes.len() as u64);
        assert_eq!(att["sha256"], sha256_hex(bytes));
        let rel = att["path"].as_str().unwrap();
        assert!(rel.starts_with("attachments/"), "{rel}");
        assert_eq!(
            fs::read(bundle.join(rel)).unwrap(),
            bytes.as_slice(),
            "exact saved bytes"
        );
        assert!(
            parsed.body.contains(&format!("]({rel})")),
            "rewritten {rel} in {}",
            parsed.body
        );
    }
    assert!(
        parsed
            .body
            .contains(&format!("[docx]({})", server.url("/e.docx"))),
        "risky not downloaded {}",
        parsed.body
    );
    assert!(
        parsed
            .body
            .contains(&format!("[zip]({})", server.url("/f.zip"))),
        "zip off {}",
        parsed.body
    );
    assert!(
        parsed
            .body
            .contains(&format!("[sh]({})", server.url("/run.sh"))),
        "sh never {}",
        parsed.body
    );
    assert_eq!(server.count("/e.docx"), 0);
    assert_eq!(server.count("/f.zip"), 0);
    assert_eq!(server.count("/run.sh"), 0);
    assert_eq!(
        fs::read(bundle.join("raw.html")).unwrap(),
        html_for_raw.lock().unwrap().as_bytes()
    );
    assert_eq!(metadata["discovered"], serde_json::json!([]));
    assert_no_staging_or_temp(&dest);

    // --no-documents: zero document requests, links as in pre-attachment body, schema 4, no attachments/.
    server.clear_logs();
    let dest_off = dir.join("off");
    let run_off = run_json(
        &dir,
        &dest_off,
        &["--no-render", "--no-documents", &server.url("/page")],
        false,
    );
    assert_eq!(run_off.code(), 0, "{}", run_off.stdout);
    for p in ["/a.pdf", "/b.csv", "/c.epub", "/d.txt", "/e.docx", "/f.zip"] {
        assert_eq!(server.count(p), 0, "unexpected request to {p}");
    }
    let bundle_off = bundle_path(&dest_off, &run_off.json());
    let (_, meta_off, parsed_off) = read_bundle(&bundle_off);
    assert_eq!(meta_off["schema_version"], 4);
    assert_eq!(meta_off["attachments"], serde_json::json!([]));
    assert!(
        !bundle_off.join("attachments").exists(),
        "no attachments/ dir when empty"
    );
    for link in ["/a.pdf", "/b.csv", "/c.epub", "/d.txt"] {
        assert!(
            parsed_off.body.contains(&server.url(link)),
            "link {link} stays remote: {}",
            parsed_off.body
        );
    }
}

#[test]
fn independent_flags_and_excluded_extensions_never_requested() {
    let png = [b"\x89PNG\r\n\x1a\n".as_slice(), b"png-link"].concat();
    let mp3 = b"ID3\x04\x00mp3-audio".to_vec();
    let woff = b"wOF2font-bytes".to_vec();
    let zip = stored_zip(&[("a.txt", b"hello")]);
    let server = Server::new(move |req| match req.path.as_str() {
        "/page" => Response::html(article_html(
            "Flags",
            r#"<p>
            <a href="/doc.pdf">pdf</a> <a href="/word.docx">docx</a>
            <a href="/pack.zip">zip</a> <a href="/pic.png">png</a> <a href="/song.mp3">mp3</a> <a href="/font.woff2">font</a>
            <a href="/SETUP.EXE">setup</a> <a href="/setup%2Eexe">enc-exe</a> <a href="/evil.exe?q=1">q-exe</a>
            <a href="/run.sh">sh</a> <a href="/pkg.deb">deb</a> <a href="/x.ps1">ps1</a>
            </p>"#,
        )),
        "/doc.pdf" => file_response("application/pdf", pdf_bytes("doc")),
        "/word.docx" => file_response(
            "application/vnd.openxmlformats-officedocument.wordprocessingml.document",
            docx_bytes(false),
        ),
        "/pack.zip" => file_response("application/zip", zip.clone()),
        "/pic.png" => file_response("image/png", png.clone()),
        "/song.mp3" => file_response("audio/mpeg", mp3.clone()),
        "/font.woff2" => file_response("font/woff2", woff.clone()),
        _ => file_response("application/octet-stream", b"MZ executable body".to_vec()),
    });
    let dir = TestDir::new("flag-independence");

    // --no-documents --risky-documents: DOCX downloads, PDF does not, ZIP does not.
    let dest1 = dir.join("risky");
    let run1 = run_json(
        &dir,
        &dest1,
        &[
            "--no-render",
            "--no-documents",
            "--risky-documents",
            &server.url("/page"),
        ],
        false,
    );
    assert_eq!(run1.code(), 0, "{}", run1.stdout);
    assert_eq!(server.count("/word.docx"), 1);
    assert_eq!(server.count("/doc.pdf"), 0);
    assert_eq!(server.count("/pack.zip"), 0);

    // --attachments alone (plus --no-documents to prove independence from documents): zip/png/mp3/font download, pdf/docx do not.
    server.clear_logs();
    let dest2 = dir.join("attach");
    let run2 = run_json(
        &dir,
        &dest2,
        &[
            "--no-render",
            "--no-documents",
            "--attachments",
            &server.url("/page"),
        ],
        false,
    );
    assert_eq!(
        run2.code(),
        0,
        "{} {}",
        run2.stdout,
        read_bundle(&bundle_path(&dest2, &run2.json())).1["warnings"]
    );
    assert_eq!(server.count("/pack.zip"), 1);
    assert_eq!(server.count("/pic.png"), 1);
    assert_eq!(server.count("/song.mp3"), 1);
    assert_eq!(server.count("/font.woff2"), 1);
    assert_eq!(server.count("/doc.pdf"), 0);
    assert_eq!(server.count("/word.docx"), 0);
    let meta = read_bundle(&bundle_path(&dest2, &run2.json())).1;
    assert_eq!(meta["attachments"].as_array().unwrap().len(), 4);

    // Every flag on: excluded executables/scripts/installers never requested.
    server.clear_logs();
    let dest3 = dir.join("all-on");
    let run3 = run_json(
        &dir,
        &dest3,
        &[
            "--no-render",
            "--documents",
            "--risky-documents",
            "--attachments",
            &server.url("/page"),
        ],
        false,
    );
    assert_eq!(run3.code(), 0, "{}", run3.stdout);
    assert_eq!(
        meta_attachments_count(&dest3, &run3.json()),
        6,
        "6 bucket files downloaded"
    );
    for forbidden in [
        "/SETUP.EXE",
        "/setup%2Eexe",
        "/evil.exe?q=1",
        "/run.sh",
        "/pkg.deb",
        "/x.ps1",
    ] {
        assert_eq!(
            server.count(forbidden),
            0,
            "{forbidden} must never be requested"
        );
    }
}

fn meta_attachments_count(dest: &std::path::Path, report: &serde_json::Value) -> usize {
    read_bundle(&bundle_path(dest, report)).1["attachments"]
        .as_array()
        .unwrap()
        .len()
}

#[test]
fn link_following_skip_does_not_consume_robots_or_budget_for_bucket_links() {
    // Only bucket/excluded links plus exactly --max-pages page links so no page is left over.
    let links = [
        "/a.pdf", "/b.csv", "/c.docx", "/d.zip", "/e.png", "/f.exe", "/g.sh", "/h.zst",
    ];
    let mut extra = String::new();
    for l in links {
        extra.push_str(&format!(r#"<a href="{l}">f</a> "#));
    }
    for l in ["/p1.html", "/p2.php"] {
        extra.push_str(&format!(r#"<a href="{l}">p</a> "#));
    }
    let server = Server::new(move |req| match req.path.as_str() {
        "/" => Response::html(article_html("Seed", &extra)),
        "/p1.html" | "/p2.php" => Response::html(article_html("Followed", "")),
        "/robots.txt" => Response::new(200)
            .content_type("text/plain")
            .with_body(b"User-agent: *\nAllow: /\n".to_vec()),
        _ => Response::html(article_html("Should not be followed", "")),
    });
    let dir = TestDir::new("follow-skip-no-budget");
    let dest = dir.join("out");
    let run = run_json(
        &dir,
        &dest,
        &[
            "--no-render",
            "--no-documents",
            "--depth",
            "1",
            "--max-pages",
            "2",
            &server.url("/"),
        ],
        false,
    );
    assert_eq!(run.code(), 0, "{}", run.stdout);
    let report = run.json();
    assert_eq!(
        report["links_not_followed"],
        serde_json::json!({"robots": 0, "budget": 0})
    );
    assert_eq!(report["entries"].as_array().unwrap().len(), 3);
    for p in links {
        assert_eq!(server.count(p), 0, "{p} never requested");
    }
    assert_eq!(
        server.count("/robots.txt"),
        1,
        "only one robots fetch for two real pages"
    );
    let seed_meta = read_bundle(&bundle_path(&dest, &report)).1;
    assert_eq!(seed_meta["schema_version"], 4);
    assert_eq!(seed_meta["discovered"].as_array().unwrap().len(), 2);
}

#[test]
fn depth_zero_attachment_headers_fragments_dedupe_and_query_identity() {
    let pdf = pdf_bytes("frag-and-query");
    let zip_a = stored_zip(&[("a", b"a1")]);
    let zip_b = stored_zip(&[("a", b"a2")]);
    let (pdf_s, zip_a_s, zip_b_s) = (pdf.clone(), zip_a.clone(), zip_b.clone());
    let seen_headers = Arc::new(Mutex::new(Vec::new()));
    let headers_clone = Arc::clone(&seen_headers);
    let server = Server::new(move |req| {
        let base = req.path.split('?').next().unwrap_or("").to_string();
        match base.as_str() {
            "/page" => Response::html(article_html(
                "Dedupe",
                r#"<p>
                <a href="/file.pdf">one</a> <a href="/file.pdf">two</a> <a href="/file.pdf">three</a> <a href="/file.pdf">four</a> <a href="/file.pdf">five</a>
                <a href="/file.pdf#page=2">p2</a> <a href="/file.pdf#page=3">p3</a>
                <a href="/q.zip?a=1">qa</a> <a href="/q.zip?a=2">qb</a>
                </p>"#,
            )),
            "/file.pdf" => {
                headers_clone
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .push((
                        req.header("accept").unwrap_or("").to_string(),
                        req.header("accept-language").unwrap_or("").to_string(),
                        req.header("user-agent").unwrap_or("").to_string(),
                    ));
                file_response("application/pdf; charset=binary", pdf_s.clone())
            }
            "/q.zip" => {
                if req.path.contains("a=1") {
                    file_response("application/zip", zip_a_s.clone())
                } else {
                    file_response("application/zip", zip_b_s.clone())
                }
            }
            _ => Response::new(404),
        }
    });
    let dir = TestDir::new("att-dedupe");
    let dest = dir.join("out");
    let run = run_json(
        &dir,
        &dest,
        &[
            "--no-render",
            "--attachments",
            "--user-agent",
            "CustomUA/1.2",
            &server.url("/page"),
        ],
        false,
    );
    assert_eq!(run.code(), 0, "{}", run.stdout);
    assert_eq!(
        server.count("/file.pdf"),
        1,
        "fragment variants dedupe to one request"
    );
    assert_eq!(server.count("/q.zip?a=1"), 1);
    assert_eq!(server.count("/q.zip?a=2"), 1);
    assert_eq!(server.count("/robots.txt"), 0, "no robots for attachments");

    let bundle = bundle_path(&dest, &run.json());
    let (_, metadata, parsed) = read_bundle(&bundle);
    let atts = metadata["attachments"].as_array().unwrap();
    assert_eq!(atts.len(), 3);
    assert_eq!(
        atts[0]["url"],
        server.url("/file.pdf"),
        "metadata url fragment-cleared"
    );
    assert_eq!(atts[0]["media_type"], "application/pdf");
    assert_eq!(atts[0]["sha256"], sha256_hex(&pdf));
    assert_eq!(
        fs::read(bundle.join(atts[0]["path"].as_str().unwrap())).unwrap(),
        pdf
    );
    assert_ne!(atts[1]["path"], atts[2]["path"]);
    assert_eq!(
        fs::read(bundle.join(atts[1]["path"].as_str().unwrap())).unwrap(),
        zip_a
    );
    assert_eq!(
        fs::read(bundle.join(atts[2]["path"].as_str().unwrap())).unwrap(),
        zip_b
    );

    let rel = atts[0]["path"].as_str().unwrap();
    assert_eq!(
        parsed.body.matches(rel).count(),
        7,
        "all 7 occurrences rewritten: {}",
        parsed.body
    );
    assert!(parsed.body.contains(&format!("]({rel}#page=2)")));
    assert!(parsed.body.contains(&format!("]({rel}#page=3)")));

    let headers = seen_headers.lock().unwrap();
    assert_eq!(headers.len(), 1);
    assert_eq!(headers[0].0, "*/*", "Accept */*");
    assert_eq!(headers[0].1, "en, *;q=0.5");
    assert_eq!(headers[0].2, "CustomUA/1.2");
    drop(headers);

    // Stable repeated-run names on rerun.
    let run2 = run_json(
        &dir,
        &dest,
        &["--no-render", "--attachments", &server.url("/page")],
        false,
    );
    let meta2_r = read_bundle(&bundle_path(&dest, &run2.json())).1;
    assert_eq!(
        run2.code(),
        0,
        "run2 stdout {} stderr {} meta_warn {:?}",
        run2.stdout,
        run2.stderr,
        meta2_r["warnings"]
    );
    let meta2 = meta2_r;
    assert_eq!(meta2["attachments"], metadata["attachments"]);
}

#[test]
fn assets_do_not_wait_for_page_spacing_and_pages_do() {
    let pdf = pdf_bytes("spacing");
    let server = Server::new(move |req| match req.path.as_str() {
        "/p1" => Response::html(article_html(
            "P1",
            r#"<a href="/a1.pdf">a1</a> <a href="/a2.pdf">a2</a>"#,
        )),
        "/p2" => Response::html(article_html("P2", "")),
        "/a1.pdf" | "/a2.pdf" => file_response("application/pdf", pdf.clone()),
        _ => Response::new(404),
    });
    let dir = TestDir::new("asset-page-spacing");
    let dest = dir.join("out");
    let run = run_cli(
        &[
            "--dir",
            dest.to_str().unwrap(),
            "--json",
            "--no-render",
            "--delay",
            "1s",
            "--concurrency",
            "4",
            &server.url("/p1"),
            &server.url("/p2"),
        ],
        dir.path(),
    );
    assert_eq!(run.code(), 0, "stdout {} stderr {}", run.stdout, run.stderr);
    let logs = server.logs();
    let find = |path: &str| logs.iter().find(|l| l.path == path).unwrap();
    let p1 = find("/p1");
    let p2 = find("/p2");
    let a1 = find("/a1.pdf");
    let a2 = find("/a2.pdf");
    let page_gap = p2.started.duration_since(p1.finished.unwrap());
    assert!(
        page_gap >= Duration::from_millis(900),
        "page spacing applies: {page_gap:?}"
    );
    assert!(
        a1.finished.unwrap() < p2.started && a2.finished.unwrap() < p2.started,
        "assets from page 1 ran during the page-spacing window without waiting for it"
    );
    let asset_gap = a2.started.duration_since(a1.finished.unwrap());
    assert!(
        asset_gap < Duration::from_millis(500),
        "no page spacing after asset completion: {asset_gap:?}"
    );
}

#[test]
fn attachment_at_any_depth_cross_host_and_outside_scope_without_budget_or_discovered() {
    let pdf = pdf_bytes("deep-and-external");
    let server = Server::new(move |req| match req.path.as_str() {
        "/" => Response::html(article_html("Root", r#"<a href="/lvl1">go</a>"#)),
        "/lvl1" => Response::html(article_html(
            "Lvl1",
            &format!(
                r#"<a href="http://localhost:{}/deep.pdf">deep</a>"#,
                req.header("host").unwrap().rsplit(':').next().unwrap()
            ),
        )),
        "/deep.pdf" => file_response("application/pdf", pdf.clone()),
        _ => Response::new(404),
    });
    let dir = TestDir::new("deep-external-att");
    let dest = dir.join("out");
    let run = run_json(
        &dir,
        &dest,
        &[
            "--no-render",
            "--depth",
            "1",
            "--scope",
            "host",
            "--max-pages",
            "1",
            &server.url("/"),
        ],
        false,
    );
    assert_eq!(run.code(), 0, "{}", run.stdout);
    assert_eq!(
        server.count("/deep.pdf"),
        1,
        "cross-host attachment at max depth downloads under --scope host"
    );
    assert_eq!(
        server.count("/robots.txt"),
        1,
        "robots fetched only for /lvl1 page, not attachment"
    );
    let report = run.json();
    assert_eq!(
        report["links_not_followed"],
        serde_json::json!({"robots": 0, "budget": 0})
    );
    assert_eq!(report["entries"].as_array().unwrap().len(), 2);
    let dest_bundle = dest.join(report["entries"][1]["bundle"].as_str().unwrap());
    let (_, meta, parsed) = read_bundle(&dest_bundle);
    assert_eq!(meta["attachments"].as_array().unwrap().len(), 1);
    assert!(parsed.body.contains("attachments/"), "{}", parsed.body);
    assert_eq!(meta["discovered"], serde_json::json!([]));
}

#[test]
fn attachment_and_warning_order_is_first_appearance_and_warning_urls_fragment_free() {
    let pdf_a = pdf_bytes("slow-a");
    let pdf_d = pdf_bytes("fast-d");
    let server = Server::new(move |req| match req.path.as_str() {
        "/page" => Response::html(article_html(
            "Order",
            r#"<p><a href="/slow-a.pdf#frag">a</a> <a href="/missing-b.pdf#frag">b</a> <a href="/fast-d.pdf">d</a> <a href="/bad-c.csv">c</a></p><img src="/broken.png" alt="img">"#,
        )),
        "/slow-a.pdf" => {
            file_response("application/pdf", pdf_a.clone()).with_delay(Duration::from_millis(250))
        }
        "/missing-b.pdf" => {
            file_response("application/pdf", pdf_bytes("404 body")).with_status(404)
        }
        "/fast-d.pdf" => file_response("application/pdf", pdf_d.clone()),
        "/bad-c.csv" => file_response("text/csv", b"text\0with-nul".to_vec())
            .with_delay(Duration::from_millis(50)),
        "/broken.png" => Response::new(404),
        _ => Response::new(404),
    });
    let dir = TestDir::new("att-warning-order");
    let dest = dir.join("out");
    let run = run_json(
        &dir,
        &dest,
        &["--no-render", "--retries", "0", &server.url("/page")],
        false,
    );
    assert_eq!(run.code(), 1, "seed partial exits 1");
    let report = run.json();
    assert_eq!(report["entries"][0]["status"], "partial");
    let bundle = bundle_path(&dest, &report);
    let (_, meta, parsed) = read_bundle(&bundle);
    assert_eq!(meta["status"], "partial");
    let atts = meta["attachments"].as_array().unwrap();
    assert_eq!(atts.len(), 2, "{atts:?}");
    assert_eq!(atts[0]["url"], server.url("/slow-a.pdf"));
    assert_eq!(atts[1]["url"], server.url("/fast-d.pdf"));
    assert_eq!(server.count("/slow-a.pdf"), 1);
    assert_eq!(server.count("/missing-b.pdf"), 1);

    let warnings = meta["warnings"].as_array().unwrap();
    let codes: Vec<&str> = warnings
        .iter()
        .map(|w| w["code"].as_str().unwrap())
        .collect();
    assert_eq!(
        codes,
        vec![
            "image_download_failed",
            "attachment_download_failed",
            "attachment_type_mismatch"
        ],
        "image then attachment warnings in first appearance: {warnings:#?}"
    );
    assert_eq!(
        warnings[1]["url"],
        server.url("/missing-b.pdf"),
        "warning url fragment-cleared"
    );
    assert_eq!(warnings[2]["url"], server.url("/bad-c.csv"));
    assert_eq!(report["entries"][0]["warnings"], warnings.len() as u64);
    assert!(parsed.body.contains(&server.url("/missing-b.pdf")));
    assert!(parsed.body.contains(&server.url("/bad-c.csv")));

    // Identical attachment failure on a depth-1 discovered page leaves exit 0 when seeds complete.
    let server2 = Server::new(move |req| match req.path.as_str() {
        "/" => Response::html(article_html("Seed", r#"<a href="/child">child page</a>"#)),
        "/child" => Response::html(article_html("Child", r#"<a href="/bad.pdf">bad pdf</a>"#)),
        "/bad.pdf" => Response::new(404),
        _ => Response::new(404),
    });
    let dest2 = dir.join("depth1-partial");
    let run2 = run_json(
        &dir,
        &dest2,
        &[
            "--no-render",
            "--depth",
            "1",
            "--retries",
            "0",
            &server2.url("/"),
        ],
        false,
    );
    assert_eq!(
        run2.code(),
        0,
        "discovered partial never fails run exit code: {}",
        run2.stdout
    );
    let report2 = run2.json();
    assert_eq!(report2["entries"][0]["status"], "complete");
    assert_eq!(report2["entries"][1]["status"], "partial");
    assert_eq!(report2["schema_version"], 3);
}

#[test]
fn attachment_validation_and_media_type_table_linked() {
    let pdf = pdf_bytes("valid-pdf");
    let zip = stored_zip(&[("hello.txt", b"hi")]);
    let mut pe = vec![0u8; 0x84];
    pe[0] = b'M';
    pe[1] = b'Z';
    pe[0x3c..0x40].copy_from_slice(&0x80u32.to_le_bytes());
    pe[0x80..0x84].copy_from_slice(b"PE\0\0");

    let server = Server::new(move |req| match req.path.as_str() {
        "/page" => Response::html(article_html(
            "Validation",
            r#"<p>
            <a href="/html-mime.pdf">1</a>
            <a href="/html-bytes.pdf">2</a>
            <a href="/html-notype.pdf">3</a>
            <a href="/text-plain.pdf">4</a>
            <a href="/zip-as-pdf.zip">5</a>
            <a href="/empty.pdf">6</a>
            <a href="/exe-mime.pdf">7</a>
            <a href="/pe-magic.pdf">8</a>
            <a href="/printable-pdf.txt">9</a>
            <a href="/nul-csv.csv">10</a>
            <a href="/docx-macro-as.docx">11</a>
            <a href="/corrupt-eocd.zip">12</a>
            <a href="/ok-plain-zip.zip">13</a> <a href="/notype-ok.pdf">14</a>
            </p>"#,
        )),
        "/html-mime.pdf" => {
            file_response("text/html; charset=utf-8", b"<html>login</html>".to_vec())
        }
        "/html-bytes.pdf" => file_response(
            "application/pdf",
            b"  <!DOCTYPE html><html>x</html>".to_vec(),
        ),
        "/html-notype.pdf" => file_response("", b"<body>html</body>".to_vec()),
        "/text-plain.pdf" => file_response("text/plain; charset=utf-8", pdf.clone()),
        "/zip-as-pdf.zip" => file_response("application/pdf", zip.clone()),
        "/empty.pdf" => file_response("application/pdf", Vec::new()),
        "/exe-mime.pdf" => file_response("application/x-msdownload", pdf.clone()),
        "/pe-magic.pdf" => file_response("application/pdf", pe.clone()),
        "/printable-pdf.txt" => {
            file_response("text/plain", b"%PDF- mention in plain text".to_vec())
        }
        "/nul-csv.csv" => file_response("text/csv", b"col1,col2\n\x00binary\n".to_vec()),
        "/docx-macro-as.docx" => file_response("application/octet-stream", docx_bytes(true)),
        "/corrupt-eocd.zip" => {
            let mut z = stored_zip(&[("x", b"y")]);
            let last = z.len() - 22;
            z[last] = 0;
            file_response("application/zip", z)
        }
        "/ok-plain-zip.zip" => file_response("application/pdf", zip.clone()),
        "/notype-ok.pdf" => file_response("", pdf.clone()),
        _ => Response::new(404),
    });
    let dir = TestDir::new("att-validation-table");
    let dest = dir.join("out");
    let run = run_json(
        &dir,
        &dest,
        &[
            "--no-render",
            "--attachments",
            "--risky-documents",
            "--retries",
            "0",
            &server.url("/page"),
        ],
        false,
    );
    assert_eq!(run.code(), 1, "partial seed");
    let report = run.json();
    let bundle = bundle_path(&dest, &report);
    let (_, meta, parsed) = read_bundle(&bundle);

    // Successes: #4 text-plain.pdf, #5 zip-as-pdf.zip (ZIP magic on .zip with application/pdf MIME!), #9 printable-pdf.txt, #13 ok-plain-zip.zip.
    let atts = meta["attachments"].as_array().unwrap();
    assert_eq!(atts.len(), 5, "{atts:#?}");
    assert_eq!(atts[4]["url"], server.url("/notype-ok.pdf"));
    assert!(
        atts[4]["media_type"].is_null(),
        "missing content-type records null: {atts:?}"
    );
    assert_eq!(atts[0]["url"], server.url("/text-plain.pdf"));
    assert_eq!(atts[0]["media_type"], "text/plain");
    assert_eq!(atts[1]["url"], server.url("/zip-as-pdf.zip"));
    assert_eq!(atts[1]["media_type"], "application/pdf");
    assert_eq!(atts[3]["url"], server.url("/ok-plain-zip.zip"));
    assert_eq!(atts[3]["media_type"], "application/pdf");

    let warnings = meta["warnings"].as_array().unwrap();
    assert_eq!(warnings.len(), 9, "{warnings:#?}");
    // Warnings follow first-appearance of candidates (skipping successes).
    let expected_order = [
        ("/html-mime.pdf", "attachment_download_failed"),
        ("/html-bytes.pdf", "attachment_download_failed"),
        ("/html-notype.pdf", "attachment_download_failed"),
        ("/empty.pdf", "attachment_type_mismatch"),
        ("/exe-mime.pdf", "attachment_type_mismatch"),
        ("/pe-magic.pdf", "attachment_type_mismatch"),
        ("/nul-csv.csv", "attachment_type_mismatch"),
        ("/docx-macro-as.docx", "attachment_type_mismatch"),
        ("/corrupt-eocd.zip", "attachment_type_mismatch"),
    ];
    for (w, (path, code)) in warnings.iter().zip(expected_order.iter()) {
        assert_eq!(w["code"], *code, "{path}: {w}");
        assert_eq!(w["url"], server.url(path), "warning url");
        assert!(
            parsed.body.contains(&server.url(path)),
            "failed link stays remote {path}"
        );
    }
}

#[test]
fn linked_redirect_to_excluded_extension_fails_executable_guard() {
    let server = Server::new(move |req| match req.path.as_str() {
        "/page" => Response::html(article_html(
            "Redirect",
            r#"<p><a href="/link-one.pdf">one</a> <a href="/link-two.csv">two</a></p>"#,
        )),
        "/link-one.pdf" => Response::redirect(302, "/run.bat"),
        "/run.bat" => file_response("text/plain", b"echo hello\n".to_vec()),
        "/link-two.csv" => Response::redirect(302, "/evil.exe"),
        "/evil.exe" => file_response("application/octet-stream", b"not binary script".to_vec()),
        _ => Response::new(404),
    });
    let dir = TestDir::new("att-redirect-exec");
    let dest = dir.join("out");
    let run = run_json(&dir, &dest, &["--no-render", &server.url("/page")], false);
    assert_eq!(run.code(), 1);
    let meta = read_bundle(&bundle_path(&dest, &run.json())).1;
    assert_eq!(meta["attachments"], serde_json::json!([]));
    let warnings = meta["warnings"].as_array().unwrap();
    assert_eq!(warnings.len(), 2);
    assert_eq!(warnings[0]["code"], "attachment_type_mismatch");
    assert_eq!(warnings[0]["url"], server.url("/link-one.pdf"));
    assert_eq!(warnings[1]["code"], "attachment_type_mismatch");
    assert_eq!(warnings[1]["url"], server.url("/link-two.csv"));
    assert_eq!(
        server.count("/run.bat"),
        1,
        "redirect followed to discover final URL"
    );
    assert!(!bundle_path(&dest, &run.json()).join("attachments").exists());
}

#[test]
fn linked_svg_and_bmff_cross_brand_cases() {
    fn ftyp(major: &[u8; 4], compat: &[[u8; 4]]) -> Vec<u8> {
        let mut payload = major.to_vec();
        payload.extend_from_slice(&0u32.to_be_bytes());
        for c in compat {
            payload.extend_from_slice(c);
        }
        let size = (8 + payload.len()) as u32;
        let mut out = size.to_be_bytes().to_vec();
        out.extend_from_slice(b"ftyp");
        out.extend_from_slice(&payload);
        out
    }
    let server = Server::new(move |req| match req.path.as_str() {
        "/page" => Response::html(article_html(
            "Svg Bmff",
            r#"<p><a href="/a.svg">s1</a> <a href="/b.svg">s2</a> <a href="/c.avif">a1</a> <a href="/d.mp4">m1</a> <a href="/e.m4a">m4</a> <a href="/f.mov">mv</a> <a href="/g.avif">a2bad</a></p>"#,
        )),
        "/a.svg" => file_response(
            "image/svg+xml",
            b"<?xml version=\"1.0\"?><!-- c --><svg xmlns=\"x\"/>".to_vec(),
        ),
        "/b.svg" => file_response("image/svg+xml", pdf_bytes("not svg")),
        "/c.avif" => file_response("image/avif", ftyp(b"isom", &[*b"avif"])),
        "/d.mp4" => file_response("video/mp4", ftyp(b"M4A ", &[*b"isom"])),
        "/e.m4a" => file_response("audio/mp4", ftyp(b"M4A ", &[])),
        "/f.mov" => file_response("video/quicktime", ftyp(b"isom", &[*b"qt  "])),
        "/g.avif" => file_response("image/avif", ftyp(b"mp41", &[])),
        _ => Response::new(404),
    });
    let dir = TestDir::new("att-svg-bmff");
    let dest = dir.join("out");
    let run = run_json(
        &dir,
        &dest,
        &["--no-render", "--attachments", &server.url("/page")],
        false,
    );
    assert_eq!(run.code(), 1, "two failures -> partial");
    let meta = read_bundle(&bundle_path(&dest, &run.json())).1;
    assert_eq!(
        meta["attachments"].as_array().unwrap().len(),
        5,
        "{}",
        meta["attachments"]
    );
    let warnings = meta["warnings"].as_array().unwrap();
    assert_eq!(warnings.len(), 2);
    assert_eq!(warnings[0]["url"], server.url("/b.svg"));
    assert_eq!(warnings[1]["url"], server.url("/g.avif"));
    assert!(
        warnings
            .iter()
            .all(|w| w["code"] == "attachment_type_mismatch")
    );
}

#[test]
fn linked_oversize_is_terminal_and_exact_64_mib_accepted() {
    let exact: Vec<u8> = {
        let mut v = b"%PDF-1.7\n".to_vec();
        v.resize(64 * 1024 * 1024, b'Z');
        v
    };
    let over: Vec<u8> = {
        let mut v = b"%PDF-1.7\n".to_vec();
        v.resize(64 * 1024 * 1024 + 1, b'Y');
        v
    };
    let expected_exact = exact.clone();
    let compressed_over2 = gzip(&over);
    let server2 = Server::new(move |req| match req.path.as_str() {
        "/page" => Response::html(article_html(
            "Bounds",
            r#"<p><a href="/exact.pdf">exact</a> <a href="/chunked-over.pdf">chunk</a> <a href="/gzip-over.pdf">gzip</a> <a href="/lie-cl-over.pdf">lie</a></p>"#,
        )),
        "/exact.pdf" => file_response("application/pdf", exact.clone()),
        "/chunked-over.pdf" => {
            file_response("application/pdf", over.clone()).chunked(256 * 1024, Duration::ZERO)
        }
        "/gzip-over.pdf" => file_response("application/pdf", compressed_over2.clone())
            .with_header("Content-Encoding", "gzip")
            .chunked(512 * 1024, Duration::ZERO),
        "/lie-cl-over.pdf" => file_response("application/pdf", over.clone())
            .with_header("Content-Length", "128")
            .chunked(256 * 1024, Duration::ZERO),
        _ => Response::new(404),
    });
    let dir = TestDir::new("att-64mib-bounds");
    let dest = dir.join("out");
    // --retries 3 must still produce attempt count 1 for oversize (terminal).
    let run = run_json(
        &dir,
        &dest,
        &["--no-render", "--retries", "3", &server2.url("/page")],
        false,
    );
    assert_eq!(run.code(), 1, "partial: {}", run.stdout);
    assert_eq!(
        server2.count("/chunked-over.pdf"),
        1,
        "chunked oversize terminal attempt count 1"
    );
    assert_eq!(
        server2.count("/gzip-over.pdf"),
        1,
        "gzip oversize terminal attempt count 1"
    );
    assert_eq!(
        server2.count("/lie-cl-over.pdf"),
        1,
        "misleading CL chunked oversize terminal attempt count 1"
    );

    let bundle = bundle_path(&dest, &run.json());
    let (_, meta, _) = read_bundle(&bundle);
    let atts = meta["attachments"].as_array().unwrap();
    assert_eq!(atts.len(), 1, "{atts:#?}");
    assert_eq!(atts[0]["url"], server2.url("/exact.pdf"));
    assert_eq!(atts[0]["bytes"], (64 * 1024 * 1024) as u64);
    assert_eq!(atts[0]["sha256"], sha256_hex(&expected_exact));
    let warnings = meta["warnings"].as_array().unwrap();
    assert_eq!(warnings.len(), 3);
    for w in warnings {
        assert_eq!(w["code"], "attachment_too_large", "{w}");
    }
    // No leftover partial temp files in committed bundle or destination root.
    assert_no_staging_or_temp(&dest);
    for e in fs::read_dir(&bundle).unwrap() {
        let name = e.unwrap().file_name().to_string_lossy().into_owned();
        assert!(
            !name.contains(".part") && !name.starts_with(".attachment-"),
            "temp leftover {name}"
        );
    }
}

#[test]
fn linked_mid_body_retry_resets_file_hash_and_count_and_http_failures_warn() {
    let good = pdf_bytes("attempt-two-good-pdf-distinct");
    // Stateful flaky route via closure counter.
    let attempts = Arc::new(AtomicUsize::new(0));
    let attempts_c = Arc::clone(&attempts);
    let good_c = good.clone();
    let server2 = Server::new(move |req| match req.path.as_str() {
        "/page" => Response::html(article_html(
            "Retry",
            r#"<p><a href="/flaky.pdf">flaky</a> <a href="/status.pdf">status</a> <a href="/loop.pdf">loop</a> <a href="/ftp.pdf">ftp</a> <a href="/challenge.pdf">chal</a></p>"#,
        )),
        "/flaky.pdf" => {
            if attempts_c.fetch_add(1, Ordering::SeqCst) == 0 {
                Response::new(200)
                    .content_type("application/pdf")
                    .with_header("Content-Length", "500000")
                    .with_body(b"%PDF-1.7\npartial-attempt-one".to_vec())
            } else {
                file_response("application/pdf", good_c.clone())
            }
        }
        "/status.pdf" => Response::new(404).content_type("text/plain"),
        "/loop.pdf" => Response::redirect(302, "/loop.pdf"),
        "/ftp.pdf" => Response::redirect(302, "ftp://example.com/file.pdf"),
        "/challenge.pdf" => Response::new(200)
            .content_type("application/pdf")
            .with_header("cf-mitigated", "challenge"),
        _ => Response::new(404),
    });
    let dir = TestDir::new("att-retry-reset");
    let dest = dir.join("out");
    let run = run_json(
        &dir,
        &dest,
        &["--no-render", "--retries", "2", &server2.url("/page")],
        false,
    );
    assert_eq!(
        run.code(),
        1,
        "partial due to failing links: {}",
        run.stdout
    );
    assert_eq!(server2.count("/flaky.pdf"), 2, "flaky attempted twice");
    assert_eq!(server2.count("/status.pdf"), 1, "404 not retried");
    assert_eq!(server2.count("/challenge.pdf"), 1, "challenge not retried");

    let bundle = bundle_path(&dest, &run.json());
    let (_, meta, parsed) = read_bundle(&bundle);
    assert_eq!(meta["status"], "partial");
    let atts = meta["attachments"].as_array().unwrap();
    assert_eq!(atts.len(), 1, "{atts:#?}");
    assert_eq!(atts[0]["bytes"], good.len() as u64);
    assert_eq!(atts[0]["sha256"], sha256_hex(&good));
    assert_eq!(
        fs::read(bundle.join(atts[0]["path"].as_str().unwrap())).unwrap(),
        good,
        "only attempt 2 bytes saved"
    );

    // Retry-After too long on its own server (host cooldown of 60s applies only to that origin, zero extra wait).
    let ra_server = Server::new(|req| match req.path.as_str() {
        "/ra-page" => Response::html(article_html("RA", r#"<a href="/slow.pdf">slow</a>"#)),
        "/slow.pdf" => Response::new(503).with_header("Retry-After", "3600"),
        _ => Response::new(404),
    });
    let ra_start = std::time::Instant::now();
    let ra_run = run_json(
        &dir,
        &dir.join("ra-out"),
        &["--no-render", "--retries", "2", &ra_server.url("/ra-page")],
        false,
    );
    assert_eq!(ra_run.code(), 1);
    assert!(
        ra_start.elapsed() < Duration::from_secs(5),
        "Retry-After cap fails without sleeping: {:?}",
        ra_start.elapsed()
    );
    assert_eq!(
        ra_server.count("/slow.pdf"),
        1,
        "Retry-After over cap not retried"
    );
    let ra_meta = read_bundle(&bundle_path(&dir.join("ra-out"), &ra_run.json())).1;
    assert_eq!(ra_meta["warnings"][0]["code"], "attachment_download_failed");

    let warnings = meta["warnings"].as_array().unwrap();
    assert_eq!(warnings.len(), 4, "{warnings:#?}");
    for w in warnings {
        assert_eq!(w["code"], "attachment_download_failed", "{w}");
        assert_ne!(w["url"], serde_json::json!(server2.url("/flaky.pdf")));
    }
    let status_warning = warnings
        .iter()
        .find(|w| w["url"] == server2.url("/status.pdf"))
        .unwrap();
    assert!(
        status_warning["message"].as_str().unwrap().contains("404"),
        "{status_warning}"
    );
    assert!(parsed.body.contains(&server2.url("/status.pdf")));
    assert_no_staging_or_temp(&dest);
}

#[test]
fn schema4_foreign_preflight_collision_zero_requests_and_owned_schemas_1_to_4_replaced() {
    let pdf = pdf_bytes("rerun-replace");
    let server = Server::new(move |req| match req.path.as_str() {
        "/target" => Response::html(article_html("Replaced", r#"<a href="/doc.pdf">doc</a>"#)),
        "/doc.pdf" => file_response("application/pdf", pdf.clone()),
        _ => Response::new(404),
    });
    let dir = TestDir::new("schema4-collision-rerun");
    let url = server.url("/target");

    let dest = dir.join("out");
    // Discover bundle dir name deterministically from a fresh capture into a probe dest? Better:
    // use report from a successful initial run to learn `bundle` path, then overwrite its contents per scenario.
    let initial = run_json(&dir, &dest, &["--no-render", &url], false);
    assert_eq!(initial.code(), 0);
    let report0 = initial.json();
    let bundle_name = report0["entries"][0]["bundle"]
        .as_str()
        .unwrap()
        .to_string();
    let target = dest.join(&bundle_name);
    assert_eq!(report0["entries"][0]["status"], "complete");
    let initial_meta = read_bundle(&target).1;
    assert_eq!(initial_meta["schema_version"], 4);
    assert_eq!(
        initial_meta["attachments"].as_array().unwrap().len(),
        1,
        "default documents already active"
    );

    // 1. Make target foreign by removing `attachments` key from schema 4 metadata -> preflight collision, zero requests, untouched.
    server.clear_logs();
    let mut foreign = read_json(&target.join("metadata.json"));
    foreign.as_object_mut().unwrap().remove("attachments");
    fs::write(
        target.join("metadata.json"),
        serde_json::to_vec_pretty(&foreign).unwrap(),
    )
    .unwrap();
    let snapshot_before = snapshot_dir(&target);
    let col_run = run_json(&dir, &dest, &["--no-render", &url], false);
    assert_eq!(col_run.code(), 1);
    let col_report = col_run.json();
    assert_eq!(col_report["entries"][0]["status"], "failed");
    assert_eq!(col_report["entries"][0]["error"]["code"], "collision");
    assert_eq!(
        server.logs().len(),
        0,
        "preflight collision makes zero requests"
    );
    assert_eq!(
        snapshot_dir(&target),
        snapshot_before,
        "foreign target untouched"
    );

    // Also foreign via symlinked attachment file pointing inside bundle (schema 4).
    #[cfg(unix)]
    {
        use std::os::unix::fs::symlink;
        let mut m = foreign.clone();
        m["attachments"] = initial_meta["attachments"].clone();
        write_full_bundle(&target, &m, &[]);
        let att_rel = initial_meta["attachments"][0]["path"]
            .as_str()
            .unwrap()
            .to_string();
        fs::create_dir_all(target.join("attachments")).unwrap();
        fs::write(target.join("real.pdf"), b"%PDF").unwrap();
        symlink("../real.pdf", target.join(&att_rel)).unwrap();
        server.clear_logs();
        let run = run_json(&dir, &dest, &["--no-render", &url], false);
        assert_eq!(run.code(), 1);
        assert_eq!(run.json()["entries"][0]["error"]["code"], "collision");
        assert_eq!(
            server.logs().len(),
            0,
            "symlink foreign preflight makes zero requests"
        );
    }

    // 2. Valid owned schemas 1, 2, 3, 4 all replaced on rerun via crash-safe swap into schema 4.
    for (schema, raw, extra_files) in [
        (
            1u32,
            "raw.html",
            vec![("raw.html", b"<html>old</html>".as_slice())],
        ),
        (2, "raw.md", vec![("raw.md", b"# old".as_slice())]),
        (
            3,
            "raw.html",
            vec![("raw.html", b"<html>old3</html>".as_slice())],
        ),
        (
            4,
            "raw.html",
            vec![("raw.html", b"<html>old4</html>".as_slice())],
        ),
    ] {
        let mut m = serde_json::json!({
            "schema_version": schema,
            "status": "complete",
            "source_url": url,
            "artifacts": {"markdown": "index.md", "raw": raw},
            "extraction": {"mode": "main"},
            "assets": [],
            "warnings": []
        });
        if schema == 4 {
            m["attachments"] = serde_json::json!([]);
        }
        write_full_bundle(&target, &m, &extra_files);
        server.clear_logs();
        let run = run_json(&dir, &dest, &["--no-render", &url], false);
        assert_eq!(
            run.code(),
            0,
            "schema {schema} rerun failed: {}",
            run.stdout
        );
        let rep = run.json();
        assert_eq!(rep["entries"][0]["status"], "complete");
        assert_eq!(rep["entries"][0]["retained"], false);
        assert_eq!(rep["entries"][0]["bundle"], serde_json::json!(bundle_name));
        let (index_text, meta, _) = read_bundle(&target);
        assert_eq!(meta["schema_version"], 4);
        assert!(!index_text.contains("old"), "old content replaced");
        assert_eq!(meta["attachments"].as_array().unwrap().len(), 1);
        assert!(server.count("/target") >= 1);
        assert_no_staging_or_temp(&dest);
    }
}

fn snapshot_dir(dir: &std::path::Path) -> Vec<(String, Vec<u8>)> {
    let mut out = Vec::new();
    fn walk(base: &std::path::Path, cur: &std::path::Path, out: &mut Vec<(String, Vec<u8>)>) {
        let mut entries: Vec<_> = fs::read_dir(cur)
            .unwrap()
            .map(|e| e.unwrap().path())
            .collect();
        entries.sort();
        for p in entries {
            let rel = p.strip_prefix(base).unwrap().to_string_lossy().into_owned();
            if p.is_dir() {
                walk(base, &p, out);
            } else {
                out.push((rel, fs::read(&p).unwrap()));
            }
        }
    }
    walk(dir, dir, &mut out);
    out
}

fn write_full_bundle(
    target: &std::path::Path,
    metadata: &serde_json::Value,
    extra: &[(&str, &[u8])],
) {
    let _ = fs::remove_dir_all(target);
    fs::create_dir_all(target).unwrap();
    for (rel, bytes) in extra {
        let p = target.join(rel);
        fs::create_dir_all(p.parent().unwrap()).unwrap();
        fs::write(p, bytes).unwrap();
    }
    fs::write(target.join("index.md"), b"# Old Index\n").unwrap();
    if !extra.iter().any(|(r, _)| *r == "raw.html") {
        fs::write(target.join("raw.html"), b"<html>raw</html>").unwrap();
    }
    fs::write(
        target.join("metadata.json"),
        serde_json::to_vec_pretty(metadata).unwrap(),
    )
    .unwrap();
}

#[test]
fn unusable_extraction_and_failed_attachments_create_no_staging_or_empty_attachments_dir() {
    let server = Server::new(move |req| {
        match req.path.as_str() {
        "/unusable" => Response::html(r#"<html><head><title>Empty</title></head><body><p><a href="/unusable.pdf">!!!</a></p></body></html>"#.to_string()),
        "/partial" => Response::html(article_html("Partial", r#"<a href="/404.pdf">missing</a>"#)),
        "/unusable.pdf" => file_response("application/pdf", pdf_bytes("never")),
        "/404.pdf" => Response::new(404),
        _ => Response::new(404),
    }
    });
    let dir = TestDir::new("att-no-staging");
    let dest = dir.join("out");
    let run = run_json(
        &dir,
        &dest,
        &[
            "--no-render",
            &server.url("/unusable"),
            &server.url("/partial"),
        ],
        false,
    );
    assert_eq!(run.code(), 1);
    assert_eq!(
        run.json()["entries"][0]["error"]["code"],
        "no_usable_content",
        "fixture page must fail extraction: {}",
        run.stdout
    );
    assert_eq!(
        server.count("/unusable.pdf"),
        0,
        "unusable page downloads nothing"
    );
    let partial_entry = run.json()["entries"][1].clone();
    assert_eq!(partial_entry["status"], "partial");
    let partial_bundle = dest.join(partial_entry["bundle"].as_str().unwrap());
    assert!(
        !partial_bundle.join("attachments").exists(),
        "attachments/ omitted when no successes"
    );
    assert_no_staging_or_temp(&dest);
}

// ==================== Slice 4: File-only Seed bundles ====================

/// Bundle directory name matching `naming::bundle_name_for_url` for HTTP URLs.
fn bundle_dir_name(url_str: &str) -> String {
    let parsed = url::Url::parse(url_str).unwrap();
    let host = parsed.host_str().unwrap().to_ascii_lowercase();
    let host_with_port = match parsed.port() {
        Some(port) => format!("{host}:{port}"),
        None => host,
    };
    let sanitize =
        |raw: &str, allowed: &dyn Fn(char) -> bool, trim: &[char], max: usize, fallback: &str| {
            let mut out = String::new();
            let mut last_dash = false;
            for ch in raw.chars() {
                if allowed(ch) {
                    out.push(ch);
                    last_dash = false;
                } else if !last_dash {
                    out.push('-');
                    last_dash = true;
                }
            }
            let mut t = out.trim_matches(trim).to_string();
            if t.len() > max {
                t.truncate(max);
                while t.ends_with('-') {
                    t.pop();
                }
            }
            if t.is_empty() {
                fallback.to_string()
            } else {
                t
            }
        };
    let host_seg = sanitize(
        &host_with_port,
        &|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '.',
        &['.', '-'],
        64,
        "host",
    );
    let raw_seg = parsed
        .path()
        .split('/')
        .rfind(|s| !s.is_empty())
        .unwrap_or("");
    let slug_decoded = percent_encoding::percent_decode_str(raw_seg)
        .decode_utf8_lossy()
        .to_lowercase();
    let slug_seg = sanitize(
        &slug_decoded,
        &|c| c.is_ascii_alphanumeric(),
        &['-'],
        48,
        "index",
    );
    let mut clean_url = parsed.clone();
    clean_url.set_fragment(None);
    let norm = clean_url.as_str();
    format!(
        "{host_seg}-{slug_seg}-{}",
        &sha256_hex(norm.as_bytes())[..8]
    )
}

fn write_owned_page_fixture(
    dest: &std::path::Path,
    source_url: &str,
    warnings: usize,
) -> std::path::PathBuf {
    let name = bundle_dir_name(source_url);
    let target = dest.join(&name);
    let _ = fs::remove_dir_all(&target);
    fs::create_dir_all(&target).unwrap();
    fs::write(target.join("index.md"), b"# Prior\n").unwrap();
    fs::write(target.join("raw.html"), b"<html>prior</html>\n").unwrap();
    let warns: Vec<serde_json::Value> = (0..warnings)
        .map(|i| serde_json::json!({"code": "render_skipped", "message": format!("w{i}")}))
        .collect();
    let meta = serde_json::json!({
        "schema_version": 4,
        "tool_version": "0.2.3",
        "status": if warnings > 0 { "partial" } else { "complete" },
        "source_url": source_url,
        "final_url": source_url,
        "http_status": 200,
        "fetched_at": "2026-12-28T00:00:00Z",
        "fetch": {"mode": "http", "browser": null, "render_reason": null},
        "extraction": {"mode": "main", "title": null, "byline": null, "site_name": null, "published_at": null},
        "artifacts": {"markdown": "index.md", "raw": "raw.html"},
        "assets": [],
        "attachments": [],
        "discovered": [],
        "warnings": warns
    });
    fs::write(
        target.join("metadata.json"),
        serde_json::to_vec_pretty(&meta).unwrap(),
    )
    .unwrap();
    target
}

fn assert_tree_unchanged(before: &[(String, Vec<u8>)], dir: &std::path::Path) {
    assert_eq!(snapshot_dir(dir), before, "directory changed");
}

#[test]
fn excluded_seed_preflight_fails_unsupported_media_type_with_report_v3_and_zero_requests() {
    let server = Server::new(|_| Response::html(article_html("Never", "")));
    let dir = TestDir::new("excluded-seeds");
    let excluded_paths = [
        "/files/setup.exe",
        "/files/pack.deb",
        "/files/disk.dmg",
        "/files/run.sh",
        "/files/run.bat",
        "/files/run.ps1",
        "/files/lib.jar",
        "/files/lib.so",
        "/files/image.iso",
        "/files/UPPER.EXE",
        "/files/encoded%2Eexe",
        "/files/QUERY.exe?download=1",
        "/files/FRAG.deb#top",
    ];
    let urls: Vec<String> = excluded_paths.iter().map(|p| server.url(p)).collect();
    let url_refs: Vec<&str> = urls.iter().map(String::as_str).collect();
    let mut args = vec!["--no-render"];
    args.extend_from_slice(&url_refs);
    // Even with --render and empty browser cache, preflight fails without browser launch.
    #[cfg(feature = "browser")]
    {
        let dest_render = dir.join("render-dest");
        let run_render = run_json(
            &dir,
            &dest_render,
            &["--render", &server.url("/under-render.exe")],
            true,
        );
        assert_eq!(run_render.code(), 1, "exit 1 not 2: {}", run_render.stdout);
        assert_eq!(
            run_render.stderr, "",
            "no run-level error on stderr: {}",
            run_render.stderr
        );
        let rep_r = run_render.json();
        assert_eq!(rep_r["schema_version"], 3);
        assert_eq!(rep_r["entries"][0]["status"], "failed");
        assert_eq!(
            rep_r["entries"][0]["error"]["code"],
            "unsupported_media_type"
        );
        assert_eq!(rep_r["entries"][0]["final_url"], serde_json::Value::Null);
        assert_eq!(rep_r["entries"][0]["bundle"], serde_json::Value::Null);
        assert_eq!(rep_r["entries"][0]["retained"], false);
        assert_eq!(rep_r["entries"][0]["depth"], 0);
        assert_eq!(
            rep_r["entries"][0]["discovered_from"],
            serde_json::Value::Null
        );
    }

    let dest = dir.join("batch-dest");
    let run = run_json(&dir, &dest, &args, false);
    assert_eq!(run.code(), 1, "{}", run.stdout);
    assert!(run.stderr.is_empty());
    let report = run.json();
    assert_eq!(report["schema_version"], 3, "capture report stays schema 3");
    assert_eq!(report["entries"].as_array().unwrap().len(), urls.len());
    for (i, u) in urls.iter().enumerate() {
        let e = &report["entries"][i];
        assert_eq!(e["source_url"], u.as_str());
        assert_eq!(e["status"], "failed");
        assert_eq!(e["error"]["code"], "unsupported_media_type", "{u}");
        assert_eq!(e["final_url"], serde_json::Value::Null);
        assert_eq!(e["bundle"], serde_json::Value::Null);
        assert_eq!(e["retained"], false);
        assert_eq!(e["depth"], 0);
        assert_eq!(e["discovered_from"], serde_json::Value::Null);
    }
    assert_eq!(
        server.logs().len(),
        0,
        "zero HTTP requests for excluded Seed URLs"
    );
    assert_eq!(
        fs::read_dir(&dest)
            .unwrap()
            .filter_map(Result::ok)
            .filter(|e| e.path().is_dir())
            .count(),
        0,
        "no bundle or staging dirs created (only lock file)"
    );

    // Retained prior owned bundle case: prior owned bundle untouched, retained true, warning count from prior.
    let dest_ret = dir.join("retained");
    let prior_url = server.url("/files/prior.exe");
    let prior_dir = write_owned_page_fixture(&dest_ret, &prior_url, 2);
    let before = snapshot_dir(&prior_dir);
    let ret_run = run_json(&dir, &dest_ret, &["--no-render", &prior_url], false);
    assert_eq!(ret_run.code(), 1);
    let ret_e = &ret_run.json()["entries"][0];
    assert_eq!(ret_e["status"], "failed");
    assert_eq!(ret_e["retained"], true);
    assert_eq!(ret_e["error"]["code"], "unsupported_media_type");
    assert_eq!(
        ret_e["bundle"],
        prior_dir.file_name().unwrap().to_string_lossy().to_string()
    );
    assert_eq!(ret_e["warnings"], 2);
    assert_eq!(ret_e["final_url"], serde_json::Value::Null);
    assert_tree_unchanged(&before, &prior_dir);

    // Foreign target collision wins over excluded Seed extension; zero requests and untouched.
    let dest_col = dir.join("collision-priority");
    let col_url = server.url("/files/collide.exe");
    let col_name = bundle_dir_name(&col_url);
    let col_dir = dest_col.join(&col_name);
    fs::create_dir_all(&col_dir).unwrap();
    fs::write(col_dir.join("user-data.txt"), b"precious user file").unwrap();
    let col_before = snapshot_dir(&col_dir);
    let col_run = run_json(&dir, &dest_col, &["--no-render", &col_url], false);
    assert_eq!(col_run.code(), 1);
    assert_eq!(
        col_run.json()["entries"][0]["error"]["code"],
        "collision",
        "collision wins over excluded extension"
    );
    assert_eq!(col_run.json()["entries"][0]["retained"], false);
    assert_eq!(server.logs().len(), 0);
    assert_tree_unchanged(&col_before, &col_dir);
}

#[test]
fn seed_http_routing_page_accept_spacing_bounds_and_extensionless_non_html() {
    let accepts = Arc::new(Mutex::new(Vec::new()));
    let accepts_c = Arc::clone(&accepts);
    let pdf_12m = {
        let mut v = b"%PDF-1.7\n12MiB".to_vec();
        v.resize(12 * 1024 * 1024, b'q');
        v
    };
    let pdf_12m_c = pdf_12m.clone();
    let server = Server::new(move |req| {
        if req.path.starts_with("/seed-")
            || req.path == "/dl"
            || req.path == "/large.html"
            || req.path == "/dl.json"
        {
            accepts_c.lock().unwrap().push((
                req.path.clone(),
                req.header("accept").unwrap_or("").to_string(),
                req.header("user-agent").unwrap_or("").to_string(),
            ));
        }
        match req.path.as_str() {
            "/seed-a.html" => Response::html(article_html("Seed A", "")),
            "/seed-b.html" => Response::html(article_html("Seed B", "")),
            "/seed-serves-html-as-pdf.pdf" => {
                Response::html(article_html("HTML From Pdf Seed", ""))
            }
            "/large.html" => Response::html(format!(
                "<html><body>{}</body></html>",
                "x".repeat(8 * 1024 * 1024)
            )),
            "/dl" => file_response("", b"raw bytes with no content type".to_vec()),
            "/dl.json" => file_response("application/json", b"{\"ok\":true}".to_vec()),
            "/seed-pdf-12m.pdf" => file_response("application/pdf", pdf_12m_c.clone()),
            _ => Response::new(404),
        }
    });
    let dir = TestDir::new("seed-http-routing");

    // Auto mode (non-shell HTML stays HTTP; non-page goes straight file-only) with --delay 1s.
    let dest = dir.join("auto");
    let run = run_cli(
        &[
            "--dir",
            dest.to_str().unwrap(),
            "--json",
            "--delay",
            "1s",
            "--no-render",
            &server.url("/seed-a.html"),
            &server.url("/seed-b.html"),
        ],
        dir.path(),
    );
    assert_eq!(run.code(), 0, "{}", run.stdout);
    let logs = server.logs();
    let sa = logs.iter().find(|l| l.path == "/seed-a.html").unwrap();
    let sb = logs.iter().find(|l| l.path == "/seed-b.html").unwrap();
    let gap = sb.started.duration_since(sa.finished.unwrap());
    assert!(
        gap >= Duration::from_millis(900),
        "initial Seed HTTP requests spaced as Page kind: {gap:?}"
    );

    // Check PAGE_ACCEPT on Auto seeds via Auto default render mode (not --no-render): server records.
    let dest_auto = dir.join("auto-default");
    let run_auto2 = run_cli(
        &[
            "--dir",
            dest_auto.to_str().unwrap(),
            "--json",
            "--delay",
            "0",
            "--timeout",
            "10s",
            &server.url("/seed-pdf-12m.pdf"),
        ],
        dir.path(),
    );
    // In Auto default mode on loopback 12 MiB PDF over plain HTTP non-HTML -> file-only (no browser).
    assert_eq!(
        run_auto2.code(),
        0,
        "Auto mode 12 MiB PDF: {}",
        run_auto2.stdout
    );

    // PAGE_ACCEPT and headers recorded on initial Seed HTTP requests:
    let dest_pa = dir.join("page-accept");
    let run_pa = run_json(
        &dir,
        &dest_pa,
        &["--no-render", &server.url("/seed-a.html")],
        false,
    );
    assert_eq!(run_pa.code(), 0, "{}", run_pa.stdout);
    {
        let acc = accepts.lock().unwrap();
        assert!(
            acc.iter().any(|(p, _, _)| p == "/seed-pdf-12m.pdf"),
            "Auto initial Seed request recorded: {acc:?}"
        );
        assert!(
            acc.iter().all(|(_, a, ua)| a
                == "text/markdown, text/html;q=0.9, application/xhtml+xml;q=0.9"
                && !ua.is_empty()),
            "initial Seed requests send PAGE_ACCEPT and UA in Auto and --no-render: {acc:?}"
        );
    }

    // HTML Seed serving HTML at `.pdf` URL path takes page path (raw.html, extraction mode).
    let html_pdf_dest = dir.join("html-at-pdf-url");
    let run_hp = run_json(
        &dir,
        &html_pdf_dest,
        &["--no-render", &server.url("/seed-serves-html-as-pdf.pdf")],
        false,
    );
    assert_eq!(run_hp.code(), 0, "{}", run_hp.stdout);
    let hp_bundle = bundle_path(&html_pdf_dest, &run_hp.json());
    assert!(hp_bundle.join("raw.html").is_file());
    assert!(!hp_bundle.join("raw.pdf").exists());
    assert_eq!(
        read_json(&hp_bundle.join("metadata.json"))["extraction"]["mode"],
        "main"
    );

    // 12 MiB PDF Seed -> 64 MiB bound allows it -> file-only raw.pdf.
    let pdf_dest = dir.join("pdf12");
    let run_pdf = run_json(
        &dir,
        &pdf_dest,
        &["--no-render", &server.url("/seed-pdf-12m.pdf")],
        false,
    );
    assert_eq!(run_pdf.code(), 0);
    let pdf_bundle = bundle_path(&pdf_dest, &run_pdf.json());
    assert_eq!(fs::read(pdf_bundle.join("raw.pdf")).unwrap(), pdf_12m);

    // HTML > 8 MiB still fails body_too_large (not attachment_too_large).
    let big_dest = dir.join("big-html");
    let run_big = run_json(
        &dir,
        &big_dest,
        &["--no-render", &server.url("/large.html")],
        false,
    );
    assert_eq!(run_big.code(), 1);
    assert_eq!(
        run_big.json()["entries"][0]["error"]["code"],
        "body_too_large"
    );

    // Extensionless Seed with missing Content-Type non-HTML body -> raw.bin file-only.
    let dl_dest = dir.join("dl-extless");
    let run_dl = run_json(&dir, &dl_dest, &["--no-render", &server.url("/dl")], false);
    assert_eq!(run_dl.code(), 0, "{}", run_dl.stdout);
    let dl_bundle = bundle_path(&dl_dest, &run_dl.json());
    assert!(
        dl_bundle.join("raw.bin").is_file(),
        "missing CT non-HTML Seed -> raw.bin"
    );
    assert_eq!(
        fs::read(dl_bundle.join("raw.bin")).unwrap(),
        b"raw bytes with no content type"
    );
    assert_eq!(
        read_json(&dl_bundle.join("metadata.json"))["artifacts"]["raw"],
        "raw.bin"
    );

    // Discovered extensionless URL serving PDF fails unsupported_media_type, consumes budget, no file-only bundle.
    let page_linking = Server::new(move |req| match req.path.as_str() {
        "/" => Response::html(article_html("Root", r#"<a href="/dl">dl</a>"#)),
        "/dl" => file_response("application/pdf", pdf_bytes("discovered-pdf")),
        _ => Response::new(404),
    });
    let disc_dest = dir.join("disc-nonhtml");
    let run_disc = run_json(
        &dir,
        &disc_dest,
        &[
            "--no-render",
            "--depth",
            "1",
            "--max-pages",
            "1",
            &page_linking.url("/"),
        ],
        false,
    );
    assert_eq!(
        run_disc.code(),
        0,
        "discovered failure leaves seed exit 0: {}",
        run_disc.stdout
    );
    let disc_rep = run_disc.json();
    assert_eq!(disc_rep["entries"][1]["status"], "failed");
    assert_eq!(disc_rep["entries"][1]["depth"], 1);
    assert_eq!(
        disc_rep["entries"][1]["error"]["code"],
        "unsupported_media_type"
    );
    assert_eq!(disc_rep["entries"][1]["bundle"], serde_json::Value::Null);
    assert_eq!(
        disc_rep["links_not_followed"],
        serde_json::json!({"robots": 0, "budget": 0})
    );
    assert_eq!(
        page_linking.count("/dl"),
        1,
        "one budgeted attempt on /dl, no extra refetch"
    );
}

#[test]
fn file_only_seed_raw_extension_uses_final_redirect_url() {
    let gzip = [b"\x1F\x8B".as_slice(), b"redirected-gzip-payload"].concat();
    let gzip_for_handler = gzip.clone();
    let server = Server::new(move |req| match req.path.as_str() {
        "/start" => Response::redirect(302, "/files/archive.tar.gz"),
        "/files/archive.tar.gz" => {
            file_response("application/octet-stream", gzip_for_handler.clone())
        }
        _ => Response::new(404),
    });
    let dir = TestDir::new("file-only-redirect-ext");
    let dest = dir.join("dest");
    let run = run_json(&dir, &dest, &["--no-render", &server.url("/start")], false);
    assert_eq!(run.code(), 0, "{}", run.stdout);
    let report = run.json();
    assert_eq!(report["entries"][0]["status"], "complete", "{report}");
    let bundle = bundle_path(&dest, &report);
    assert_eq!(fs::read(bundle.join("raw.tar.gz")).unwrap(), gzip);
    assert!(!bundle.join("raw.bin").exists());
    let meta = read_json(&bundle.join("metadata.json"));
    assert_eq!(meta["artifacts"]["raw"], "raw.tar.gz");
    assert_eq!(meta["final_url"], server.url("/files/archive.tar.gz"));
}

#[test]
fn file_only_bundle_exact_layout_frontmatter_and_metadata_shape() {
    let pdf = pdf_bytes("file-only-shape");
    let server = Server::new(move |req| match req.path.as_str() {
        "/files/spec.pdf" => file_response("application/pdf", pdf.clone()),
        "/view.php" => file_response("application/pdf", pdf.clone()),
        "/archive.tar.gz" => file_response(
            "application/octet-stream",
            [b"\x1F\x8B".as_slice(), b"gzip-payload"].concat(),
        ),
        "/unknown" => file_response(
            "application/x-mystery",
            b"\x00\x01binary\xFF payload".to_vec(),
        ),
        "/data" => file_response("application/json; charset=utf-8", b"{\"a\": 1}".to_vec()),
        _ => Response::new(404),
    });
    let dir = TestDir::new("file-only-shape");
    let cases = [
        ("/files/spec.pdf", "raw.pdf"),
        ("/view.php", "raw.pdf"),
        ("/archive.tar.gz", "raw.tar.gz"),
        ("/unknown", "raw.bin"),
        ("/data", "raw.json"),
    ];
    for (path, raw_name) in cases {
        let dest = dir.join(path.trim_start_matches('/'));
        let url = server.url(path);
        let run = run_json(&dir, &dest, &["--no-render", &url], false);
        assert_eq!(run.code(), 0, "{path}: {}", run.stdout);
        let report = run.json();
        assert_eq!(report["schema_version"], 3);
        assert_eq!(report["entries"][0]["status"], "complete");
        assert_eq!(report["entries"][0]["final_url"], server.url(path));
        let bundle = bundle_path(&dest, &report);
        let mut names: Vec<String> = fs::read_dir(&bundle)
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        names.sort();
        assert_eq!(
            names,
            vec!["index.md", "metadata.json", raw_name],
            "bundle contains only 3 files for {path}"
        );

        let index_text = fs::read_to_string(bundle.join("index.md")).unwrap();
        let parsed = parse_index_md(&index_text);
        assert_eq!(
            parsed.frontmatter_order,
            vec!["source_url", "final_url", "fetched_at", "fetch_mode"],
            "frontmatter has exactly the 4 keys in order"
        );
        assert_eq!(parsed.frontmatter["source_url"], url);
        assert_eq!(parsed.frontmatter["final_url"], server.url(path));
        assert_eq!(parsed.frontmatter["fetch_mode"], "http");
        assert!(!parsed.frontmatter.contains_key("title"));
        assert!(parsed.discovered.is_empty());
        assert_eq!(
            parsed.body.trim(),
            format!("[{raw_name}]({raw_name})"),
            "body exact link: {index_text}"
        );
        assert!(
            index_text.ends_with(&format!("---\n\n[{raw_name}]({raw_name})\n")),
            "frontmatter + stub body: {index_text}"
        );

        let meta = read_json(&bundle.join("metadata.json"));
        let mut keys: Vec<String> = meta.as_object().unwrap().keys().cloned().collect();
        keys.sort();
        assert_eq!(
            keys,
            vec![
                "artifacts",
                "assets",
                "attachments",
                "discovered",
                "extraction",
                "fetch",
                "fetched_at",
                "final_url",
                "http_status",
                "schema_version",
                "source_url",
                "status",
                "tool_version",
                "warnings"
            ],
            "metadata exact field set"
        );
        assert_eq!(meta["schema_version"], 4);
        assert_eq!(meta["status"], "complete");
        assert_eq!(meta["source_url"], url);
        assert_eq!(meta["final_url"], server.url(path));
        assert_eq!(meta["http_status"], 200);
        assert_eq!(
            meta["fetch"],
            serde_json::json!({"mode": "http", "browser": null, "render_reason": null})
        );
        assert_eq!(
            meta["extraction"],
            serde_json::json!({
                "mode": "source_document", "title": null, "byline": null, "site_name": null, "published_at": null
            })
        );
        assert_eq!(
            meta["artifacts"],
            serde_json::json!({"markdown": "index.md", "raw": raw_name})
        );
        assert_eq!(meta["assets"], serde_json::json!([]));
        assert_eq!(meta["attachments"], serde_json::json!([]));
        assert_eq!(meta["discovered"], serde_json::json!([]));
        assert_eq!(meta["warnings"], serde_json::json!([]));
        assert!(!fs::read(bundle.join(raw_name)).unwrap().is_empty());
        // Ownership recognizes file-only bundle for clean rerun replacement.
        let rerun = run_json(&dir, &dest, &["--no-render", &url], false);
        assert_eq!(
            rerun.code(),
            0,
            "owned file-only rerun succeeds: {}",
            rerun.stdout
        );
        assert_no_staging_or_temp(&dest);
    }
}

#[test]
fn seed_validation_html_exec_mz_ar_svg_and_retention_codes() {
    let pdf = pdf_bytes("seed-valid");
    let mut pe = vec![0u8; 0x84];
    pe[0] = b'M';
    pe[1] = b'Z';
    pe[0x3c..0x40].copy_from_slice(&0x80u32.to_le_bytes());
    pe[0x80..0x84].copy_from_slice(b"PE\0\0");
    let deb = {
        let mut v = b"!<arch>\n".to_vec();
        v.extend_from_slice(b"debian-binary   ");
        v.extend_from_slice(&[0u8; 44]);
        v
    };
    let plain_ar = {
        let mut v = b"!<arch>\n".to_vec();
        v.extend_from_slice(b"libfoo.o        ");
        v.extend_from_slice(&[0u8; 44]);
        v
    };
    let apk = stored_zip(&[("AndroidManifest.xml", b"<manifest/>")]);
    let apk_zip_url_body = apk.clone();
    let apk_zip_for_handler = apk.clone();
    let server = Server::new(move |req| match req.path.as_str() {
        "/empty.pdf" => file_response("application/pdf", Vec::new()),
        "/html-pdf.pdf" => file_response(
            "application/pdf",
            b"<!DOCTYPE html><html>hi</html>".to_vec(),
        ),
        "/exe-mime.pdf" => file_response("application/x-msdownload", pdf.clone()),
        "/pe-dl" => file_response("application/octet-stream", pe.clone()),
        "/mz-dl" => file_response(
            "application/octet-stream",
            b"MZ printable text body only".to_vec(),
        ),
        "/deb-dl" => file_response("application/octet-stream", deb.clone()),
        "/ar-dl" => file_response("application/octet-stream", plain_ar.clone()),
        "/apk-dl" => file_response("application/octet-stream", apk.clone()),
        "/pkg.zip" => file_response("application/zip", apk_zip_for_handler.clone()),
        "/print.txt" => file_response("text/plain", b"%PDF- in printable text".to_vec()),
        "/nul.txt" => file_response("text/plain", b"line\x00byte".to_vec()),
        "/ok.svg" => file_response("image/svg+xml", b"<?xml version=\"1.0\"?><svg/>".to_vec()),
        "/html.svg" => file_response(
            "image/svg+xml",
            b"<html><body>not svg</body></html>".to_vec(),
        ),
        "/pdfsvg.svg" => file_response("image/svg+xml", pdf_bytes("svg-mismatch")),
        "/redir-pdf" => Response::redirect(302, "/run.bat"),
        "/run.bat" => file_response("text/plain", b"echo script\n".to_vec()),
        "/bad.csv" => file_response("text/csv", b"a\x00b".to_vec()),
        "/macro.docx" => file_response(
            "application/vnd.openxmlformats-officedocument.wordprocessingml.document",
            docx_bytes(true),
        ),
        _ => Response::new(404),
    });
    let dir = TestDir::new("seed-validation-codes");

    let failures = [
        ("/empty.pdf", "attachment_type_mismatch"),
        ("/html-pdf.pdf", "unsupported_media_type"),
        ("/exe-mime.pdf", "unsupported_media_type"),
        ("/pe-dl", "unsupported_media_type"),
        ("/deb-dl", "unsupported_media_type"),
        ("/apk-dl", "unsupported_media_type"),
        ("/nul.txt", "attachment_type_mismatch"),
        ("/html.svg", "unsupported_media_type"),
        ("/pdfsvg.svg", "attachment_type_mismatch"),
        ("/redir-pdf", "unsupported_media_type"),
        ("/bad.csv", "attachment_type_mismatch"),
        ("/macro.docx", "attachment_type_mismatch"),
    ];
    for (path, expected_code) in failures {
        let dest = dir.join(path.trim_start_matches('/'));
        let run = run_json(
            &dir,
            &dest,
            &["--no-render", "--retries", "0", &server.url(path)],
            false,
        );
        assert_eq!(run.code(), 1, "{path} should fail: {}", run.stdout);
        let rep = run.json();
        assert_eq!(rep["schema_version"], 3);
        let e = &rep["entries"][0];
        assert_eq!(e["status"], "failed", "{path}: {e}");
        assert_eq!(e["error"]["code"], expected_code, "{path}: {e}");
        assert_ne!(
            e["error"]["code"], "attachment_download_failed",
            "Seed never uses attachment_download_failed"
        );
        assert_eq!(
            e["bundle"],
            serde_json::Value::Null,
            "fresh failure leaves no bundle"
        );
        assert!(
            !dir.join(path.trim_start_matches('/'))
                .join("raw.bin")
                .exists()
        );
        assert_no_staging_or_temp(&dest);
    }

    // Pass cases on bin/raw text/svg and plain zip containing AndroidManifest.
    let passes = [
        (
            "/mz-dl",
            "raw.bin",
            b"MZ printable text body only".as_slice(),
        ),
        ("/ar-dl", "raw.bin", b"!<arch>\nlibfoo.o"),
        ("/print.txt", "raw.txt", b"%PDF- in printable text"),
        ("/ok.svg", "raw.svg", b"<?xml version=\"1.0\"?><svg/>"),
        ("/pkg.zip", "raw.zip", &apk_zip_url_body[..]),
    ];
    for (path, raw_name, expected_prefix) in passes {
        let dest = dir.join(&format!("pass-{}", path.trim_start_matches('/')));
        let run = run_json(&dir, &dest, &["--no-render", &server.url(path)], false);
        assert_eq!(run.code(), 0, "{path} should pass: {}", run.stdout);
        let bundle = bundle_path(&dest, &run.json());
        let saved = fs::read(bundle.join(raw_name)).unwrap();
        if path == "/ar-dl" {
            assert!(saved.starts_with(b"!<arch>\nlibfoo.o"), "{saved:?}");
        } else {
            assert_eq!(saved, expected_prefix, "{path} saved bytes");
        }
    }

    // Retention: prior owned bundle retained byte-identical on file-only validation failure.
    let ret_dest = dir.join("retained-seed-file");
    // Serve good then bad at the same URL via counter.
    let toggle = Arc::new(AtomicUsize::new(0));
    let toggle_c = Arc::clone(&toggle);
    let stateful = Server::new(move |req| {
        if req.path == "/state.txt" {
            if toggle_c.load(Ordering::SeqCst) == 0 {
                file_response("text/plain", b"good prior text\n".to_vec())
            } else {
                file_response("text/plain", b"bad\0binary\n".to_vec())
            }
        } else {
            Response::new(404)
        }
    });
    let run1 = run_json(
        &dir,
        &ret_dest,
        &["--no-render", &stateful.url("/state.txt")],
        false,
    );
    assert_eq!(run1.code(), 0);
    let bpath = bundle_path(&ret_dest, &run1.json());
    let before = snapshot_dir(&bpath);
    toggle.store(1, Ordering::SeqCst);
    let run2 = run_json(
        &dir,
        &ret_dest,
        &["--no-render", &stateful.url("/state.txt")],
        false,
    );
    assert_eq!(run2.code(), 1);
    let e2 = &run2.json()["entries"][0];
    assert_eq!(e2["status"], "failed");
    assert_eq!(e2["retained"], true);
    assert_eq!(e2["error"]["code"], "attachment_type_mismatch");
    assert_tree_unchanged(&before, &bpath);
}

#[test]
fn seed_http_failure_codes_never_attachment_download_failed_and_oversize_terminal() {
    let server = Server::new(|req| match req.path.as_str() {
        "/drop.pdf" => Response::drop_connection(),
        "/404.pdf" => Response::new(404)
            .content_type("text/html")
            .with_body(b"<html><title>Not found</title></html>".to_vec()),
        "/chal.pdf" => Response::new(403)
            .content_type("text/html")
            .with_header("cf-mitigated", "challenge")
            .with_body(b"x".to_vec()),
        "/ra.pdf" => Response::new(503).with_header("Retry-After", "3600"),
        "/loop" => Response::redirect(302, "/loop"),
        "/ftp-redirect.pdf" => Response::redirect(302, "ftp://example.com/x.pdf"),
        "/cred-redirect.pdf" => Response::redirect(302, "https://user:pw@127.0.0.1/x.pdf"),
        _ => Response::new(404),
    });
    let dir = TestDir::new("seed-http-codes");
    let cases = [
        ("/drop.pdf", "http_request_failed"),
        ("/404.pdf", "http_status"),
        ("/chal.pdf", "bot_challenge"),
        ("/ra.pdf", "retry_after_too_long"),
        ("/loop", "too_many_redirects"),
        ("/ftp-redirect.pdf", "non_http_url"),
        ("/cred-redirect.pdf", "credentials_in_url"),
    ];
    for (path, expected) in cases {
        let dest = dir.join(path.trim_start_matches('/'));
        let run = run_json(
            &dir,
            &dest,
            &["--no-render", "--retries", "1", &server.url(path)],
            false,
        );
        assert_eq!(run.code(), 1, "{path}");
        let rep = run.json();
        let e = &rep["entries"][0];
        assert_eq!(e["status"], "failed");
        assert_eq!(e["error"]["code"], expected, "{path}: {e}");
        assert!(
            !e.to_string().contains("attachment_download_failed"),
            "no attachment_download_failed in entry"
        );
        assert_eq!(e["bundle"], serde_json::Value::Null);
    }

    // Non-page oversize on Seed is attachment_too_large, terminal (attempts == 1).
    let over = {
        let mut v = b"%PDF-1.7\n".to_vec();
        v.resize(64 * 1024 * 1024 + 1, b'o');
        v
    };
    let oversize_server = Server::new(move |req| match req.path.as_str() {
        "/over.pdf" => {
            file_response("application/pdf", over.clone()).chunked(512 * 1024, Duration::ZERO)
        }
        _ => Response::new(404),
    });
    let odest = dir.join("over");
    let orun = run_json(
        &dir,
        &odest,
        &[
            "--no-render",
            "--retries",
            "3",
            &oversize_server.url("/over.pdf"),
        ],
        false,
    );
    assert_eq!(orun.code(), 1);
    assert_eq!(
        orun.json()["entries"][0]["error"]["code"],
        "attachment_too_large"
    );
    assert_eq!(
        oversize_server.count("/over.pdf"),
        1,
        "oversize Seed never retried"
    );
}

#[test]
fn file_only_seeds_in_link_following_isolated_scope_and_own_attachment_copy() {
    let pdf = pdf_bytes("c22-file-only");
    // Server handles both 127.0.0.1 and localhost; file-only /dl redirects to `localhost` final URL to test scope host.
    let server = Server::new(move |req| match req.path.as_str() {
        "/dl" => {
            let port = req.header("host").unwrap().rsplit(':').next().unwrap();
            Response::redirect(302, &format!("http://localhost:{port}/files/blob"))
        }
        "/files/blob" => file_response("application/pdf", pdf.clone()),
        "/manual.pdf" => file_response("application/pdf", pdf.clone()),
        "/html" => {
            let port = req.header("host").unwrap().rsplit(':').next().unwrap();
            Response::html(article_html(
                "Links Seed Files",
                &format!(
                    r#"<a href="/dl">dl</a> <a href="/manual.pdf">manual</a> <a href="http://localhost:{port}/files/blob">final blob</a> <a href="http://localhost:{port}/extra-page">extra</a>"#
                ),
            ))
        }
        "/extra-page" => Response::html(article_html("Extra Page", "")),
        "/robots.txt" => Response::new(200)
            .content_type("text/plain")
            .with_body(b"User-agent: *\nAllow: /\n".to_vec()),
        _ => Response::new(404),
    });
    let dir = TestDir::new("c22-file-only-follow");
    let dest = dir.join("out");
    let dl_url = server.url("/dl");
    let manual_url = server.url("/manual.pdf");
    let html_url = server.url("/html");
    let run = run_json(
        &dir,
        &dest,
        &[
            "--no-render",
            "--depth",
            "1",
            "--scope",
            "host",
            "--max-pages",
            "10",
            &dl_url,
            &manual_url,
            &html_url,
        ],
        false,
    );
    assert_eq!(run.code(), 0, "stdout {} stderr {}", run.stdout, run.stderr);
    let report = run.json();
    let entries = report["entries"].as_array().unwrap();
    assert_eq!(
        entries.len(),
        4,
        "3 seeds + /extra-page discovered via scope host of /files/blob: {report}"
    );

    for e in &entries[0..2] {
        assert_eq!(e["depth"], 0);
        assert_eq!(e["discovered_from"], serde_json::Value::Null);
        assert_eq!(e["status"], "complete", "{e}");
        assert_eq!(e["retained"], false);
        let b = dest.join(e["bundle"].as_str().unwrap());
        assert!(b.join("raw.pdf").is_file());
    }
    assert_eq!(entries[2]["status"], "complete");
    assert_eq!(
        entries[3]["depth"], 1,
        "extra-page on final redirect host followed via scope"
    );
    assert!(
        entries[3]["source_url"]
            .as_str()
            .unwrap()
            .contains("localhost:"),
        "{}",
        entries[3]
    );
    assert_eq!(
        report["links_not_followed"],
        serde_json::json!({"robots": 0, "budget": 0})
    );

    // Zero page follow-up requests to redirect final URL beyond its one Seed redirect fetch.
    assert_eq!(
        server.count("/files/blob"),
        1,
        "/files/blob fetched once by Seed /dl redirect only"
    );
    assert_eq!(
        server.count("/dl"),
        1,
        "/dl fetched once by Seed (extensionless not attachment candidate)"
    );

    // Page linking /manual.pdf downloads its own attachment copy (count 2 total: 1 seed + 1 attachment).
    assert_eq!(
        server.count("/manual.pdf"),
        2,
        "page downloads own attachment copy of file-only Seed URL"
    );

    // File-only bundles never appear in any page's discovered list or frontmatter, and no page follow-up discovered entries point to them.
    let file_only_bundles: Vec<&str> = entries[0..2]
        .iter()
        .map(|e| e["bundle"].as_str().unwrap())
        .collect();
    for e in entries {
        let b = dest.join(e["bundle"].as_str().unwrap());
        let (_, meta, parsed) = read_bundle(&b);
        assert!(
            meta["discovered"].as_array().unwrap().iter().all(|d| {
                let url = d["url"].as_str().unwrap_or("");
                let bundle_name = d["bundle"].as_str().unwrap_or("");
                url != dl_url && url != manual_url && !file_only_bundles.contains(&bundle_name)
            }),
            "discovered list must not name file-only bundles: {meta}"
        );
        assert!(parsed.discovered.iter().all(|d| {
            d.get("url").map(String::as_str) != Some(dl_url.as_str())
                && d.get("url").map(String::as_str) != Some(manual_url.as_str())
        }));
    }

    // File-only commit at run end (page bundle's discovered list did not include them) and zero staging leftovers.
    assert_no_staging_or_temp(&dest);
}

#[test]
fn page_and_file_only_same_url_replace_each_other_cleanly_via_swap() {
    let mode = Arc::new(AtomicUsize::new(0));
    let mode_c = Arc::clone(&mode);
    let pdf = pdf_bytes("swapped-pdf");
    let pdf_c = pdf.clone();
    let server = Server::new(move |req| match req.path.as_str() {
        "/switch" => match mode_c.load(Ordering::SeqCst) {
            0 => Response::html(article_html(
                "Page Mode",
                r#"<a href="/extra.pdf">extra</a>"#,
            )),
            _ => file_response("application/pdf", pdf_c.clone()),
        },
        "/extra.pdf" => file_response("application/pdf", pdf_c.clone()),
        _ => Response::new(404),
    });
    let dir = TestDir::new("page-file-swap");
    let dest = dir.join("out");
    let url = server.url("/switch");

    // Run 1: HTML page bundle with attachments/.
    let r1 = run_json(&dir, &dest, &["--no-render", &url], false);
    assert_eq!(r1.code(), 0, "{}", r1.stdout);
    let bundle = bundle_path(&dest, &r1.json());
    assert!(bundle.join("raw.html").is_file());
    assert!(bundle.join("attachments").is_dir());
    assert_eq!(read_bundle(&bundle).1["extraction"]["mode"], "main");

    // Run 2: same URL now serves PDF -> file-only bundle replaces owned page bundle cleanly.
    mode.store(1, Ordering::SeqCst);
    let r2 = run_json(&dir, &dest, &["--no-render", &url], false);
    assert_eq!(r2.code(), 0, "{}", r2.stdout);
    let bundle2 = bundle_path(&dest, &r2.json());
    assert_eq!(bundle, bundle2, "same normalized URL bundle path");
    let mut names: Vec<String> = fs::read_dir(&bundle2)
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    names.sort();
    assert_eq!(
        names,
        vec!["index.md", "metadata.json", "raw.pdf"],
        "page artifacts removed on swap to file-only"
    );
    assert_eq!(
        read_bundle(&bundle2).1["extraction"]["mode"],
        "source_document"
    );
    assert_eq!(fs::read(bundle2.join("raw.pdf")).unwrap(), pdf);

    // Run 3: back to HTML page bundle -> raw.pdf removed, page artifacts restored.
    mode.store(0, Ordering::SeqCst);
    let r3 = run_json(&dir, &dest, &["--no-render", &url], false);
    assert_eq!(r3.code(), 0, "{}", r3.stdout);
    assert!(bundle2.join("raw.html").is_file());
    assert!(!bundle2.join("raw.pdf").exists());
    assert_eq!(read_bundle(&bundle2).1["extraction"]["mode"], "main");
    assert_no_staging_or_temp(&dest);
}

#[test]
fn page_final_url_bucket_extension_self_links_are_not_attachment_candidates() {
    let server = Server::new(|req| match req.path.as_str() {
        "/manual.pdf" => Response::html(article_html(
            "Manual",
            r##"<p><a href="#toc">contents</a> <a href="">empty</a></p>"##,
        )),
        "/notes.txt" => Response::new(200)
            .content_type("text/markdown; charset=utf-8")
            .with_body(b"# Notes\n\n[contents](#toc) and [empty]()\n".to_vec()),
        _ => Response::new(404),
    });
    let dir = TestDir::new("self-link-bucket-page");

    let html_dest = dir.join("html");
    let run = run_json(
        &dir,
        &html_dest,
        &["--no-render", "--retries", "0", &server.url("/manual.pdf")],
        false,
    );
    assert_eq!(
        run.code(),
        0,
        "self fragment on bucket-extension HTML page stays complete: {}",
        run.stdout
    );
    let report = run.json();
    assert_eq!(report["entries"][0]["status"], "complete", "{report}");
    assert_eq!(server.count("/manual.pdf"), 1, "no self-request");
    let (_, metadata, parsed) = read_bundle(&bundle_path(&html_dest, &report));
    assert_eq!(metadata["attachments"], serde_json::json!([]));
    assert_eq!(metadata["warnings"], serde_json::json!([]));
    assert!(
        parsed
            .body
            .contains(&format!("[contents]({}#toc)", server.url("/manual.pdf"))),
        "link keeps its fragment: {}",
        parsed.body
    );
    assert!(parsed.body.contains("[empty]("), "{}", parsed.body);
    assert!(!parsed.body.contains("attachments/"), "{}", parsed.body);

    let md_dest = dir.join("md");
    let md_run = run_json(
        &dir,
        &md_dest,
        &["--no-render", "--retries", "0", &server.url("/notes.txt")],
        false,
    );
    assert_eq!(
        md_run.code(),
        0,
        "self links on bucket-extension Markdown page stay complete: {}",
        md_run.stdout
    );
    let md_report = md_run.json();
    assert_eq!(md_report["entries"][0]["status"], "complete", "{md_report}");
    assert_eq!(server.count("/notes.txt"), 1, "no self-request");
    let (_, md_meta, md_parsed) = read_bundle(&bundle_path(&md_dest, &md_report));
    assert_eq!(md_meta["attachments"], serde_json::json!([]));
    assert_eq!(md_meta["warnings"], serde_json::json!([]));
    assert!(
        md_parsed
            .body
            .contains(&format!("[contents]({}#toc)", server.url("/notes.txt"))),
        "{}",
        md_parsed.body
    );
    assert!(md_parsed.body.contains("[empty]()"), "{}", md_parsed.body);
    assert!(
        !md_parsed.body.contains("attachments/"),
        "{}",
        md_parsed.body
    );
}

#[test]
fn seed_file_validation_failures_attach_content_type_diagnostics() {
    let server = Server::new(|req| match req.path.as_str() {
        "/empty.pdf" => file_response("application/pdf", Vec::new()),
        "/empty-notype.pdf" => file_response("", Vec::new()),
        _ => Response::new(404),
    });
    let dir = TestDir::new("seed-validation-diagnostics");

    let dest = dir.join("with-type");
    let run = run_json(
        &dir,
        &dest,
        &["--no-render", &server.url("/empty.pdf")],
        false,
    );
    assert_eq!(run.code(), 1, "{}", run.stdout);
    let report = run.json();
    let error = &report["entries"][0]["error"];
    assert_eq!(error["code"], "attachment_type_mismatch", "{error}");
    assert_eq!(
        error["diagnostics"],
        serde_json::json!({"content_type": "application/pdf"}),
        "{error}"
    );
    assert_no_staging_or_temp(&dest);

    let dest_no_type = dir.join("without-type");
    let run_no_type = run_json(
        &dir,
        &dest_no_type,
        &["--no-render", &server.url("/empty-notype.pdf")],
        false,
    );
    assert_eq!(run_no_type.code(), 1, "{}", run_no_type.stdout);
    let report_no_type = run_no_type.json();
    let error_no_type = &report_no_type["entries"][0]["error"];
    assert_eq!(
        error_no_type["code"], "attachment_type_mismatch",
        "{error_no_type}"
    );
    assert!(
        error_no_type.get("diagnostics").is_none(),
        "missing Content-Type omits diagnostics: {error_no_type}"
    );
    assert_no_staging_or_temp(&dest_no_type);
}

#[cfg(not(feature = "browser"))]
#[test]
fn http_only_build_supports_seed_file_only_in_auto_and_no_render_and_rejects_render_exit_2() {
    let pdf = pdf_bytes("http-only-file-only");
    let pdf_c = pdf.clone();
    let server = Server::new(move |req| match req.path.as_str() {
        "/doc.pdf" => file_response("application/pdf", pdf_c.clone()),
        _ => Response::new(404),
    });
    let dir = TestDir::new("http-only-seed-routing");
    let url = server.url("/doc.pdf");

    // Auto mode (no --no-render flag) works over HTTP for non-HTML Seed.
    let auto_dest = dir.join("auto");
    let auto_run = run_json(&dir, &auto_dest, &[&url], false);
    assert_eq!(auto_run.code(), 0, "{}", auto_run.stdout);
    let auto_bundle = bundle_path(&auto_dest, &auto_run.json());
    assert_eq!(fs::read(auto_bundle.join("raw.pdf")).unwrap(), pdf);

    // --no-render works too.
    let nr_dest = dir.join("nr");
    let nr_run = run_json(&dir, &nr_dest, &["--no-render", &url], false);
    assert_eq!(nr_run.code(), 0);
    assert!(
        bundle_path(&nr_dest, &nr_run.json())
            .join("raw.pdf")
            .is_file()
    );

    // --render rejected as config error exit 2 before network or JSON.
    server.clear_logs();
    let render_dest = dir.join("render");
    let r_run = run_json(&dir, &render_dest, &["--render", &url], false);
    assert_eq!(
        r_run.code(),
        2,
        "render rejected exit 2 in HTTP-only build: {}",
        r_run.stdout
    );
    assert!(r_run.stdout.is_empty());
    assert_eq!(
        server.logs().len(),
        0,
        "zero network requests before config rejection"
    );
}
