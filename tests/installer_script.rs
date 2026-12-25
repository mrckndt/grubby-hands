#![cfg(unix)]

mod common;

use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

use common::*;

fn script_path() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("skills/grubby-hands/scripts/install.sh")
}

fn host_target() -> Option<&'static str> {
    match (std::env::consts::OS, std::env::consts::ARCH) {
        ("macos", "aarch64") => Some("aarch64-apple-darwin"),
        ("linux", "x86_64") => Some("x86_64-unknown-linux-gnu"),
        ("linux", "aarch64") => Some("aarch64-unknown-linux-gnu"),
        _ => None,
    }
}

fn make_archive_with_binary(root: &Path, version: &str, binary_body: &str) -> Vec<u8> {
    let dist = root.join(format!("dist-{version}"));
    fs::create_dir_all(&dist).unwrap();
    let binary = dist.join("grubby-hands");
    fs::write(&binary, binary_body).unwrap();
    let mut permissions = fs::metadata(&binary).unwrap().permissions();
    permissions.set_mode(0o755);
    fs::set_permissions(&binary, permissions).unwrap();
    let archive = root.join(format!("archive-{version}.tar.gz"));
    let status = Command::new("tar")
        .arg("-czf")
        .arg(&archive)
        .arg("-C")
        .arg(&dist)
        .arg("grubby-hands")
        .status()
        .unwrap();
    assert!(status.success(), "tar must create fixture archive");
    fs::read(archive).unwrap()
}

fn make_archive(root: &Path, version: &str) -> Vec<u8> {
    let binary_body = format!(
        "#!/bin/sh\nif [ \"${{1:-}}\" = \"--version\" ]; then\n  printf 'grubby-hands {version}\\n'\n  exit 0\nfi\nexit 1\n"
    );
    make_archive_with_binary(root, version, &binary_body)
}

fn write_recording_cargo(stub_bin: &Path) {
    fs::create_dir_all(stub_bin).unwrap();
    let cargo = stub_bin.join("cargo");
    fs::write(
        &cargo,
        "#!/bin/sh\nprintf '%s\\n' \"$*\" >> \"$HOME/cargo-args\"\nmkdir -p \"$HOME/.cargo/bin\"\ncat > \"$HOME/.cargo/bin/grubby-hands\" <<'EOF'\n#!/bin/sh\nprintf 'grubby-hands 0.3.0\\n'\nexit 0\nEOF\nchmod 755 \"$HOME/.cargo/bin/grubby-hands\"\nexit 0\n",
    )
    .unwrap();
    let mut permissions = fs::metadata(&cargo).unwrap().permissions();
    permissions.set_mode(0o755);
    fs::set_permissions(&cargo, permissions).unwrap();
}

fn path_with(stub_bin: &Path) -> String {
    format!(
        "{}:{}",
        stub_bin.display(),
        std::env::var("PATH").unwrap_or_default()
    )
}

struct ReleaseFixture {
    server: Server,
}

impl ReleaseFixture {
    fn new(
        root: &Path,
        version: &str,
        target: &str,
        corrupt_sums: bool,
        fail_download: bool,
    ) -> Self {
        Self::build(root, version, target, corrupt_sums, fail_download, None)
    }

    fn with_binary(root: &Path, version: &str, target: &str, binary_body: &str) -> Self {
        Self::build(root, version, target, false, false, Some(binary_body))
    }

    fn build(
        root: &Path,
        version: &str,
        target: &str,
        corrupt_sums: bool,
        fail_download: bool,
        binary_body: Option<&str>,
    ) -> Self {
        let archive = match binary_body {
            Some(body) => make_archive_with_binary(root, version, body),
            None => make_archive(root, version),
        };
        let asset = format!("grubby-hands-{version}-{target}.tar.gz");
        let checksum = if corrupt_sums {
            "0".repeat(64)
        } else {
            sha256_hex(&archive)
        };
        let sums = format!("{checksum}  {asset}\n");
        let tag = format!("v{version}");
        let tag_path = format!("/releases/tag/{tag}");
        let download_path = format!("/releases/download/{tag}/{asset}");
        let sums_path = format!("/releases/download/{tag}/SHA256SUMS");
        let server = Server::new(move |req| match req.path.as_str() {
            "/releases/latest" => Response::redirect(303, &tag_path),
            path if path == tag_path => Response::html("<html>release</html>"),
            path if path == download_path && fail_download => Response::new(404),
            path if path == download_path => Response::new(200)
                .with_header("Content-Type", "application/octet-stream")
                .with_body(archive.clone()),
            path if path == sums_path => Response::new(200)
                .with_header("Content-Type", "text/plain")
                .with_body(sums.clone().into_bytes()),
            _ => Response::new(404),
        });
        Self { server }
    }
}

fn run_script(dir: &TestDir, home: &Path, args: &[&str], envs: &[(&str, &str)]) -> Output {
    let tmp = dir.join("tmp");
    fs::create_dir_all(&tmp).unwrap();
    let mut command = Command::new("sh");
    command
        .arg(script_path())
        .args(args)
        .current_dir(dir.path())
        .env("HOME", home)
        .env("TMPDIR", &tmp)
        // The caller's cargo layout must not leak into the script under test.
        .env_remove("CARGO_HOME")
        .env_remove("CARGO_INSTALL_ROOT")
        .env_remove("GRUBBY_HANDS_RELEASE_BASE");
    for (key, value) in envs {
        command.env(key, value);
    }
    command.output().expect("run install.sh")
}

fn assert_ok(output: &Output) {
    assert_eq!(
        output.status.code(),
        Some(0),
        "stdout:\n{}\nstderr:\n{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
}

#[test]
fn installer_installs_latest_release_and_reports_path() {
    let Some(target) = host_target() else {
        return;
    };
    let dir = TestDir::new("installer-latest");
    let home = dir.join("home");
    fs::create_dir_all(&home).unwrap();
    let fixture = ReleaseFixture::new(dir.path(), "0.1.0", target, false, false);
    let base = fixture.server.base();

    let output = run_script(&dir, &home, &[], &[("GRUBBY_HANDS_RELEASE_BASE", &base)]);
    assert_ok(&output);
    let stdout = String::from_utf8_lossy(&output.stdout);
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(stdout.contains("installed grubby-hands 0.1.0"), "{stdout}");
    assert!(stdout.contains(".local/bin/grubby-hands"), "{stdout}");
    assert!(stdout.contains("not on PATH"), "{stdout}");

    let installed = home.join(".local/bin/grubby-hands");
    assert!(installed.is_file());
    let mode = fs::metadata(&installed).unwrap().permissions().mode();
    assert!(mode & 0o111 != 0);
    let output = Command::new(&installed).arg("--version").output().unwrap();
    assert!(output.status.success());
    assert!(String::from_utf8_lossy(&output.stdout).contains("grubby-hands 0.1.0"));
    assert!(!home.join(".bashrc").exists());
    assert!(!home.join(".zshrc").exists());
    assert!(!home.join(".profile").exists());

    let paths = fixture.server.paths();
    assert!(
        paths.iter().any(|path| path == "/releases/latest"),
        "{paths:?}"
    );
    assert!(
        paths.iter().any(|path| path == "/releases/tag/v0.1.0"),
        "{paths:?}"
    );
    assert!(
        paths
            .iter()
            .any(|path| path
                == &format!("/releases/download/v0.1.0/grubby-hands-0.1.0-{target}.tar.gz")),
        "{paths:?}"
    );
    assert!(
        paths
            .iter()
            .any(|path| path == "/releases/download/v0.1.0/SHA256SUMS"),
        "{paths:?}"
    );
    assert!(!stderr.contains("mismatch"), "{stderr}");
}

#[test]
fn installer_honors_version_and_release_host_fallback() {
    let Some(target) = host_target() else {
        return;
    };
    let dir1 = TestDir::new("installer-fallback-primary");
    let dir2 = TestDir::new("installer-fallback-secondary");
    let home = dir1.join("home");
    fs::create_dir_all(&home).unwrap();
    let primary = ReleaseFixture::new(dir1.path(), "0.1.0", target, false, true);
    let secondary = ReleaseFixture::new(dir2.path(), "0.1.0", target, false, false);
    let bases = format!("{} {}", primary.server.base(), secondary.server.base());

    let output = run_script(
        &dir1,
        &home,
        &["--version", "v0.1.0"],
        &[("GRUBBY_HANDS_RELEASE_BASE", &bases)],
    );
    assert_ok(&output);
    let asset_path = format!("/releases/download/v0.1.0/grubby-hands-0.1.0-{target}.tar.gz");
    assert!(primary.server.paths().contains(&asset_path));
    assert!(secondary.server.paths().contains(&asset_path));
    assert!(
        !primary
            .server
            .paths()
            .iter()
            .any(|path| path == "/releases/latest"),
        "--version must not query latest"
    );
    assert!(
        !secondary
            .server
            .paths()
            .iter()
            .any(|path| path == "/releases/latest"),
        "--version must not query latest"
    );
    assert!(home.join(".local/bin/grubby-hands").is_file());
}

#[test]
fn installer_resolves_requested_version_asset() {
    let Some(target) = host_target() else {
        return;
    };
    let dir = TestDir::new("installer-version");
    let home = dir.join("home");
    fs::create_dir_all(&home).unwrap();
    let fixture = ReleaseFixture::new(dir.path(), "0.2.0", target, false, false);
    let base = fixture.server.base();

    let output = run_script(
        &dir,
        &home,
        &["--version", "v0.2.0"],
        &[("GRUBBY_HANDS_RELEASE_BASE", &base)],
    );
    assert_ok(&output);
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(stdout.contains("installed grubby-hands 0.2.0"), "{stdout}");
    let installed = home.join(".local/bin/grubby-hands");
    let output = Command::new(&installed).arg("--version").output().unwrap();
    assert!(String::from_utf8_lossy(&output.stdout).contains("0.2.0"));
    assert!(
        !fixture
            .server
            .paths()
            .iter()
            .any(|path| path == "/releases/latest"),
        "--version must skip latest resolution"
    );
    assert!(
        fixture
            .server
            .paths()
            .iter()
            .any(|path| path
                == &format!("/releases/download/v0.2.0/grubby-hands-0.2.0-{target}.tar.gz")),
        "{:?}",
        fixture.server.paths()
    );
}

#[test]
fn installer_rejects_checksum_mismatch_and_never_installs() {
    let Some(target) = host_target() else {
        return;
    };
    let dir = TestDir::new("installer-checksum");
    let home = dir.join("home");
    fs::create_dir_all(&home).unwrap();
    let stub_bin = dir.join("stub-bin");
    fs::create_dir_all(&stub_bin).unwrap();
    let cargo = stub_bin.join("cargo");
    fs::write(&cargo, "#!/bin/sh\nexit 1\n").unwrap();
    let mut permissions = fs::metadata(&cargo).unwrap().permissions();
    permissions.set_mode(0o755);
    fs::set_permissions(&cargo, permissions).unwrap();
    let path_env = format!(
        "{}:{}",
        stub_bin.display(),
        std::env::var("PATH").unwrap_or_default()
    );
    let fixture = ReleaseFixture::new(dir.path(), "0.1.0", target, true, false);
    let base = fixture.server.base();

    let output = run_script(
        &dir,
        &home,
        &["--version", "0.1.0"],
        &[("GRUBBY_HANDS_RELEASE_BASE", &base), ("PATH", &path_env)],
    );
    assert_eq!(
        output.status.code(),
        Some(1),
        "stdout:\n{}\nstderr:\n{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(stderr.contains("checksum mismatch"), "{stderr}");
    assert!(!home.join(".local/bin/grubby-hands").exists());
}

#[test]
fn installer_falls_back_to_cargo_into_cargo_bin() {
    let Some(target) = host_target() else {
        return;
    };
    let dir = TestDir::new("installer-cargo-fallback");
    let home = dir.join("home");
    fs::create_dir_all(&home).unwrap();
    let stub_bin = dir.join("stub-bin");
    fs::create_dir_all(&stub_bin).unwrap();
    let cargo = stub_bin.join("cargo");
    fs::write(
        &cargo,
        "#!/bin/sh\nprintf '%s\\n' \"$*\" >> \"$HOME/cargo-args\"\nmkdir -p \"$HOME/.cargo/bin\"\ncat > \"$HOME/.cargo/bin/grubby-hands\" <<'EOF'\n#!/bin/sh\nprintf 'grubby-hands 0.3.0\\n'\nexit 0\nEOF\nchmod 755 \"$HOME/.cargo/bin/grubby-hands\"\nexit 0\n",
    )
    .unwrap();
    let mut permissions = fs::metadata(&cargo).unwrap().permissions();
    permissions.set_mode(0o755);
    fs::set_permissions(&cargo, permissions).unwrap();
    let path_env = format!(
        "{}:{}",
        stub_bin.display(),
        std::env::var("PATH").unwrap_or_default()
    );
    let fixture = ReleaseFixture::new(dir.path(), "0.3.0", target, false, true);
    let base = fixture.server.base();

    let output = run_script(
        &dir,
        &home,
        &["--version", "v0.3.0"],
        &[("GRUBBY_HANDS_RELEASE_BASE", &base), ("PATH", &path_env)],
    );
    assert_ok(&output);
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(stdout.contains("via cargo"), "{stdout}");
    assert!(stdout.contains(".cargo/bin/grubby-hands"), "{stdout}");
    assert!(home.join(".cargo/bin/grubby-hands").is_file());
    assert!(
        !home.join(".local/bin/grubby-hands").exists(),
        "failed release install must not leave a local binary"
    );
    let cargo_args = fs::read_to_string(home.join("cargo-args")).unwrap();
    assert!(
        cargo_args
            .contains("install --force --git https://github.com/mrckndt/grubby-hands --tag v0.3.0"),
        "{cargo_args}"
    );
}

#[test]
fn installer_defaults_to_github_release_then_cargo() {
    let Some(target) = host_target() else {
        return;
    };
    let dir = TestDir::new("installer-default-github");
    let home = dir.join("home");
    fs::create_dir_all(&home).unwrap();
    let stub_bin = dir.join("stub-bin");
    fs::create_dir_all(&stub_bin).unwrap();
    let curl = stub_bin.join("curl");
    fs::write(
        &curl,
        "#!/bin/sh\nprintf '%s\\n' \"$*\" >> \"$HOME/curl-args\"\nexit 1\n",
    )
    .unwrap();
    let mut permissions = fs::metadata(&curl).unwrap().permissions();
    permissions.set_mode(0o755);
    fs::set_permissions(&curl, permissions).unwrap();
    write_recording_cargo(&stub_bin);
    let path_env = path_with(&stub_bin);

    let output = run_script(
        &dir,
        &home,
        &["--version", "v0.9.0"],
        &[("PATH", &path_env)],
    );
    assert_ok(&output);
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(stdout.contains("via cargo"), "{stdout}");
    let curl_args = fs::read_to_string(home.join("curl-args")).unwrap();
    assert!(
        curl_args.contains(&format!(
            "https://github.com/mrckndt/grubby-hands/releases/download/v0.9.0/grubby-hands-0.9.0-{target}.tar.gz"
        )),
        "{curl_args}"
    );
    let cargo_args = fs::read_to_string(home.join("cargo-args")).unwrap();
    assert!(
        cargo_args
            .contains("install --force --git https://github.com/mrckndt/grubby-hands --tag v0.9.0"),
        "{cargo_args}"
    );

    fs::write(home.join("curl-args"), "").unwrap();
    let output = run_script(&dir, &home, &[], &[("PATH", &path_env)]);
    assert_ok(&output);
    let curl_args = fs::read_to_string(home.join("curl-args")).unwrap();
    assert!(
        curl_args.contains("https://github.com/mrckndt/grubby-hands/releases/latest"),
        "{curl_args}"
    );
}

#[test]
fn installer_rejects_empty_version_values() {
    let dir = TestDir::new("installer-empty-version");
    let home = dir.join("home");
    fs::create_dir_all(&home).unwrap();
    let stub_bin = dir.join("stub-bin");
    fs::create_dir_all(&stub_bin).unwrap();
    let cargo = stub_bin.join("cargo");
    fs::write(&cargo, "#!/bin/sh\nexit 1\n").unwrap();
    let mut permissions = fs::metadata(&cargo).unwrap().permissions();
    permissions.set_mode(0o755);
    fs::set_permissions(&cargo, permissions).unwrap();
    let path_env = path_with(&stub_bin);
    let cases: [&[&str]; 2] = [&["--version="], &["--version", ""]];

    for args in cases {
        let output = run_script(
            &dir,
            &home,
            args,
            &[
                ("GRUBBY_HANDS_RELEASE_BASE", "http://127.0.0.1:1"),
                ("PATH", &path_env),
            ],
        );
        assert_eq!(
            output.status.code(),
            Some(1),
            "args {args:?}\nstdout:\n{}\nstderr:\n{}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(
            stderr.contains("invalid version"),
            "args {args:?} should fail version validation: {stderr}"
        );
        assert!(!home.join(".local/bin/grubby-hands").exists());
        assert!(!home.join(".cargo/bin/grubby-hands").exists());
    }
}

#[test]
fn installer_preserves_existing_binary_when_downloaded_binary_fails_smoke_test() {
    let Some(target) = host_target() else {
        return;
    };
    let dir = TestDir::new("installer-smoke-before-replace");
    let home = dir.join("home");
    let local_bin = home.join(".local/bin");
    fs::create_dir_all(&local_bin).unwrap();
    let existing = local_bin.join("grubby-hands");
    let existing_body = "#!/bin/sh\nprintf 'grubby-hands 0.1.0-prior\\n'\n";
    fs::write(&existing, existing_body).unwrap();
    let mut permissions = fs::metadata(&existing).unwrap().permissions();
    permissions.set_mode(0o751);
    fs::set_permissions(&existing, permissions).unwrap();
    let stub_bin = dir.join("stub-bin");
    write_recording_cargo(&stub_bin);
    let path_env = path_with(&stub_bin);
    let fixture = ReleaseFixture::with_binary(dir.path(), "0.5.0", target, "#!/bin/sh\nexit 1\n");
    let base = fixture.server.base();

    let output = run_script(
        &dir,
        &home,
        &["--version", "v0.5.0"],
        &[("GRUBBY_HANDS_RELEASE_BASE", &base), ("PATH", &path_env)],
    );
    assert_ok(&output);
    let stdout = String::from_utf8_lossy(&output.stdout);
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(stderr.contains("failed to run"), "{stderr}");
    assert!(stdout.contains("via cargo"), "{stdout}");
    assert_eq!(
        fs::read_to_string(&existing).unwrap(),
        existing_body,
        "a failed downloaded binary must not replace the existing ~/.local/bin binary"
    );
    let mode = fs::metadata(&existing).unwrap().permissions().mode();
    assert_eq!(
        mode & 0o777,
        0o751,
        "existing binary permissions must stay intact"
    );
    assert!(home.join(".cargo/bin/grubby-hands").is_file());
    let leftover_staging: Vec<_> = fs::read_dir(&local_bin)
        .unwrap()
        .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
        .filter(|name| name != "grubby-hands")
        .collect();
    assert!(
        leftover_staging.is_empty(),
        "failed smoke test must remove staged temporary binary: {leftover_staging:?}"
    );
    let cargo_args = fs::read_to_string(home.join("cargo-args")).unwrap();
    assert!(
        cargo_args
            .contains("install --force --git https://github.com/mrckndt/grubby-hands --tag v0.5.0"),
        "{cargo_args}"
    );
}

#[test]
fn installer_smoke_tests_staged_binary_in_local_bin_and_cleans_temp() {
    let Some(target) = host_target() else {
        return;
    };
    let dir = TestDir::new("installer-smoke-staged-in-local-bin");
    let home = dir.join("home");
    fs::create_dir_all(&home).unwrap();
    let binary_body = "#!/bin/sh\nif [ \"${1:-}\" = \"--version\" ]; then\n  printf '%s\\n' \"$0\" > \"$HOME/smoke-invocation-path\"\n  printf 'grubby-hands 0.6.0\\n'\n  exit 0\nfi\nexit 1\n";
    let fixture = ReleaseFixture::with_binary(dir.path(), "0.6.0", target, binary_body);
    let base = fixture.server.base();

    let output = run_script(
        &dir,
        &home,
        &["--version", "v0.6.0"],
        &[("GRUBBY_HANDS_RELEASE_BASE", &base)],
    );
    assert_ok(&output);
    let invoked = fs::read_to_string(home.join("smoke-invocation-path")).unwrap();
    let invoked = Path::new(invoked.trim());
    let local_bin = home.join(".local/bin");
    assert!(
        invoked.starts_with(&local_bin) && invoked != local_bin.join("grubby-hands"),
        "smoke test must run a staged file inside ~/.local/bin, got {}",
        invoked.display()
    );
    let name = invoked.file_name().unwrap().to_string_lossy();
    assert!(
        name.starts_with(".grubby-hands.") && name.ends_with(".tmp"),
        "staged binary should be hidden temp file, got {name}"
    );
    let entries: Vec<_> = fs::read_dir(&local_bin)
        .unwrap()
        .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    assert_eq!(entries, vec!["grubby-hands".to_string()]);
    assert!(local_bin.join("grubby-hands").is_file());
}

#[test]
fn installer_carries_latest_resolved_tag_into_cargo_fallback() {
    let Some(target) = host_target() else {
        return;
    };
    let dir = TestDir::new("installer-latest-cargo-tag");
    let home = dir.join("home");
    fs::create_dir_all(&home).unwrap();
    let stub_bin = dir.join("stub-bin");
    write_recording_cargo(&stub_bin);
    let path_env = path_with(&stub_bin);
    let fixture = ReleaseFixture::new(dir.path(), "0.4.0", target, false, true);
    let base = fixture.server.base();

    let output = run_script(
        &dir,
        &home,
        &[],
        &[("GRUBBY_HANDS_RELEASE_BASE", &base), ("PATH", &path_env)],
    );
    assert_ok(&output);
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(stdout.contains("via cargo"), "{stdout}");
    assert!(
        !home.join(".local/bin/grubby-hands").exists(),
        "failed release download must not leave a local binary"
    );
    let cargo_args = fs::read_to_string(home.join("cargo-args")).unwrap();
    assert!(
        cargo_args
            .contains("install --force --git https://github.com/mrckndt/grubby-hands --tag v0.4.0"),
        "resolved latest release tag must reach cargo fallback: {cargo_args}"
    );
    let paths = fixture.server.paths();
    assert!(
        paths.iter().any(|path| path == "/releases/latest"),
        "{paths:?}"
    );
    assert!(
        paths.iter().any(|path| path == "/releases/tag/v0.4.0"),
        "{paths:?}"
    );
    assert!(
        paths
            .iter()
            .any(|path| path
                == &format!("/releases/download/v0.4.0/grubby-hands-0.4.0-{target}.tar.gz")),
        "{paths:?}"
    );
}

fn write_stub(stub_bin: &Path, name: &str, body: &str) {
    fs::create_dir_all(stub_bin).unwrap();
    let path = stub_bin.join(name);
    fs::write(&path, body).unwrap();
    let mut permissions = fs::metadata(&path).unwrap().permissions();
    permissions.set_mode(0o755);
    fs::set_permissions(&path, permissions).unwrap();
}

#[test]
fn installer_falls_back_to_cargo_on_platform_without_release_asset() {
    let dir = TestDir::new("installer-unsupported-platform");
    let home = dir.join("home");
    fs::create_dir_all(&home).unwrap();
    let stub_bin = dir.join("stub-bin");
    write_recording_cargo(&stub_bin);
    write_stub(
        &stub_bin,
        "uname",
        "#!/bin/sh\ncase \"${1:-}\" in\n  -s) printf 'FreeBSD\\n' ;;\n  -m) printf 'amd64\\n' ;;\n  *) printf 'FreeBSD\\n' ;;\nesac\n",
    );
    let path_env = path_with(&stub_bin);
    let fixture = ReleaseFixture::new(dir.path(), "0.7.0", "x86_64-unknown-freebsd", false, false);
    let base = fixture.server.base();

    let output = run_script(
        &dir,
        &home,
        &["--version", "0.7.0"],
        &[("GRUBBY_HANDS_RELEASE_BASE", &base), ("PATH", &path_env)],
    );
    assert_ok(&output);
    let stdout = String::from_utf8_lossy(&output.stdout);
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(stdout.contains("via cargo"), "{stdout}");
    assert!(stderr.contains("no release build"), "{stderr}");
    let cargo_args = fs::read_to_string(home.join("cargo-args")).unwrap();
    assert!(
        cargo_args
            .contains("install --force --git https://github.com/mrckndt/grubby-hands --tag v0.7.0"),
        "{cargo_args}"
    );
    assert!(
        fixture.server.paths().is_empty(),
        "no release download may be attempted without a release asset: {:?}",
        fixture.server.paths()
    );
}

#[test]
fn installer_explains_missing_curl() {
    let Some(_target) = host_target() else {
        return;
    };
    let dir = TestDir::new("installer-missing-curl");
    let home = dir.join("home");
    fs::create_dir_all(&home).unwrap();
    // A PATH holding only the shell and uname, so curl cannot be found.
    let stub_bin = dir.join("stub-bin");
    fs::create_dir_all(&stub_bin).unwrap();
    for tool in ["sh", "uname"] {
        let real = ["/bin", "/usr/bin"]
            .iter()
            .map(|dir| Path::new(dir).join(tool))
            .find(|path| path.is_file())
            .expect("host provides sh and uname");
        std::os::unix::fs::symlink(real, stub_bin.join(tool)).unwrap();
    }
    let path_env = stub_bin.display().to_string();

    let output = run_script(&dir, &home, &[], &[("PATH", &path_env)]);
    assert_eq!(
        output.status.code(),
        Some(1),
        "stdout:\n{}\nstderr:\n{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(stderr.contains("curl is required"), "{stderr}");
    assert!(!home.join(".local/bin/grubby-hands").exists());
}
