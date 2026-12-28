mod common;

use std::fs;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use base64::Engine;
use common::*;

fn b64(bytes: &[u8]) -> String {
    base64::engine::general_purpose::STANDARD.encode(bytes)
}

#[test]
fn content_images_validate_chosen_saved_extension_magic_and_svg_root() {
    let png_magic = b"\x89PNG\r\n\x1a\n";
    let mut jpeg_bytes = vec![0xFF, 0xD8, 0xFF, 0xE0];
    jpeg_bytes.extend_from_slice(b"jpeg body bytes");
    let mut bad_png_as_jpeg = png_magic.to_vec();
    bad_png_as_jpeg.extend_from_slice(b"labeled png");
    let mut one_byte_off_png = png_magic.to_vec();
    one_byte_off_png[2] = b'X';
    one_byte_off_png.extend_from_slice(b"corrupt");

    let jpeg_for_handler = jpeg_bytes.clone();
    let server = Server::new(move |req| {
        match req.path.as_str() {
        "/page" => Response::html(article_html(
            "Magic Check",
            r#"
            <p><img src="/a.png" alt="cross mime png url"></p>
            <p><img src="/b.png" alt="gif bytes as png"></p>
            <p><img src="/c.png" alt="one byte off png"></p>
            <p><img src="/p.svg" alt="svg with prolog"></p>
            <p><img src="/bad.svg" alt="svg html body"></p>
            "#,
        )),
        "/a.png" => Response::new(200)
            .content_type("image/jpeg")
            .with_body(jpeg_for_handler.clone()),
        "/b.png" => Response::new(200)
            .content_type("image/png")
            .with_body(b"GIF89a\nGIFDATA".to_vec()),
        "/c.png" => Response::new(200)
            .content_type("image/png")
            .with_body(one_byte_off_png.clone()),
        "/p.svg" => Response::new(200)
            .content_type("image/svg+xml")
            .with_body(b"<?xml version=\"1.0\"?>\n<!-- ok -->\n<svg xmlns=\"http://www.w3.org/2000/svg\"></svg>".to_vec()),
        "/bad.svg" => Response::new(200)
            .content_type("image/svg+xml")
            .with_body(b"<!DOCTYPE html><html><body>nope</body></html>".to_vec()),
        _ => Response::new(404),
    }
    });
    let dir = TestDir::new("image-magic-chosen-ext");
    let dest = dir.join("dest");
    let run = run_json(
        &dir,
        &dest,
        &["--no-render", "--no-documents", &server.url("/page")],
        false,
    );
    assert_eq!(run.code(), 1, "seed partial exits 1: {}", run.stdout);
    let report = run.json();
    assert_eq!(report["schema_version"], 3);
    assert_eq!(report["entries"][0]["status"], "partial");
    let bundle = bundle_path(&dest, &report);
    let (_, metadata, parsed) = read_bundle(&bundle);
    assert_eq!(metadata["schema_version"], 4);
    assert_eq!(metadata["attachments"], serde_json::json!([]));

    let assets = metadata["assets"].as_array().unwrap();
    assert_eq!(assets.len(), 2, "{assets:#?}");
    assert_eq!(assets[0]["url"], server.url("/a.png"));
    assert!(
        assets[0]["path"].as_str().unwrap().ends_with(".jpg"),
        "{assets:#?}"
    );
    assert_eq!(assets[0]["media_type"], "image/jpeg");
    assert_eq!(assets[0]["bytes"], jpeg_bytes.len() as u64);
    assert_eq!(assets[0]["sha256"], sha256_hex(&jpeg_bytes));
    assert_eq!(
        fs::read(bundle.join(assets[0]["path"].as_str().unwrap())).unwrap(),
        jpeg_bytes
    );
    assert_eq!(assets[1]["media_type"], "image/svg+xml");
    assert_eq!(
        assets[1]["sha256"],
        sha256_hex(b"<?xml version=\"1.0\"?>\n<!-- ok -->\n<svg xmlns=\"http://www.w3.org/2000/svg\"></svg>")
    );

    let warnings = metadata["warnings"].as_array().unwrap();
    assert_eq!(warnings.len(), 3, "{warnings:#?}");
    for (idx, path) in ["/b.png", "/c.png", "/bad.svg"].iter().enumerate() {
        assert_eq!(warnings[idx]["code"], "image_download_failed");
        assert_eq!(warnings[idx]["url"], server.url(path));
    }
    assert!(parsed.body.contains(&server.url("/b.png")));
    assert!(parsed.body.contains(&server.url("/c.png")));
    assert!(parsed.body.contains(&server.url("/bad.svg")));
}

#[test]
fn image_source_selection_dedupe_and_unused_candidates() {
    // Re-create with the actual port known through the Host header on the page request.
    let requested: Arc<std::sync::Mutex<Vec<String>>> = Arc::new(std::sync::Mutex::new(Vec::new()));
    let req_for_handler = requested.clone();
    let server = Server::new(move |req| {
        let path = req.path.clone();
        req_for_handler.lock().unwrap().push(path.clone());
        let host = req.header("host").unwrap_or("127.0.0.1").to_string();
        match path.as_str() {
            "/page" => {
                let html = article_html("Image Page", 
                    r#"
                    <img src="/img/fallback.png" data-src="/img/lazy.png" alt="lazy">
                    <img src="/img/small.png" srcset="/img/small.png 320w, /img/large.png 1024w, /img/medium.png 640w" alt="widths">
                    <img src="/img/density1.png" srcset="/img/density1.png 1x, /img/density2.png 2x, /img/density2b.png 2x" alt="density">
                    <img src="/img/fallback-srcset.png" srcset="/img/plain.png" alt="plain">
                    <picture>
                      <source type="image/webp" srcset="/img/pic.webp 1x">
                      <source type="image/png" srcset="/img/pic.png 2x">
                      <img src="/img/pic-fallback.jpg" alt="pic">
                    </picture>
                    <picture>
                      <source type="video/mp4" srcset="/img/skip.mp4">
                      <img src="/img/after-skip.png" alt="skip">
                    </picture>
                    <img data-original="/img/original.png" src="/img/ignored-src.png" alt="original">
                    <img data-lazy-src="/img/lazyattr.png" alt="lazyattr">
                    <img src="/img/dup.png" alt="dup1">
                    <img src="http://__HOST__/img/dup.png" alt="dup2">
                    <template><img src="/img/template.png" alt="template"></template>
                    <nav><img src="/img/nav.png" alt="nav image"></nav>
                    "#
                    .replace("__HOST__", &host)
                    .as_str(),
                );
                Response::html(html)
            }
            "/img/pic.webp" => Response::new(200)
                .with_header("Content-Type", "image/webp")
                .with_body(b"RIFF\x00\x00\x00\x00WEBPbytes-for-pic-webp".to_vec()),
            "/img/lazy.png"
            | "/img/large.png"
            | "/img/density2.png"
            | "/img/plain.png"
            | "/img/after-skip.png"
            | "/img/original.png"
            | "/img/lazyattr.png"
            | "/img/dup.png" => Response::new(200)
                .with_header("Content-Type", "image/png")
                .with_body(
                    [
                        b"\x89PNG\r\n\x1a\n".as_slice(),
                        format!("bytes-for-{path}").as_bytes(),
                    ]
                    .concat(),
                ),
            _ => Response::new(200)
                .with_header("Content-Type", "image/png")
                .with_body(format!("unexpected-{path}").into_bytes()),
        }
    });
    let dir = TestDir::new("image-selection");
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
    assert_eq!(report["entries"][0]["status"], "complete", "{report}");
    let bundle = bundle_path(&dest, &report);
    let (_, metadata, parsed) = read_bundle(&bundle);
    let body = parsed.body;

    let assets = metadata["assets"].as_array().unwrap();
    let selected = [
        "/img/lazy.png",
        "/img/large.png",
        "/img/density2.png",
        "/img/plain.png",
        "/img/pic.webp",
        "/img/after-skip.png",
        "/img/original.png",
        "/img/lazyattr.png",
        "/img/dup.png",
    ];
    assert_eq!(assets.len(), selected.len(), "{assets:#?}");
    for (asset, path) in assets.iter().zip(selected.iter()) {
        assert_eq!(
            asset["url"],
            server.url(path),
            "selected order mismatch: {assets:#?}"
        );
        let rel = asset["path"].as_str().unwrap();
        assert!(rel.starts_with("assets/"), "{rel}");
        assert!(body.contains(rel), "{rel} missing from body:\n{body}");
        let fetched = requested
            .lock()
            .unwrap()
            .iter()
            .filter(|p| p.as_str() == *path)
            .count();
        assert_eq!(fetched, 1, "path {path} should be fetched exactly once");
    }
    for unselected in [
        "/img/fallback.png",
        "/img/small.png",
        "/img/medium.png",
        "/img/density1.png",
        "/img/density2b.png",
        "/img/fallback-srcset.png",
        "/img/pic.png",
        "/img/pic-fallback.jpg",
        "/img/skip.mp4",
        "/img/ignored-src.png",
        "/img/template.png",
        "/img/nav.png",
    ] {
        assert_eq!(
            server.count(unselected),
            0,
            "unused candidate {unselected} was fetched"
        );
    }
    // Deduped asset appears twice in the body but is listed and fetched once.
    let dup_rel = assets.last().unwrap()["path"].as_str().unwrap();
    assert_eq!(body.matches(dup_rel).count(), 2, "{body}");
    assert_eq!(server.count("/img/dup.png"), 1);

    // Deterministic naming: <percent-decoded stem>-<sha256(source_uri)[..8]>.<ext>.
    let lazy_url = server.url("/img/lazy.png");
    let expected_lazy = format!("assets/lazy-{}.png", &sha256_hex(lazy_url.as_bytes())[..8]);
    assert_eq!(assets[0]["path"], expected_lazy);
    let lazy_bytes = [
        b"\x89PNG\r\n\x1a\n".as_slice(),
        b"bytes-for-/img/lazy.png".as_slice(),
    ]
    .concat();
    assert_eq!(assets[0]["bytes"], lazy_bytes.len() as u64);
    assert_eq!(assets[0]["sha256"], sha256_hex(&lazy_bytes));
    assert_eq!(
        fs::read(bundle.join(assets[0]["path"].as_str().unwrap())).unwrap(),
        lazy_bytes
    );
    assert_eq!(assets[0]["media_type"], "image/png");
    let pic_url = server.url("/img/pic.webp");
    assert_eq!(
        assets[4]["path"],
        format!("assets/pic-{}.webp", &sha256_hex(pic_url.as_bytes())[..8])
    );
    assert_eq!(assets[4]["media_type"], "image/webp");

    // Asset directory set equals metadata assets and body references exactly.
    let mut files: Vec<String> = fs::read_dir(bundle.join("assets"))
        .unwrap()
        .map(|e| format!("assets/{}", e.unwrap().file_name().to_string_lossy()))
        .collect();
    files.sort();
    let mut listed: Vec<String> = assets
        .iter()
        .map(|a| a["path"].as_str().unwrap().to_string())
        .collect();
    listed.sort();
    assert_eq!(files, listed);
}

#[test]
fn image_media_type_acceptance_extension_precedence_and_redirects() {
    let server = Server::new(|req| match req.path.as_str() {
        "/page" => Response::html(article_html(
            "Image Page",
            r#"
            <img src="/img/octet.png" alt="octet">
            <img src="/img/no-type.jpg" alt="notype">
            <img src="/img/real.svg" alt="svg">
            <img src="/img/fake.png" alt="fake">
            <img src="/img/unknown.bin" alt="unknown">
            <img src="/img/redir.png" alt="redir">
            <img src="/img/badredir.png" alt="badredir">
            "#,
        )),
        "/img/octet.png" => Response::new(200)
            .with_header("Content-Type", "application/octet-stream")
            .with_body(b"\x89PNG\r\n\x1a\noctet-bytes".to_vec()),
        "/img/no-type.jpg" => Response::new(200)
            .without_content_type()
            .with_body(b"\xFF\xD8\xFFjpeg-bytes".to_vec()),
        "/img/real.svg" => Response::new(200)
            .with_header("Content-Type", "image/svg+xml; charset=utf-8")
            .with_body(b"<svg>real</svg>".to_vec()),
        "/img/fake.png" => Response::new(200)
            .with_header("Content-Type", "text/html")
            .with_body(b"<html>not an image</html>".to_vec()),
        "/img/unknown.bin" => Response::new(200)
            .with_header("Content-Type", "application/octet-stream")
            .with_body(b"unknown".to_vec()),
        "/img/redir.png" => Response::redirect(302, "/cdn/final.webp"),
        "/cdn/final.webp" => Response::new(200)
            .with_header("Content-Type", "image/webp")
            .with_body(b"RIFF\x00\x00\x00\x00WEBPwebp-final".to_vec()),
        "/img/badredir.png" => Response::redirect(302, "ftp://example.com/image.png"),
        _ => Response::new(404).without_content_type(),
    });
    let dir = TestDir::new("image-types");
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
            &server.url("/page"),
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
    assert_eq!(entry["warnings"], 3);
    let bundle = dest.join(entry["bundle"].as_str().unwrap());
    let (_, metadata, parsed) = read_bundle(&bundle);
    assert_eq!(metadata["status"], "partial");
    let assets = metadata["assets"].as_array().unwrap();
    assert_eq!(assets.len(), 4, "{assets:#?}");
    let expectations = [
        (
            "/img/octet.png",
            "image/png",
            ".png",
            b"\x89PNG\r\n\x1a\noctet-bytes".as_slice(),
        ),
        (
            "/img/no-type.jpg",
            "image/jpeg",
            ".jpg",
            b"\xFF\xD8\xFFjpeg-bytes".as_slice(),
        ),
        (
            "/img/real.svg",
            "image/svg+xml",
            ".svg",
            b"<svg>real</svg>".as_slice(),
        ),
        (
            "/img/redir.png",
            "image/webp",
            ".webp",
            b"RIFF\x00\x00\x00\x00WEBPwebp-final".as_slice(),
        ),
    ];
    for (asset, (path, media_type, ext, bytes)) in assets.iter().zip(expectations.iter()) {
        assert_eq!(asset["url"], server.url(path));
        assert_eq!(asset["media_type"], *media_type);
        assert!(
            asset["path"].as_str().unwrap().ends_with(ext),
            "{}",
            asset["path"]
        );
        assert_eq!(asset["bytes"], bytes.len() as u64);
        assert_eq!(asset["sha256"], sha256_hex(bytes));
        let saved = fs::read(bundle.join(asset["path"].as_str().unwrap())).unwrap();
        assert_eq!(saved, *bytes);
    }
    // The allowed redirect was followed once; the asset URL remains the original resolved source.
    assert_eq!(server.count("/img/redir.png"), 1);
    assert_eq!(server.count("/cdn/final.webp"), 1);

    let warnings = metadata["warnings"].as_array().unwrap();
    assert_eq!(warnings.len(), 3, "{warnings:#?}");
    assert_eq!(warnings[0]["code"], "image_download_failed");
    assert_eq!(warnings[0]["url"], server.url("/img/fake.png"));
    assert_eq!(warnings[1]["code"], "image_download_failed");
    assert_eq!(warnings[1]["url"], server.url("/img/unknown.bin"));
    assert_eq!(warnings[2]["code"], "image_download_failed");
    assert_eq!(warnings[2]["url"], server.url("/img/badredir.png"));
    assert!(
        warnings[0]["message"]
            .as_str()
            .unwrap()
            .contains("non-image")
    );
    for warning in warnings {
        assert!(warning.get("url").is_some(), "image warnings carry url");
    }
    let body = parsed.body;
    assert!(!body.contains("assets/fake"), "{body}");
    assert!(body.contains(&server.url("/img/fake.png")), "{body}");
    assert!(body.contains(&server.url("/img/unknown.bin")), "{body}");
    assert!(body.contains(&server.url("/img/badredir.png")), "{body}");
    // No assets dir orphan: exact file set matches metadata assets.
    let files: Vec<String> = fs::read_dir(bundle.join("assets"))
        .unwrap()
        .map(|e| format!("assets/{}", e.unwrap().file_name().to_string_lossy()))
        .collect();
    for asset in assets {
        let rel = asset["path"].as_str().unwrap();
        assert!(files.contains(&rel.to_string()), "{rel}");
        assert_eq!(body.matches(rel).count(), 1, "{rel}");
    }
    assert_eq!(files.len(), assets.len());
}

#[test]
fn page_text_matching_placeholder_token_is_not_rewritten() {
    let pixel = b"\x89PNG\r\n\x1a\nplaceholder-collision-pixel".to_vec();
    let server = Server::new(move |req| match req.path.as_str() {
        "/page" => Response::html(article_html(
            "Image Page",
            r#"<p>Literal token: grubbyhandsassetplaceholder0x end.</p><img src="/img/pixel.png" alt="pixel">"#,
        )),
        "/img/pixel.png" => Response::new(200)
            .with_header("Content-Type", "image/png")
            .with_body(pixel.clone()),
        _ => Response::new(404).without_content_type(),
    });
    let dir = TestDir::new("image-placeholder-text");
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
    let (_, metadata, parsed) = read_bundle(&bundle);
    let assets = metadata["assets"].as_array().unwrap();
    assert_eq!(assets.len(), 1, "{assets:#?}");
    let rel = assets[0]["path"].as_str().unwrap();
    assert!(
        parsed
            .body
            .contains("Literal token: grubbyhandsassetplaceholder0x end."),
        "page text was rewritten:\n{}",
        parsed.body
    );
    assert_eq!(
        parsed.body.matches(rel).count(),
        1,
        "the image must be referenced once, not by page text:\n{}",
        parsed.body
    );
}

#[test]
fn data_uri_srcset_candidate_is_saved_and_recorded() {
    let png_data = b"\x89PNG\r\n\x1a\ndata-srcset-png".to_vec();
    let png_uri = format!("data:image/png;base64,{}", b64(&png_data));
    let html = article_html(
        "Image Page",
        &format!(r#"<img srcset="{png_uri} 1x" alt="data srcset">"#),
    );
    let server = Server::new(move |req| match req.path.as_str() {
        "/page" => Response::html(html.clone()),
        _ => Response::new(404).without_content_type(),
    });
    let dir = TestDir::new("images-data-srcset");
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
    assert_eq!(entry["warnings"], 0);
    let bundle = dest.join(entry["bundle"].as_str().unwrap());
    let (_, metadata, parsed) = read_bundle(&bundle);
    assert_eq!(metadata["status"], "complete");
    let assets = metadata["assets"].as_array().unwrap();
    assert_eq!(assets.len(), 1, "{assets:#?}");
    let expected_id = format!(
        "data:image/png;sha256:{}",
        &sha256_hex(png_uri.as_bytes())[..16]
    );
    assert_eq!(assets[0]["url"], expected_id);
    assert_eq!(assets[0]["media_type"], "image/png");
    assert_eq!(assets[0]["bytes"], png_data.len() as u64);
    assert_eq!(assets[0]["sha256"], sha256_hex(&png_data));
    let rel = assets[0]["path"].as_str().unwrap();
    assert!(rel.starts_with("assets/image-"), "{rel}");
    assert!(rel.ends_with(".png"), "{rel}");
    assert_eq!(fs::read(bundle.join(rel)).unwrap(), png_data);
    assert!(parsed.body.contains(rel), "{}", parsed.body);
    assert!(!parsed.body.contains(&png_uri), "data payload leaked");
    assert!(metadata["warnings"].as_array().unwrap().is_empty());
}

#[test]
fn unpadded_base64_data_uri_is_decoded() {
    let mut data = b"\x89PNG\r\n\x1a\n".to_vec();
    data.extend_from_slice(b"unpadded-base64-data-image");
    let encoded = b64(&data);
    assert!(encoded.ends_with('='), "fixture must need padding");
    let uri = format!("data:image/png;base64,{}", encoded.trim_end_matches('='));
    let html = article_html(
        "Image Page",
        &format!(r#"<img src="{uri}" alt="unpadded">"#),
    );
    let server = Server::new(move |req| match req.path.as_str() {
        "/page" => Response::html(html.clone()),
        _ => Response::new(404).without_content_type(),
    });
    let dir = TestDir::new("images-unpadded-data");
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
    assert_eq!(entry["warnings"], 0, "{entry}");
    let bundle = dest.join(entry["bundle"].as_str().unwrap());
    let metadata = read_json(&bundle.join("metadata.json"));
    let assets = metadata["assets"].as_array().unwrap();
    assert_eq!(assets.len(), 1, "{assets:#?}");
    assert_eq!(assets[0]["media_type"], "image/png");
    assert_eq!(assets[0]["bytes"], data.len() as u64);
    assert_eq!(assets[0]["sha256"], sha256_hex(&data));
    let saved = fs::read(bundle.join(assets[0]["path"].as_str().unwrap())).unwrap();
    assert_eq!(saved, data);
}

#[test]
fn data_uris_blob_and_credentialed_sources_are_bounded_and_classified() {
    let png_data = b"\x89PNG\r\n\x1a\ndata-png-bytes".to_vec();
    let png_uri = format!("data:image/png;base64,{}", b64(&png_data));
    let svg_uri = "data:image/svg+xml,%3Csvg%3Edata-svg%3C/svg%3E".to_string();
    let plain_payload = b64(b"secret plain data payload");
    let plain_uri = format!("data:text/plain;base64,{plain_payload}");
    let invalid_uri = "data:image/png;base64,!!!!not-base64!!!!".to_string();
    let blob_uri = "blob:https://example.com/7c9b7b8e-0000-4000-8000-000000000000".to_string();
    let ftp_uri = "ftp://example.com/image.png".to_string();

    // Build with the real port through the Host header at request time.
    let page_template = r#"
        <img src="__PNG__" alt="inline png">
        <img src="/img/ok.png" alt="http image">
        <img src="__PLAIN__" alt="non image data">
        <img src="__INVALID__" alt="invalid data">
        <img src="__SVG__" alt="inline svg">
        <img src="__BLOB__" alt="blob">
        <img src="__FTP__" alt="ftp">
        <img src="http://user:pass@__HOST__/secret.png" alt="credentials">
    "#
    .replace("__PNG__", &png_uri)
    .replace("__PLAIN__", &plain_uri)
    .replace("__INVALID__", &invalid_uri)
    .replace("__SVG__", &svg_uri)
    .replace("__BLOB__", &blob_uri)
    .replace("__FTP__", &ftp_uri);
    let page_template = Arc::new(page_template);

    let server = Server::new(move |req| match req.path.as_str() {
        "/page" => {
            let host = req.header("host").unwrap();
            let html = article_html("Image Page", &page_template.replace("__HOST__", host));
            Response::html(html)
        }
        "/img/ok.png" => Response::new(200)
            .with_header("Content-Type", "image/png")
            .with_body(b"\x89PNG\r\n\x1a\nhttp-ok-bytes".to_vec()),
        "/secret.png" => Response::new(200)
            .with_header("Content-Type", "image/png")
            .with_body(b"secret".to_vec()),
        _ => Response::new(404).without_content_type(),
    });
    let dir = TestDir::new("data-images");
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
            &server.url("/page"),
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
    assert_eq!(entry["warnings"], 5);
    let bundle = dest.join(entry["bundle"].as_str().unwrap());
    let (index_text, metadata, parsed) = read_bundle(&bundle);
    assert_eq!(metadata["status"], "partial");
    let assets = metadata["assets"].as_array().unwrap();
    assert_eq!(assets.len(), 3, "{assets:#?}");

    // Successful data PNG.
    let png_id = format!(
        "data:image/png;sha256:{}",
        &sha256_hex(png_uri.as_bytes())[..16]
    );
    assert_eq!(assets[0]["url"], png_id);
    assert_eq!(assets[0]["media_type"], "image/png");
    assert_eq!(assets[0]["bytes"], png_data.len() as u64);
    assert_eq!(assets[0]["sha256"], sha256_hex(&png_data));
    assert_eq!(
        assets[0]["path"],
        format!("assets/image-{}.png", &sha256_hex(png_uri.as_bytes())[..8])
    );

    // HTTP image second.
    assert_eq!(assets[1]["url"], server.url("/img/ok.png"));
    assert_eq!(assets[1]["media_type"], "image/png");

    // Successful data SVG third.
    let svg_id = format!(
        "data:image/svg+xml;sha256:{}",
        &sha256_hex(svg_uri.as_bytes())[..16]
    );
    assert_eq!(assets[2]["url"], svg_id);
    assert_eq!(assets[2]["media_type"], "image/svg+xml");
    assert!(assets[2]["path"].as_str().unwrap().ends_with(".svg"));
    let svg_file = fs::read(bundle.join(assets[2]["path"].as_str().unwrap())).unwrap();
    assert_eq!(svg_file, b"<svg>data-svg</svg>");

    // Credentialed HTTP source was never requested.
    assert_eq!(server.count("/secret.png"), 0);

    // Warnings for failed sources, in order of first appearance.
    let warnings = metadata["warnings"].as_array().unwrap();
    assert_eq!(warnings.len(), 5, "{warnings:#?}");
    let plain_id = format!(
        "data:text/plain;sha256:{}",
        &sha256_hex(plain_uri.as_bytes())[..16]
    );
    let invalid_id = format!(
        "data:image/png;sha256:{}",
        &sha256_hex(invalid_uri.as_bytes())[..16]
    );
    let cred_url = format!(
        "http://user:pass@{}/secret.png",
        server.base().strip_prefix("http://").unwrap()
    );
    assert_eq!(warnings[0]["code"], "image_unsupported_source");
    assert_eq!(warnings[0]["url"], plain_id);
    assert_eq!(warnings[1]["code"], "image_download_failed");
    assert_eq!(warnings[1]["url"], invalid_id);
    assert_eq!(warnings[2]["code"], "image_unsupported_source");
    assert_eq!(warnings[2]["url"], blob_uri);
    assert_eq!(warnings[3]["code"], "image_unsupported_source");
    assert_eq!(warnings[3]["url"], ftp_uri);
    assert_eq!(warnings[4]["code"], "image_unsupported_source");
    assert_eq!(warnings[4]["url"], cred_url);

    let body = &parsed.body;
    let plain_marker = format!(
        "[image omitted: data:text/plain; sha256:{}]",
        &sha256_hex(plain_uri.as_bytes())[..16]
    );
    let invalid_marker = format!(
        "[image omitted: data:image/png; sha256:{}]",
        &sha256_hex(invalid_uri.as_bytes())[..16]
    );
    assert!(body.contains(&plain_marker), "{body}");
    assert!(body.contains(&invalid_marker), "{body}");
    assert!(body.contains(&blob_uri), "{body}");
    assert!(body.contains(&ftp_uri), "{body}");
    assert!(body.contains(assets[0]["path"].as_str().unwrap()), "{body}");
    assert!(body.contains(assets[2]["path"].as_str().unwrap()), "{body}");
    assert!(body.len() < 5000, "failed markers keep Markdown bounded");

    // Full data payloads never appear in index.md or metadata.json.
    let metadata_text = fs::read_to_string(bundle.join("metadata.json")).unwrap();
    for forbidden in [
        png_uri.as_str(),
        plain_payload.as_str(),
        plain_uri.as_str(),
        invalid_uri.as_str(),
        svg_uri.as_str(),
    ] {
        assert!(
            !index_text.contains(forbidden),
            "data payload leaked to index.md: {forbidden}"
        );
        assert!(
            !metadata_text.contains(forbidden),
            "data payload leaked to metadata: {forbidden}"
        );
    }
    let plain_fragment = b64(b"secret plain data payload");
    assert!(!index_text.contains(&plain_fragment));
    assert!(!metadata_text.contains(&plain_fragment));
    assert!(!dest.join("grubby-hands-manifest.json").exists());
}

#[test]
fn image_fetches_obey_retry_policy_and_redirect_limits() {
    let flaky = Arc::new(AtomicUsize::new(0));
    let flaky_for_handler = flaky.clone();
    let server = Server::new(move |req| match req.path.as_str() {
        "/page-retry" => Response::html(article_html(
            "Image Page",
            r#"<img src="/img/flaky.png" alt="flaky">"#,
        )),
        "/page-fail" => Response::html(article_html(
            "Image Page",
            r#"<img src="/img/always503.png" alt="always failing">"#,
        )),
        "/page-loop" => Response::html(article_html(
            "Image Page",
            r#"<img src="/img/loop.png" alt="loop">"#,
        )),
        "/img/flaky.png" => {
            let n = flaky_for_handler.fetch_add(1, Ordering::SeqCst);
            if n == 0 {
                Response::new(503).with_header("Content-Type", "text/html")
            } else {
                Response::new(200)
                    .with_header("Content-Type", "image/png")
                    .with_body(b"\x89PNG\r\n\x1a\nflaky-image-bytes".to_vec())
            }
        }
        "/img/always503.png" => Response::new(503)
            .with_header("Content-Type", "text/html")
            .with_header("Retry-After", "0"),
        "/img/loop.png" => Response::redirect(302, "/img/hop0"),
        "/img/hop0" => Response::redirect(302, "/img/hop1"),
        "/img/hop1" => Response::redirect(302, "/img/hop2"),
        "/img/hop2" => Response::redirect(302, "/img/hop3"),
        "/img/hop3" => Response::redirect(302, "/img/hop4"),
        "/img/hop4" => Response::redirect(302, "/img/hop5"),
        "/img/hop5" => Response::redirect(302, "/img/hop6"),
        "/img/hop6" => Response::redirect(302, "/img/hop7"),
        "/img/hop7" => Response::redirect(302, "/img/hop8"),
        "/img/hop8" => Response::redirect(302, "/img/hop9"),
        "/img/hop9" => Response::redirect(302, "/img/hop10"),
        "/img/hop10" => Response::redirect(302, "/img/hop11"),
        "/img/hop11" => Response::new(200)
            .with_header("Content-Type", "image/png")
            .with_body(b"should never be reached".to_vec()),
        _ => Response::new(404).without_content_type(),
    });
    let dir = TestDir::new("image-retry");

    // A retryable image 503 is retried and succeeds on the second attempt.
    let dest = dir.join("retry");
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
            &server.url("/page-retry"),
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
    assert_eq!(server.count("/img/flaky.png"), 2);
    let bundle = bundle_path(&dest, &report);
    let metadata = read_json(&bundle.join("metadata.json"));
    assert_eq!(metadata["assets"].as_array().unwrap().len(), 1);
    assert_eq!(metadata["assets"][0]["url"], server.url("/img/flaky.png"));

    // Exhausted image retries become image_download_failed with the resolved source URI.
    let dest = dir.join("fail");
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
            &server.url("/page-fail"),
        ],
        dir.path(),
    );
    assert_eq!(run.code(), 1);
    let report = run.json();
    assert_eq!(report["entries"][0]["status"], "partial");
    let bundle = bundle_path(&dest, &report);
    let metadata = read_json(&bundle.join("metadata.json"));
    assert_eq!(metadata["warnings"][0]["code"], "image_download_failed");
    assert_eq!(
        metadata["warnings"][0]["url"],
        server.url("/img/always503.png")
    );
    assert_eq!(server.count("/img/always503.png"), 2);

    // Image redirects over 10 hops fail with image_download_failed and never reach hop11.
    let dest = dir.join("loop");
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
            &server.url("/page-loop"),
        ],
        dir.path(),
    );
    assert_eq!(run.code(), 1);
    let report = run.json();
    let bundle = bundle_path(&dest, &report);
    let metadata = read_json(&bundle.join("metadata.json"));
    assert_eq!(metadata["warnings"][0]["code"], "image_download_failed");
    assert_eq!(metadata["warnings"][0]["url"], server.url("/img/loop.png"));
    assert_eq!(server.count("/img/hop9"), 1);
    assert_eq!(server.count("/img/hop10"), 0);
    assert_eq!(server.count("/img/hop11"), 0);
}

#[test]
fn non_ascii_image_sources_are_resolved_without_panicking() {
    let server = Server::new(|req| match req.path.as_str() {
        "/page" => Response::html(article_html(
            "Image Page",
            r#"<p><img src="图片.png" alt="unicode"></p>"#,
        )),
        _ => Response::new(200)
            .with_header("Content-Type", "image/png")
            .with_body(b"\x89PNG\r\n\x1a\npng-bytes".to_vec()),
    });
    let dir = TestDir::new("non-ascii-image");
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
    assert_eq!(report["entries"][0]["status"], "complete", "{report}");
    let bundle = bundle_path(&dest, &report);
    let (index_text, metadata, _) = read_bundle(&bundle);
    let assets = metadata["assets"].as_array().unwrap();
    assert_eq!(assets.len(), 1, "{assets:#?}");
    let asset_url = assets[0]["url"].as_str().unwrap();
    assert!(
        asset_url.starts_with(&server.base()) && asset_url.contains("%E5%9B%BE%E7%89%87.png"),
        "{asset_url}"
    );
    assert!(index_text.contains(assets[0]["path"].as_str().unwrap()));
}

#[test]
fn oversized_data_image_is_bounded_in_outputs() {
    let big = vec![b'A'; 4 * 1024 * 1024 + 32];
    let uri = format!("data:image/png;base64,{}", b64(&big));
    let uri_for_handler = uri.clone();
    let server = Server::new(move |req| match req.path.as_str() {
        "/page" => Response::html(article_html(
            "Image Page",
            &format!(r#"<img src="{}" alt="huge inline">"#, uri_for_handler),
        )),
        _ => Response::new(404).without_content_type(),
    });
    let dir = TestDir::new("oversized-data");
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
            &server.url("/page"),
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
    assert_eq!(entry["warnings"], 1);
    let bundle = dest.join(entry["bundle"].as_str().unwrap());
    let (index_text, metadata, _) = read_bundle(&bundle);
    assert_eq!(metadata["assets"], serde_json::json!([]));
    assert!(!bundle.join("assets").exists());
    let bounded_id = format!(
        "data:image/png;sha256:{}",
        &sha256_hex(uri.as_bytes())[..16]
    );
    assert_eq!(metadata["warnings"][0]["code"], "image_too_large");
    assert_eq!(metadata["warnings"][0]["url"], bounded_id);
    let marker = format!(
        "[image omitted: data:image/png; sha256:{}]",
        &sha256_hex(uri.as_bytes())[..16]
    );
    assert!(index_text.contains(&marker));
    assert!(
        index_text.len() < 2000,
        "index output stays bounded by the marker"
    );
    let metadata_text = fs::read_to_string(bundle.join("metadata.json")).unwrap();
    assert!(!index_text.contains(&uri));
    assert!(!metadata_text.contains(&uri));
    assert!(!dest.join("grubby-hands-manifest.json").exists());
    assert!(!index_text.contains(&b64(&big[..128])));
}

/// Capture `/page` over HTTP only and return the run plus bundle directory.
fn capture_page(server: &Server, dir: &TestDir) -> (CliRun, std::path::PathBuf) {
    let dest = dir.join("dest");
    let run = run_json(
        dir,
        &dest,
        &["--retries", "0", "--no-render", &server.url("/page")],
        false,
    );
    let bundle = bundle_path(&dest, &run.json());
    (run, bundle)
}

#[test]
fn image_media_type_aliases_are_accepted_and_canonicalized() {
    let jpg_data_uri = format!(
        "data:image/jpg;base64,{}",
        b64(b"\xFF\xD8\xFFdata-jpg-bytes")
    );
    let page = article_html(
        "Image Page",
        &format!(
            r#"<img src="/img/a" alt="jpg"><img src="/img/b" alt="pjpeg">
           <img src="/img/c" alt="x-png"><img src="/img/d" alt="svg">
           <img src="{jpg_data_uri}" alt="data jpg">"#
        ),
    );
    let server = Server::new(move |req| {
        let (media_type, body): (&str, &[u8]) = match req.path.as_str() {
            "/page" => return Response::html(page.clone()),
            "/img/a" => ("image/jpg", b"\xFF\xD8\xFFjpg-bytes"),
            "/img/b" => ("image/pjpeg; charset=binary", b"\xFF\xD8\xFFpjpeg-bytes"),
            "/img/c" => ("IMAGE/X-PNG", b"\x89PNG\r\n\x1a\nx-png-bytes"),
            "/img/d" => ("image/svg", b"<svg></svg>"),
            _ => return Response::new(404).without_content_type(),
        };
        Response::new(200)
            .with_header("Content-Type", media_type)
            .with_body(body.to_vec())
    });
    let dir = TestDir::new("image-media-aliases");
    let (run, bundle) = capture_page(&server, &dir);
    assert_eq!(
        run.code(),
        0,
        "stdout:\n{}\nstderr:\n{}",
        run.stdout,
        run.stderr
    );
    let metadata = read_json(&bundle.join("metadata.json"));
    assert_eq!(metadata["status"], "complete", "{metadata}");
    let assets = metadata["assets"].as_array().unwrap();
    let observed: Vec<(&str, &str)> = assets
        .iter()
        .map(|asset| {
            let path = asset["path"].as_str().unwrap();
            let ext = path.rsplit('.').next().unwrap();
            (asset["media_type"].as_str().unwrap(), ext)
        })
        .collect();
    assert_eq!(
        observed,
        [
            ("image/jpeg", "jpg"),
            ("image/jpeg", "jpg"),
            ("image/png", "png"),
            ("image/svg+xml", "svg"),
            ("image/jpeg", "jpg"),
        ],
        "{metadata}"
    );
    let data_id = format!(
        "data:image/jpg;sha256:{}",
        &sha256_hex(jpg_data_uri.as_bytes())[..16]
    );
    assert_eq!(assets[4]["url"], data_id);
}

#[test]
fn failed_destinations_are_wrapped_and_data_links_are_bounded() {
    let link_payload = b64(b"secret linked data payload that must not be copied");
    let data_link = format!("data:text/plain;base64,{link_payload}");
    let page = article_html(
        "Image Page",
        &format!(
            r#"<img src="blob:https://example.com/odd id) (1" alt="blob">
           <img src="ftp://example.com/odd)name.png" alt="ftp">
           <p>Download the <a href="{data_link}">attached notes</a> for details.</p>"#
        ),
    );
    let server = Server::new(move |req| match req.path.as_str() {
        "/page" => Response::html(page.clone()),
        _ => Response::new(404).without_content_type(),
    });
    let dir = TestDir::new("wrapped-failure-destinations");
    let (run, bundle) = capture_page(&server, &dir);
    assert_eq!(
        run.code(),
        1,
        "stdout:\n{}\nstderr:\n{}",
        run.stdout,
        run.stderr
    );
    let (index_text, metadata, parsed) = read_bundle(&bundle);
    let body = parsed.body;
    let warnings = metadata["warnings"].as_array().unwrap();
    assert_eq!(warnings.len(), 2, "{warnings:#?}");
    for warning in warnings {
        let url = warning["url"].as_str().unwrap();
        assert!(
            body.contains(&format!("](<{url}>)")),
            "failure destination {url:?} not wrapped:\n{body}"
        );
    }
    let link_id = format!(
        "data:text/plain;sha256:{}",
        &sha256_hex(data_link.as_bytes())[..16]
    );
    assert!(
        body.contains(&format!("[attached notes]({link_id})")),
        "data link not bounded:\n{body}"
    );
    assert!(
        !index_text.contains(&link_payload),
        "payload leaked:\n{index_text}"
    );
}

#[test]
fn consecutive_images_with_the_same_alt_keep_only_the_first() {
    let server = Server::new(|req| match req.path.as_str() {
        "/page" => Response::html(article_html(
            "Theme Variants",
            r#"
            <p><img src="/img/sib-light.png" alt="Architecture diagram">
               <img src="/img/sib-dark.png" alt="Architecture diagram"></p>
            <p><picture><source srcset="/img/pic-light.webp" type="image/webp"><img src="/img/pic-light.png" alt="Request flow"></picture><picture><source srcset="/img/pic-dark.webp" type="image/webp"><img src="/img/pic-dark.png" alt="Request flow"></picture></p>
            <div><a href="/full/a-light.png"><img src="/img/a-light.png" alt="Settings screen"></a>
                 <!-- variant --> <a href="/full/a-dark.png"><img src="/img/a-dark.png" alt="Settings screen"></a></div>
            <p><span><img src="/img/s1.png" alt="Screenshot"></span> <span><img src="/img/s2.png" alt="Screenshot"></span> <span><img src="/img/s3.png" alt="Screenshot"></span></p>
            <p><span><img src="/img/zoom-light.png" alt="Zoomable chart"></span><button aria-label="Expand image"><svg width="18" height="18"></svg></button><span><img src="/img/zoom-dark.png" alt="Zoomable chart"></span></p>
            <p><img src="/img/diff-1.png" alt="First chart"><img src="/img/diff-2.png" alt="Second chart"></p>
            <p><img src="/img/empty-1.png" alt=""><img src="/img/empty-2.png" alt=""></p>
            <p><img src="/img/text-1.png" alt="Step"> then <img src="/img/text-2.png" alt="Step"></p>
            <p><img src="/img/block-1.png" alt="Same picture"></p>
            <p><img src="/img/block-2.png" alt="Same picture"></p>
            "#,
        )),
        path => Response::new(200)
            .with_header("Content-Type", "image/png")
            .with_body(
                [
                    b"\x89PNG\r\n\x1a\n".as_slice(),
                    format!("bytes-for-{path}").as_bytes(),
                ]
                .concat(),
            ),
    });
    let dir = TestDir::new("theme-variant-images");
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
    assert_eq!(report["entries"][0]["status"], "complete", "{report}");
    let (_, metadata, parsed) = read_bundle_index(&dest, &report);
    let body = parsed.body;

    for kept in [
        "/img/sib-light.png",
        "/img/pic-light.webp",
        "/img/a-light.png",
        "/img/s1.png",
        "/img/s2.png",
        "/img/s3.png",
        "/img/zoom-light.png",
        "/img/diff-1.png",
        "/img/diff-2.png",
        "/img/empty-1.png",
        "/img/empty-2.png",
        "/img/text-1.png",
        "/img/text-2.png",
        "/img/block-1.png",
        "/img/block-2.png",
    ] {
        assert_eq!(server.count(kept), 1, "{kept} should be downloaded once");
    }
    for duplicate in [
        "/img/sib-dark.png",
        "/img/pic-dark.webp",
        "/img/pic-dark.png",
        "/img/a-dark.png",
        "/img/zoom-dark.png",
    ] {
        assert_eq!(
            server.count(duplicate),
            0,
            "{duplicate} must not be downloaded"
        );
    }
    assert_eq!(
        metadata["assets"].as_array().unwrap().len(),
        15,
        "{metadata}"
    );
    for (alt, count) in [
        ("![Architecture diagram]", 1),
        ("![Request flow]", 1),
        ("![Settings screen]", 1),
        // Three or more same-alt images are a gallery, not theme variants: all stay.
        ("![Screenshot]", 3),
        ("![Zoomable chart]", 1),
        ("![Step]", 2),
        ("![Same picture]", 2),
    ] {
        assert_eq!(body.matches(alt).count(), count, "{alt} in:\n{body}");
    }
    assert!(body.contains("/full/a-light.png"), "{body}");
    assert!(!body.contains("/full/a-dark.png"), "{body}");
    assert!(body.contains(" then "), "{body}");
}

#[test]
fn repeated_images_separated_only_by_textless_controls_keep_the_first_in_full_mode() {
    let server = Server::new(|req| match req.path.as_str() {
        "/page" => Response::html(article_html(
            "Zoom Controls",
            r#"<p><span><img src="/img/zoom-light.png" alt="Zoomable chart"></span><button aria-label="Expand image"><svg width="18" height="18"></svg></button>
               <span><img src="/img/zoom-dark.png" alt="Zoomable chart"></span></p>
               <p><img src="/img/rule-1.png" alt="Ruled chart"><button>Expand</button><img src="/img/rule-2.png" alt="Ruled chart"></p>"#,
        )),
        path => Response::new(200)
            .with_header("Content-Type", "image/png")
            .with_body(
                [
                    b"\x89PNG\r\n\x1a\n".as_slice(),
                    format!("bytes-for-{path}").as_bytes(),
                ]
                .concat(),
            ),
    });
    let dir = TestDir::new("theme-variant-controls");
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
            "--full",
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
    let (_, _, parsed) = read_bundle_index(&dest, &report);
    assert_eq!(server.count("/img/zoom-light.png"), 1);
    assert_eq!(server.count("/img/zoom-dark.png"), 0, "{}", parsed.body);
    assert_eq!(
        parsed.body.matches("![Zoomable chart]").count(),
        1,
        "{}",
        parsed.body
    );
    // A control with visible text separates the images, so both stay.
    assert_eq!(server.count("/img/rule-1.png"), 1);
    assert_eq!(server.count("/img/rule-2.png"), 1);
}

#[test]
fn content_image_redirect_to_excluded_extension_fails_image_download() {
    let png = b"\x89PNG\r\n\x1a\nvalid-png-for-redirect".to_vec();
    let png_for_handler = png.clone();
    let server = Server::new(move |req| match req.path.as_str() {
        "/page" => Response::html(article_html(
            "Image Redirect Guard",
            r#"<p><img src="/pic.png" alt="redirect to script"></p>"#,
        )),
        "/pic.png" => Response::redirect(302, "/run.bat"),
        "/run.bat" => Response::new(200)
            .content_type("image/png")
            .with_body(png_for_handler.clone()),
        _ => Response::new(404).without_content_type(),
    });
    let dir = TestDir::new("image-redirect-excluded");
    let dest = dir.join("dest");
    let run = run_json(
        &dir,
        &dest,
        &["--no-render", "--retries", "0", &server.url("/page")],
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
    assert_eq!(entry["warnings"], 1, "{entry}");
    let bundle = bundle_path(&dest, &report);
    let (_, metadata, parsed) = read_bundle(&bundle);
    assert_eq!(metadata["status"], "partial");
    assert_eq!(metadata["assets"], serde_json::json!([]));
    assert!(!bundle.join("assets").exists(), "no asset saved");
    let warnings = metadata["warnings"].as_array().unwrap();
    assert_eq!(warnings.len(), 1, "{warnings:?}");
    assert_eq!(warnings[0]["code"], "image_download_failed");
    assert_eq!(
        warnings[0]["url"],
        server.url("/pic.png"),
        "warning keeps resolved source URI"
    );
    assert!(
        parsed.body.contains(&server.url("/pic.png")),
        "failed image keeps resolved source link: {}",
        parsed.body
    );
    assert!(!parsed.body.contains("assets/"), "{}", parsed.body);
    assert_eq!(server.count("/pic.png"), 1);
    assert_eq!(server.count("/run.bat"), 1);
}

#[test]
fn css_background_on_figure_is_skipped_without_image_or_warning() {
    let server = Server::new(|req| match req.path.as_str() {
        "/page" => Response::html(article_html(
            "Figure Page",
            r#"<figure role="img" aria-label="Settings illustration" style="aspect-ratio:8 / 5;background-image:url(&quot;/images/codex/codex-wallpaper-1.webp&quot;);background-position:center;background-size:cover"><div><svg><rect/></svg></div></figure>"#,
        )),
        "/images/codex/codex-wallpaper-1.webp" => Response::new(200)
            .with_header("Content-Type", "image/webp")
            .with_body(b"css-background".to_vec()),
        _ => Response::new(404).without_content_type(),
    });
    let dir = TestDir::new("figure-css-background");
    let dest = dir.join("dest");
    let run = run_json(
        &dir,
        &dest,
        &["--no-render", "--retries", "0", &server.url("/page")],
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
    let entry = &report["entries"][0];
    assert_eq!(entry["status"], "complete", "{entry}");
    assert_eq!(entry["warnings"], 0, "{entry}");
    let (_, metadata, parsed) = read_bundle_index(&dest, &report);
    assert_eq!(metadata["assets"], serde_json::json!([]));
    assert_eq!(metadata["warnings"], serde_json::json!([]));
    assert!(!parsed.body.contains("!["), "{}", parsed.body);
    assert!(!parsed.body.contains("aspect-ratio"), "{}", parsed.body);
    assert!(!parsed.body.contains("codex-wallpaper"), "{}", parsed.body);
    assert_eq!(server.count("/images/codex/codex-wallpaper-1.webp"), 0);
}
