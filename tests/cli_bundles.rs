mod common;

use std::collections::BTreeMap;
use std::fs;
use std::path::Path;
use std::process::{Command, Stdio};
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, Instant};

use common::*;

fn article_html() -> String {
    "<!DOCTYPE html><html><head><title>Bundle Page</title></head><body><main><article><h1>Bundle Page</h1><p>This technical article has enough readable prose for readability extraction to keep it as the main content of the captured bundle page.</p></article></main></body></html>".to_string()
}

fn bundle_name_for(server: &Server, path: &str) -> String {
    let url = server.url(path);
    let slug = path
        .split('/')
        .rev()
        .find(|p| !p.is_empty())
        .unwrap_or("index")
        .to_ascii_lowercase();
    let slug: String = slug
        .chars()
        .map(|c| {
            if c.is_ascii_lowercase() || c.is_ascii_digit() {
                c
            } else {
                '-'
            }
        })
        .collect();
    let slug = slug.trim_matches('-');
    let slug = if slug.is_empty() { "index" } else { slug };
    format!(
        "127.0.0.1-{}-{}-{}",
        server.port(),
        slug,
        &sha256_hex(url.as_bytes())[..8]
    )
}

fn snapshot_tree(root: &Path) -> BTreeMap<String, Vec<u8>> {
    let mut out = BTreeMap::new();
    let mut stack = vec![root.to_path_buf()];
    while let Some(dir) = stack.pop() {
        for entry in fs::read_dir(&dir).unwrap() {
            let entry = entry.unwrap();
            let path = entry.path();
            let rel = path
                .strip_prefix(root)
                .unwrap()
                .to_string_lossy()
                .replace('\\', "/");
            let meta = fs::symlink_metadata(&path).unwrap();
            if meta.file_type().is_dir() {
                stack.push(path);
            } else {
                out.insert(rel, fs::read(&path).unwrap_or_default());
            }
        }
    }
    out
}

fn hidden_reserved_entries(dest: &Path) -> Vec<String> {
    fs::read_dir(dest)
        .unwrap()
        .filter_map(Result::ok)
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .filter(|name| {
            name.starts_with(".grubby-hands.staging.")
                || name.starts_with(".grubby-hands.trash.")
                || (name.starts_with(".grubby-hands.manifest.") && name.ends_with(".tmp"))
        })
        .collect()
}

fn write_foreign_bundle_with_metadata(
    dest: &Path,
    bundle_name: &str,
    metadata_text: &str,
    include_files: bool,
) {
    let dir = dest.join(bundle_name);
    fs::create_dir_all(&dir).unwrap();
    fs::write(dir.join("metadata.json"), metadata_text).unwrap();
    if include_files {
        fs::write(dir.join("index.md"), b"user index").unwrap();
        fs::write(dir.join("raw.html"), b"<html>user raw</html>").unwrap();
    }
}

#[test]
fn foreign_collision_at_preflight_fails_without_requests_and_leaves_targets_untouched() {
    let server = Server::new(|req| match req.path.as_str() {
        "/good" => Response::html(article_html()),
        "/page" | "/other" | "/missing-files" | "/schema" | "/wrong-url" | "/bad-json"
        | "/bad-asset" => Response::html(article_html()),
        _ => Response::new(404).without_content_type(),
    });
    let dir = TestDir::new("collisions");

    // Batch: colliding URL fails immediately with zero requests; other URL still captures.
    let dest = dir.join("batch");
    fs::create_dir_all(&dest).unwrap();
    let page_bundle = bundle_name_for(&server, "/page");
    write_foreign_bundle_with_metadata(&dest, &page_bundle, "{not json", true);
    fs::write(dest.join(&page_bundle).join("user-file.txt"), b"mine").unwrap();
    let before = snapshot_tree(&dest.join(&page_bundle));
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
            &server.url("/good"),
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
    let entries = report["entries"].as_array().unwrap();
    assert_eq!(entries.len(), 2);
    let collision = &entries[0];
    assert_eq!(collision["source_url"], server.url("/page"));
    assert_eq!(collision["status"], "failed");
    assert_eq!(collision["final_url"], serde_json::Value::Null);
    assert_eq!(collision["bundle"], serde_json::Value::Null);
    assert_eq!(collision["retained"], false);
    assert_eq!(collision["warnings"], 0);
    assert_eq!(collision["error"]["code"], "collision");
    assert!(collision["error"].get("http_status").is_none());
    assert_eq!(entries[1]["status"], "complete");
    assert_eq!(
        server.count("/page"),
        0,
        "collision must be detected before network work"
    );
    assert_eq!(server.count("/good"), 1);
    assert_eq!(snapshot_tree(&dest.join(&page_bundle)), before);
    assert!(hidden_reserved_entries(&dest).is_empty());

    // Ownership variants all count as foreign collisions with zero requests.
    // Ownership variants all count as foreign collisions with zero requests.
    for (index, path) in [
        "/bad-json",
        "/schema",
        "/wrong-url",
        "/missing-files",
        "/bad-asset",
    ]
    .iter()
    .enumerate()
    {
        let case_dest = dir.join(&format!("variant-{index}"));
        fs::create_dir_all(&case_dest).unwrap();
        let name = bundle_name_for(&server, path);
        let url = server.url(path);
        match *path {
            "/bad-json" => {
                write_foreign_bundle_with_metadata(&case_dest, &name, "{not json", true);
            }
            "/schema" => {
                let metadata = format!(
                    "{{\"schema_version\":2,\"status\":\"complete\",\"source_url\":\"{url}\",\"assets\":[],\"warnings\":[]}}"
                );
                write_foreign_bundle_with_metadata(&case_dest, &name, &metadata, true);
            }
            "/wrong-url" => {
                let metadata = format!(
                    "{{\"schema_version\":1,\"status\":\"complete\",\"source_url\":\"http://127.0.0.1:{}/definitely-other\",\"assets\":[],\"warnings\":[]}}",
                    server.port()
                );
                write_foreign_bundle_with_metadata(&case_dest, &name, &metadata, true);
            }
            "/missing-files" => {
                let metadata = format!(
                    "{{\"schema_version\":1,\"status\":\"complete\",\"source_url\":\"{url}\",\"assets\":[],\"warnings\":[]}}"
                );
                write_foreign_bundle_with_metadata(&case_dest, &name, &metadata, false);
            }
            "/bad-asset" => {
                let metadata = format!(
                    "{{\"schema_version\":1,\"status\":\"partial\",\"source_url\":\"{url}\",\"assets\":[{{\"path\":\"assets/missing.png\"}}],\"warnings\":[]}}"
                );
                write_foreign_bundle_with_metadata(&case_dest, &name, &metadata, true);
            }
            _ => unreachable!(),
        }
        let before = snapshot_tree(&case_dest.join(&name));
        let run = run_cli(
            &[
                "--dir",
                case_dest.to_str().unwrap(),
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
            "variant {path}: stdout:\n{}\nstderr:\n{}",
            run.stdout,
            run.stderr
        );
        let report = run.json();
        let entry = &report["entries"][0];
        assert_eq!(
            entry["error"]["code"], "collision",
            "variant {path}: {entry}"
        );
        assert_eq!(entry["bundle"], serde_json::Value::Null);
        assert_eq!(entry["final_url"], serde_json::Value::Null);
        assert_eq!(entry["retained"], false);
        assert_eq!(entry["warnings"], 0);
        assert_eq!(
            server.count(path),
            0,
            "variant {path} should not hit network"
        );
        assert_eq!(
            snapshot_tree(&case_dest.join(&name)),
            before,
            "variant {path} target changed"
        );
    }

    // Symlink target is always foreign and is never followed.
    #[cfg(unix)]
    {
        use std::os::unix::fs::symlink;
        let sym_dest = dir.join("symlink");
        fs::create_dir_all(&sym_dest).unwrap();
        let real = sym_dest.join("real-owned-dir");
        fs::create_dir_all(&real).unwrap();
        fs::write(real.join("marker"), b"real").unwrap();
        let name = bundle_name_for(&server, "/page");
        symlink(&real, sym_dest.join(&name)).unwrap();
        let run = run_cli(
            &[
                "--dir",
                sym_dest.to_str().unwrap(),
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
        assert_eq!(run.code(), 1);
        let report = run.json();
        assert_eq!(report["entries"][0]["error"]["code"], "collision");
        assert!(
            fs::symlink_metadata(sym_dest.join(&name))
                .unwrap()
                .file_type()
                .is_symlink()
        );
        assert_eq!(fs::read(real.join("marker")).unwrap(), b"real");
    }
}

#[test]
fn revalidation_collision_when_target_changes_mid_run() {
    let dir = TestDir::new("revalidate-collision");
    let dest = dir.join("dest");
    fs::create_dir_all(&dest).unwrap();
    let state = Arc::new(AtomicUsize::new(0));
    let state_for_server = state.clone();
    let context: Arc<std::sync::Mutex<Option<(std::path::PathBuf, String)>>> =
        Arc::new(std::sync::Mutex::new(None));
    let context_for_server = context.clone();
    let server = Server::new(move |_req| {
        let call = state_for_server.fetch_add(1, Ordering::SeqCst);
        if call == 0 {
            Response::html(article_html())
        } else {
            let (dest, bundle) = context_for_server.lock().unwrap().clone().unwrap();
            let target = dest.join(&bundle);
            fs::write(
                target.join("metadata.json"),
                "{\"schema_version\":1,\"status\":\"complete\",\"source_url\":\"http://127.0.0.1:1/tampered\",\"assets\":[],\"warnings\":[]}",
            )
            .unwrap();
            fs::write(target.join("tamper.txt"), b"tampered").unwrap();
            Response::html(article_html().replace("Bundle Page", "Updated Page"))
        }
    });
    let url = server.url("/page");
    let bundle = bundle_name_for(&server, "/page");
    *context.lock().unwrap() = Some((dest.clone(), bundle.clone()));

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
        "seed run: stdout:\n{}\nstderr:\n{}",
        run.stdout,
        run.stderr
    );
    let report = run.json();
    assert_eq!(report["entries"][0]["bundle"], bundle);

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
    assert_eq!(entry["status"], "failed", "{entry}");
    assert_eq!(entry["error"]["code"], "collision", "{entry}");
    assert_eq!(entry["bundle"], serde_json::Value::Null);
    assert_eq!(entry["retained"], false);
    assert_eq!(entry["warnings"], 0);
    assert_eq!(entry["final_url"], url);
    let target = dest.join(&bundle);
    assert!(
        target.join("tamper.txt").is_file(),
        "foreign target must be untouched"
    );
    assert_eq!(fs::read(target.join("tamper.txt")).unwrap(), b"tampered");
    let metadata: serde_json::Value =
        serde_json::from_slice(&fs::read(target.join("metadata.json")).unwrap()).unwrap();
    assert_eq!(metadata["source_url"], "http://127.0.0.1:1/tampered");
    let index_text = fs::read_to_string(target.join("index.md")).unwrap();
    assert!(
        !index_text.contains("Updated Page"),
        "new bundle must not be written into foreign target"
    );
    assert!(
        hidden_reserved_entries(&dest).is_empty(),
        "staging must be removed after revalidation collision"
    );
}

#[test]
fn orphan_recovery_restores_removes_and_ignores_exact_reserved_names() {
    let server = Server::new(|_| Response::html(article_html()));
    let dir = TestDir::new("orphans-cli");
    let dest = dir.join("dest");
    fs::create_dir_all(&dest).unwrap();

    let bundle = bundle_name_for(&server, "/page");
    let nonce = "0123456789abcdef";
    let staging = dest.join(format!(".grubby-hands.staging.{bundle}.{nonce}"));
    fs::create_dir_all(&staging).unwrap();
    fs::write(staging.join("partial"), b"partial").unwrap();

    let restored_name = "example.com-restored-1a2b3c4d";
    let trash_restore = dest.join(format!(".grubby-hands.trash.{restored_name}.{nonce}"));
    fs::create_dir_all(&trash_restore).unwrap();
    fs::write(trash_restore.join("index.md"), b"restored-index").unwrap();

    let existing_name = "example.com-existing-1a2b3c4d";
    let existing_target = dest.join(existing_name);
    fs::create_dir_all(&existing_target).unwrap();
    fs::write(existing_target.join("marker"), b"existing").unwrap();
    let trash_existing = dest.join(format!(
        ".grubby-hands.trash.{existing_name}.fedcba9876543210"
    ));
    fs::create_dir_all(&trash_existing).unwrap();
    fs::write(trash_existing.join("junk"), b"junk").unwrap();

    let manifest_tmp = dest.join(".grubby-hands.manifest.0123456789abcdef.tmp");
    fs::write(&manifest_tmp, b"{}").unwrap();
    let lock_marker = dest.join(".grubby-hands.lock");
    fs::write(&lock_marker, b"lock-marker").unwrap();
    let unrelated_reserved = dest.join(".grubby-hands.other");
    fs::write(&unrelated_reserved, b"keep").unwrap();
    let regular_staging_name =
        dest.join(".grubby-hands.staging.regularbundle-1a2b3c4d.0123456789abcdef");
    fs::write(&regular_staging_name, b"not a dir").unwrap();
    let non_matching_reserved = dest.join(".grubby-hands.staging.short");
    fs::create_dir_all(&non_matching_reserved).unwrap();

    #[cfg(unix)]
    let (symlink_staging, symlink_manifest_tmp, symlink_target) = {
        use std::os::unix::fs::symlink;
        let symlink_target = dir.join("symlink-target");
        fs::create_dir_all(&symlink_target).unwrap();
        fs::write(symlink_target.join("keep"), b"keep").unwrap();
        let symlink_staging =
            dest.join(format!(".grubby-hands.staging.linkbundle-1a2b3c4d.{nonce}"));
        symlink(&symlink_target, &symlink_staging).unwrap();
        let symlink_manifest_tmp = dest.join(".grubby-hands.manifest.fedcba9876543210.tmp");
        symlink(&symlink_target, &symlink_manifest_tmp).unwrap();
        (symlink_staging, symlink_manifest_tmp, symlink_target)
    };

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
    assert!(!staging.exists(), "staging orphan must be removed");
    assert!(!trash_restore.exists());
    assert_eq!(
        fs::read(dest.join(restored_name).join("index.md")).unwrap(),
        b"restored-index"
    );
    assert!(!trash_existing.exists());
    assert_eq!(
        fs::read(existing_target.join("marker")).unwrap(),
        b"existing"
    );
    assert!(!manifest_tmp.exists());
    assert!(lock_marker.is_file());
    assert_eq!(fs::read(&lock_marker).unwrap(), b"lock-marker");
    assert!(unrelated_reserved.is_file());
    assert!(regular_staging_name.is_file());
    assert!(non_matching_reserved.is_dir());
    #[cfg(unix)]
    {
        assert!(
            fs::symlink_metadata(&symlink_staging)
                .unwrap()
                .file_type()
                .is_symlink()
        );
        assert!(
            fs::symlink_metadata(&symlink_manifest_tmp)
                .unwrap()
                .file_type()
                .is_symlink()
        );
        assert_eq!(fs::read(symlink_target.join("keep")).unwrap(), b"keep");
    }
}

#[test]
fn destination_lock_contention_waits_then_succeeds() {
    let server = Server::new(|_| Response::html(article_html()));
    let dir = TestDir::new("lock-contention");
    let dest = dir.join("dest");
    fs::create_dir_all(&dest).unwrap();
    let lock_path = dest.join(".grubby-hands.lock");
    let lock_file = fs::OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(&lock_path)
        .unwrap();
    {
        use fs2::FileExt;
        lock_file.lock_exclusive().unwrap();
    }

    let mut child = Command::new(binary())
        .args([
            "--dir",
            dest.to_str().unwrap(),
            "--json",
            "--delay",
            "0",
            "--retries",
            "0",
            "--no-render",
            &server.url("/page"),
        ])
        .current_dir(dir.path())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    // The second run waits on the destination lock and performs no network work.
    let start = Instant::now();
    std::thread::sleep(Duration::from_millis(250));
    assert!(
        child.try_wait().unwrap().is_none(),
        "run should still be waiting on destination lock"
    );
    assert!(
        server.logs().is_empty(),
        "waiting run must not start requests"
    );
    let _ = start;

    lock_file.unlock().unwrap();
    drop(lock_file);
    let output = child.wait_with_output().unwrap();
    let stdout = String::from_utf8_lossy(&output.stdout);
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert_eq!(
        output.status.code(),
        Some(0),
        "stdout:\n{stdout}\nstderr:\n{stderr}"
    );
    let report: serde_json::Value = serde_json::from_str(&stdout).unwrap();
    assert_eq!(report["entries"][0]["status"], "complete");
    assert_eq!(server.logs().len(), 1);
    assert!(
        lock_path.is_file(),
        "persistent lock file must not be unlinked"
    );
}

#[test]
fn manifest_write_failure_emits_partial_json_and_keeps_on_disk_state() {
    let server = Server::new(|_| Response::html(article_html()));
    let dir = TestDir::new("manifest-write");
    let dest = dir.join("dest");
    fs::create_dir_all(&dest).unwrap();
    let manifest_dir = dest.join("grubby-hands-manifest.json");
    fs::create_dir_all(&manifest_dir).unwrap();
    fs::write(manifest_dir.join("sentinel"), b"do not replace").unwrap();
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
    assert_eq!(report["error"]["code"], "manifest_write_failed");
    let entries = report["entries"].as_array().unwrap();
    assert_eq!(entries.len(), 1);
    assert_eq!(entries[0]["status"], "complete");
    let bundle = dest.join(entries[0]["bundle"].as_str().unwrap());
    assert!(
        bundle.join("index.md").is_file(),
        "bundle commit precedes manifest write"
    );
    assert!(manifest_dir.join("sentinel").is_file());
    assert_eq!(
        fs::read(manifest_dir.join("sentinel")).unwrap(),
        b"do not replace"
    );
    assert!(
        hidden_reserved_entries(&dest).is_empty(),
        "manifest temp must be cleaned"
    );
    assert_eq!(server.logs().len(), 1);
}

#[cfg(unix)]
#[test]
fn bundle_and_manifest_failures_on_read_only_destination_preserve_prior_manifest() {
    use std::os::unix::fs::PermissionsExt;
    let server = Server::new(|_| Response::html(article_html()));
    let dir = TestDir::new("readonly-dest");
    let dest = dir.join("dest");
    fs::create_dir_all(&dest).unwrap();
    fs::write(dest.join(".grubby-hands.lock"), b"").unwrap();
    fs::write(dest.join("grubby-hands-manifest.json"), b"{\"old\":true}\n").unwrap();
    fs::set_permissions(&dest, fs::Permissions::from_mode(0o555)).unwrap();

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
    // Restore permissions before assertions so cleanup and further inspection work.
    fs::set_permissions(&dest, fs::Permissions::from_mode(0o755)).unwrap();
    assert_eq!(
        run.code(),
        1,
        "stdout:\n{}\nstderr:\n{}",
        run.stdout,
        run.stderr
    );
    let report = run.json();
    assert_eq!(report["error"]["code"], "manifest_write_failed");
    let entries = report["entries"].as_array().unwrap();
    assert_eq!(
        entries.len(),
        1,
        "finalized per-URL outcome retained: {entries:?}"
    );
    assert_eq!(entries[0]["status"], "failed");
    assert_eq!(entries[0]["error"]["code"], "bundle_assembly_failed");
    assert_eq!(entries[0]["bundle"], serde_json::Value::Null);
    assert_eq!(entries[0]["retained"], false);
    assert_eq!(
        fs::read(dest.join("grubby-hands-manifest.json")).unwrap(),
        b"{\"old\":true}\n",
        "old on-disk manifest must not be replaced by a partial report"
    );
    assert_eq!(server.logs().len(), 1);
}

#[cfg(feature = "browser")]
fn shell_usable_html() -> String {
    "<!DOCTYPE html><html><head><title>Shell With Fallback</title></head><body>\
     <div id=\"root\"></div><script src=\"/app.js\"></script>\
     <p>Fallback paragraph with short meaningful prose.</p>\
     </body></html>"
        .to_string()
}

#[cfg(feature = "browser")]
fn shell_unusable_html() -> String {
    "<!DOCTYPE html><html><head><title>Shell Only</title></head><body>\
     <div id=\"root\"></div><script src=\"/app.js\"></script>\
     </body></html>"
        .to_string()
}

#[test]
fn retention_keeps_last_good_bundle_and_partial_replaces_it() {
    let mode = Arc::new(AtomicUsize::new(0));
    let mode_for_server = mode.clone();
    let server = Server::new(move |_req| {
        match mode_for_server.load(Ordering::SeqCst) {
            // 0: thin content fallback (complete with one warning)
            0 => Response::html(
                "<!DOCTYPE html><html><head><title>Thin</title></head><body><footer>Old good content that readability discards so fallback extraction is used with a warning.</footer></body></html>",
            ),
            // 1: retryable failure exhausted immediately
            1 => Response::new(503).with_header("Content-Type", "text/html"),
            // 2: valid plain article
            2 => Response::html(article_html()),
            // 3: article with a failing image -> partial replacement
            3 => Response::html(
                "<!DOCTYPE html><html><head><title>Image Page</title></head><body><main><article><h1>Image Page</h1><p>This technical article has enough readable prose for readability extraction and references one missing image.</p><img src=\"/missing.png\" alt=\"missing\"><p>Trailing paragraph with enough words for the article extraction.</p></article></main></body></html>",
            ),
            // 4: unusable non-shell page
            _ => Response::html(
                "<!DOCTYPE html><html><head><title>Empty</title></head><body></body></html>",
            ),
        }
    });
    let dir = TestDir::new("retention");
    let dest = dir.join("dest");
    let url = server.url("/page");
    let run_once = |labels: &[&str]| -> (CliRun, serde_json::Value) {
        let mut args = vec![
            "--dir",
            dest.to_str().unwrap(),
            "--json",
            "--delay",
            "0",
            "--retries",
            "0",
            "--no-render",
        ];
        args.extend_from_slice(labels);
        args.push(&url);
        let run = run_cli(&args, dir.path());
        let report = run.json();
        (run, report)
    };

    // Run 1: complete with one warning.
    mode.store(0, Ordering::SeqCst);
    let (run, report) = run_once(&[]);
    assert_eq!(
        run.code(),
        0,
        "stdout:\n{}\nstderr:\n{}",
        run.stdout,
        run.stderr
    );
    let bundle_name = report["entries"][0]["bundle"].as_str().unwrap().to_string();
    assert_eq!(report["entries"][0]["status"], "complete");
    assert_eq!(report["entries"][0]["warnings"], 1);
    assert_eq!(report["entries"][0]["retained"], false);
    let bundle_path = dest.join(&bundle_name);
    let good_snapshot = snapshot_tree(&bundle_path);
    let metadata_v1 = read_json(&bundle_path.join("metadata.json"));
    assert_eq!(metadata_v1["warnings"][0]["code"], "extraction_fallback");

    // Run 2: 503 failure retains the prior bundle byte-for-byte and reports prior warning count.
    mode.store(1, Ordering::SeqCst);
    let (run, report) = run_once(&[]);
    assert_eq!(run.code(), 1);
    let entry = &report["entries"][0];
    assert_eq!(entry["status"], "failed");
    assert_eq!(entry["bundle"], bundle_name);
    assert_eq!(entry["retained"], true);
    assert_eq!(entry["warnings"], 1);
    assert_eq!(entry["error"]["code"], "http_status");
    assert_eq!(entry["error"]["http_status"], 503);
    assert_eq!(
        snapshot_tree(&bundle_path),
        good_snapshot,
        "retained bundle must be untouched"
    );
    assert!(hidden_reserved_entries(&dest).is_empty());

    // Run 3: successful new bundle replaces the owned one, retained false.
    mode.store(2, Ordering::SeqCst);
    let (run, report) = run_once(&[]);
    assert_eq!(run.code(), 0);
    let entry = &report["entries"][0];
    assert_eq!(entry["status"], "complete");
    assert_eq!(entry["bundle"], bundle_name);
    assert_eq!(entry["retained"], false);
    assert_eq!(entry["warnings"], 0);
    let snapshot_v3 = snapshot_tree(&bundle_path);
    assert_ne!(snapshot_v3, good_snapshot);

    // Run 4: image failure produces a new partial bundle replacing the complete one.
    mode.store(3, Ordering::SeqCst);
    let (run, report) = run_once(&[]);
    assert_eq!(run.code(), 1);
    let entry = &report["entries"][0];
    assert_eq!(entry["status"], "partial", "{entry}");
    assert_eq!(entry["bundle"], bundle_name);
    assert_eq!(entry["retained"], false);
    assert_eq!(entry["warnings"], 1);
    assert!(entry["error"].is_null());
    let metadata_v4 = read_json(&bundle_path.join("metadata.json"));
    assert_eq!(metadata_v4["status"], "partial");
    assert_eq!(metadata_v4["warnings"][0]["code"], "image_download_failed");
    assert!(!bundle_path.join("assets").exists());
    assert_eq!(server.count("/missing.png"), 1);
    let partial_snapshot = snapshot_tree(&bundle_path);
    assert_ne!(partial_snapshot, snapshot_v3);

    // Run 5: unusable content retains the prior partial bundle with its prior warning count.
    mode.store(4, Ordering::SeqCst);
    let (run, report) = run_once(&[]);
    assert_eq!(run.code(), 1);
    let entry = &report["entries"][0];
    assert_eq!(entry["status"], "failed");
    assert_eq!(entry["bundle"], bundle_name);
    assert_eq!(entry["retained"], true);
    assert_eq!(entry["warnings"], 1);
    assert_eq!(entry["error"]["code"], "no_usable_content");
    assert_eq!(
        snapshot_tree(&bundle_path),
        partial_snapshot,
        "retained partial bundle must be untouched"
    );

    // Run 6: fresh failure on a different URL leaves no bundle directory or staging.
    let fresh_url = server.url("/fresh-fail");
    mode.store(1, Ordering::SeqCst);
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
            &fresh_url,
        ],
        dir.path(),
    );
    assert_eq!(run.code(), 1);
    let report = run.json();
    let entry = &report["entries"][0];
    assert_eq!(entry["status"], "failed");
    assert_eq!(entry["bundle"], serde_json::Value::Null);
    assert_eq!(entry["retained"], false);
    assert_eq!(entry["warnings"], 0);
    assert_eq!(entry["error"]["code"], "http_status");
    assert!(hidden_reserved_entries(&dest).is_empty());
    let bundle_dirs: Vec<_> = fs::read_dir(&dest)
        .unwrap()
        .filter_map(Result::ok)
        .filter(|e| e.file_name().to_string_lossy().starts_with("127.0.0.1-"))
        .collect();
    assert_eq!(
        bundle_dirs.len(),
        1,
        "only the retained bundle directory exists"
    );
    assert!(bundle_dirs[0].path().join("metadata.json").is_file());
}

#[cfg(feature = "browser")]
#[test]
fn install_browser_usage_and_install_stage_failure_exit_codes() {
    let dir = TestDir::new("install-cli");

    let help = run_cli(&["--help"], dir.path());
    assert_eq!(help.code(), 0);
    assert!(help.stdout.contains("install-browser"), "{}", help.stdout);

    let run = run_cli(&["install-browser", "safari"], dir.path());
    assert_eq!(
        run.code(),
        2,
        "stdout:\n{}\nstderr:\n{}",
        run.stdout,
        run.stderr
    );
    assert!(run.stdout.is_empty());

    let run = run_cli(&["install-browser", "chromium", "extra"], dir.path());
    assert_eq!(
        run.code(),
        2,
        "stdout:\n{}\nstderr:\n{}",
        run.stdout,
        run.stderr
    );

    // A misconfigured driver override makes the install stage fail immediately (no download).
    let run = run_cli_env(
        &["install-browser", "chromium"],
        dir.path(),
        &[("PLAYWRIGHT_NODE_EXE", "/nonexistent/grubby-hands-node")],
    );
    assert_eq!(
        run.code(),
        1,
        "stdout:\n{}\nstderr:\n{}",
        run.stdout,
        run.stderr
    );
    assert!(run.stderr.contains("install failed"), "{}", run.stderr);
    assert!(run.stderr.contains("PLAYWRIGHT_NODE_EXE"), "{}", run.stderr);
}

#[cfg(feature = "browser")]
#[test]
fn missing_browser_engine_is_auto_fallback_and_forced_render_failure() {
    let dir = TestDir::new("missing-browser");
    let cache = dir.join("empty-browsers");
    fs::create_dir_all(&cache).unwrap();
    let cache_str = cache.to_str().unwrap();

    let usable = shell_usable_html();
    let unusable = shell_unusable_html();
    let plain = article_html();
    let server = Server::new(move |req| match req.path.as_str() {
        "/plain" => Response::html(plain.clone()),
        "/shell-usable" => Response::html(usable.clone()),
        "/shell-unusable" => Response::html(unusable.clone()),
        "/app.js" => Response::new(200)
            .with_header("Content-Type", "application/javascript")
            .with_body(b"".to_vec()),
        _ => Response::new(404).without_content_type(),
    });
    let envs = [("PLAYWRIGHT_BROWSERS_PATH", cache_str)];

    // Auto shell with usable HTTP HTML: browser missing -> partial HTTP bundle with fallback warning.
    let dest = dir.join("auto-usable");
    let run = run_cli_env(
        &[
            "--dir",
            dest.to_str().unwrap(),
            "--json",
            "--delay",
            "0",
            "--retries",
            "0",
            &server.url("/shell-usable"),
        ],
        dir.path(),
        &envs,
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
    let metadata = read_json(&bundle.join("metadata.json"));
    assert_eq!(metadata["status"], "partial");
    assert_eq!(metadata["fetch"]["mode"], "http");
    assert!(metadata["fetch"]["browser"].is_null());
    assert!(metadata["fetch"]["render_reason"].is_null());
    assert_eq!(metadata["http_status"], 200);
    assert_eq!(metadata["warnings"][0]["code"], "render_fallback_failed");
    assert!(metadata["warnings"][0].get("url").is_none());
    let index_text = fs::read_to_string(bundle.join("index.md")).unwrap();
    assert!(index_text.contains("Fallback paragraph"), "{index_text}");
    assert_eq!(metadata["artifacts"]["raw_html"], "raw.html");
    assert_eq!(server.count("/app.js"), 0);

    // Auto shell with unusable HTTP HTML: fail with browser_missing and install guidance.
    let dest = dir.join("auto-unusable");
    let run = run_cli_env(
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
        &envs,
    );
    assert_eq!(run.code(), 1);
    let report = run.json();
    let entry = &report["entries"][0];
    assert_eq!(entry["status"], "failed");
    assert_eq!(entry["bundle"], serde_json::Value::Null);
    assert_eq!(entry["retained"], false);
    assert_eq!(entry["error"]["code"], "browser_missing");
    let message = entry["error"]["message"].as_str().unwrap();
    assert!(
        message.contains("grubby-hands install-browser chromium"),
        "{message}"
    );
    assert!(!message.contains("browser_capture_failed"));

    // Forced render failure with a prior owned bundle retains it without any HTTP fixture hit.
    let dest = dir.join("forced-retain");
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
    assert_eq!(
        run.code(),
        0,
        "stdout:\n{}\nstderr:\n{}",
        run.stdout,
        run.stderr
    );
    let seed_report = run.json();
    let prior_bundle = seed_report["entries"][0]["bundle"]
        .as_str()
        .unwrap()
        .to_string();
    let snapshot = snapshot_tree(&dest.join(&prior_bundle));
    let requests_before = server.paths().len();
    let run = run_cli_env(
        &[
            "--dir",
            dest.to_str().unwrap(),
            "--json",
            "--render",
            "--delay",
            "0",
            "--retries",
            "0",
            &server.url("/plain"),
        ],
        dir.path(),
        &envs,
    );
    assert_eq!(
        run.code(),
        1,
        "stdout:\n{}\nstderr:\n{}",
        run.stdout,
        run.stderr
    );
    assert_eq!(
        server.paths().len(),
        requests_before,
        "forced render must skip the HTTP pre-fetch"
    );
    let report = run.json();
    let entry = &report["entries"][0];
    assert_eq!(entry["status"], "failed");
    assert_eq!(entry["bundle"], prior_bundle);
    assert_eq!(entry["retained"], true);
    assert_eq!(entry["warnings"], 0);
    assert_eq!(entry["error"]["code"], "browser_missing");
    assert!(
        entry["error"]["message"]
            .as_str()
            .unwrap()
            .contains("grubby-hands install-browser chromium")
    );
    assert_eq!(snapshot_tree(&dest.join(&prior_bundle)), snapshot);
    assert!(hidden_reserved_entries(&dest).is_empty());

    // Forced render with missing Firefox engine names the selected engine.
    let dest = dir.join("forced-fresh");
    let run = run_cli_env(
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
            &server.url("/plain"),
        ],
        dir.path(),
        &envs,
    );
    assert_eq!(run.code(), 1);
    let report = run.json();
    let entry = &report["entries"][0];
    assert_eq!(entry["status"], "failed");
    assert_eq!(entry["bundle"], serde_json::Value::Null);
    assert_eq!(entry["retained"], false);
    assert_eq!(entry["error"]["code"], "browser_missing");
    assert!(
        entry["error"]["message"]
            .as_str()
            .unwrap()
            .contains("grubby-hands install-browser firefox")
    );
    assert_eq!(server.paths().len(), requests_before);
}
