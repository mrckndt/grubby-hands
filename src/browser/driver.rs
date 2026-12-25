//! Playwright driver bootstrap for binaries that ship without one.
//!
//! playwright-rs looks for its Node driver at the directory its build script
//! recorded, then in the per-user cache at
//! `<cache>/playwright-rust/<version>/playwright-<version>-<platform>-node<node>`.
//! A release binary runs on machines where the recorded build directory does
//! not exist, so `install-browser` assembles the driver into that user cache the
//! same way the crate's build script does: the pinned `playwright-core` npm
//! tarball plus the pinned Node.js binary, both checked against their published
//! digests. Capture never calls this.

use std::io;
use std::path::{Path, PathBuf};
use std::time::Duration;

use base64::Engine as _;
use sha2::Digest as _;

/// Must equal `playwright_rs::PLAYWRIGHT_VERSION`; the pins below belong to it.
/// On a playwright-rs upgrade, copy the new pins from its `driver_urls.rs`.
const PLAYWRIGHT_CORE_VERSION: &str = "1.65.2";
/// npm `dist.integrity` of `playwright-core@PLAYWRIGHT_CORE_VERSION`.
const PLAYWRIGHT_CORE_INTEGRITY: &str = "sha512-aHu9F46Mx5ha9iiB+VLZMUUtex3PBw4am9MHptc0IXaJhz++6YXsH96eEyThwCwMkIUiB8TdZcwXqnb3xKDzmA==";
/// Node.js runtime playwright-rs pairs with this Playwright version.
const NODE_VERSION: &str = "26.13.1";

/// One downloadable Node build: Playwright platform id, Node dist triple, and
/// the archive's SHA-256 from `SHASUMS256.txt`.
struct NodeBuild {
    platform: &'static str,
    triple: &'static str,
    sha256: &'static str,
}

const NODE_BUILDS: [NodeBuild; 4] = [
    NodeBuild {
        platform: "mac-arm64",
        triple: "darwin-arm64",
        sha256: "aec2514ea1ceb2ba52455e9ec65986f6749a06dd759e5db2a72e6889668c9735",
    },
    NodeBuild {
        platform: "mac",
        triple: "darwin-x64",
        sha256: "82bb96078a24ca50b9c9a38f2379e6be6d87171fcd400fc14c8934b3bce96e2f",
    },
    NodeBuild {
        platform: "linux",
        triple: "linux-x64",
        sha256: "518674de2b621728a5e4486f5fb3b7d2900bb3cc4aa97969edaa463db99f9778",
    },
    NodeBuild {
        platform: "linux-arm64",
        triple: "linux-arm64",
        sha256: "80a330b35415382878df18d41afbd106ea89bfb3be0087d6608e289a14c5cc7d",
    },
];

/// Upper bound for each driver download (the Node archive is tens of MB).
const DOWNLOAD_TIMEOUT: Duration = Duration::from_secs(600);

/// Download and assemble the driver into the user cache unless it is already
/// there. Returns the driver directory.
pub(super) async fn install() -> Result<PathBuf, String> {
    if PLAYWRIGHT_CORE_VERSION != playwright_rs::PLAYWRIGHT_VERSION {
        return Err(format!(
            "this build pins Playwright driver {PLAYWRIGHT_CORE_VERSION} but playwright-rs expects {}",
            playwright_rs::PLAYWRIGHT_VERSION
        ));
    }
    let build = host_node_build().ok_or_else(|| {
        format!(
            "no Playwright driver download for {} {}; build grubby-hands from source instead",
            std::env::consts::OS,
            std::env::consts::ARCH
        )
    })?;
    let cache_root = dirs::cache_dir()
        .ok_or_else(|| "could not determine the user cache directory".to_string())?;
    let target = driver_dir(&cache_root, build.platform);
    if driver_complete(&target) {
        return Ok(target);
    }

    eprintln!(
        "Downloading the Playwright driver {PLAYWRIGHT_CORE_VERSION} (Node {NODE_VERSION}) into {}",
        target.display()
    );
    let client = reqwest::Client::builder()
        .timeout(DOWNLOAD_TIMEOUT)
        .build()
        .map_err(|err| format!("failed to build HTTP client: {err}"))?;
    let core_url = format!(
        "https://registry.npmjs.org/playwright-core/-/playwright-core-{PLAYWRIGHT_CORE_VERSION}.tgz"
    );
    let core = download(&client, &core_url).await?;
    check_digest(
        &core_url,
        PLAYWRIGHT_CORE_INTEGRITY,
        &sha512_integrity(&core),
    )?;
    let node_url = format!(
        "https://nodejs.org/dist/v{NODE_VERSION}/node-v{NODE_VERSION}-{}.tar.gz",
        build.triple
    );
    let node = download(&client, &node_url).await?;
    check_digest(&node_url, build.sha256, &sha256_hex(&node))?;

    let triple = build.triple;
    let dir = target.clone();
    tokio::task::spawn_blocking(move || assemble(&dir, &core, &node, triple))
        .await
        .map_err(|err| format!("driver assembly task failed: {err}"))?
        .map_err(|err| format!("failed to assemble the Playwright driver: {err}"))?;
    Ok(target)
}

fn host_node_build() -> Option<&'static NodeBuild> {
    let platform = match (std::env::consts::OS, std::env::consts::ARCH) {
        ("macos", "aarch64") => "mac-arm64",
        ("macos", "x86_64") => "mac",
        ("linux", "x86_64") => "linux",
        ("linux", "aarch64") => "linux-arm64",
        _ => return None,
    };
    NODE_BUILDS.iter().find(|build| build.platform == platform)
}

fn driver_dir_name(platform: &str) -> String {
    format!("playwright-{PLAYWRIGHT_CORE_VERSION}-{platform}-node{NODE_VERSION}")
}

/// The user-cache driver directory playwright-rs probes at runtime.
fn driver_dir(cache_root: &Path, platform: &str) -> PathBuf {
    cache_root
        .join("playwright-rust")
        .join(PLAYWRIGHT_CORE_VERSION)
        .join(driver_dir_name(platform))
}

fn driver_complete(dir: &Path) -> bool {
    dir.join("node").is_file() && dir.join("package").join("cli.js").is_file()
}

async fn download(client: &reqwest::Client, url: &str) -> Result<Vec<u8>, String> {
    let response = client
        .get(url)
        .send()
        .await
        .and_then(reqwest::Response::error_for_status)
        .map_err(|err| format!("download of {url} failed: {err}"))?;
    let body = response
        .bytes()
        .await
        .map_err(|err| format!("reading {url} failed: {err}"))?;
    Ok(body.to_vec())
}

fn sha512_integrity(bytes: &[u8]) -> String {
    format!(
        "sha512-{}",
        base64::engine::general_purpose::STANDARD.encode(sha2::Sha512::digest(bytes))
    )
}

fn sha256_hex(bytes: &[u8]) -> String {
    sha2::Sha256::digest(bytes)
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

fn check_digest(url: &str, expected: &str, actual: &str) -> Result<(), String> {
    if expected == actual {
        Ok(())
    } else {
        Err(format!(
            "download of {url} does not match its pinned digest: expected {expected}, got {actual}"
        ))
    }
}

/// Unpack both archives into a sibling staging directory and rename it into
/// place, so an interrupted run never leaves a half-populated driver behind.
fn assemble(target: &Path, core_tgz: &[u8], node_tgz: &[u8], triple: &str) -> io::Result<()> {
    let parent = target
        .parent()
        .ok_or_else(|| io::Error::other("driver directory has no parent"))?;
    std::fs::create_dir_all(parent)?;
    let name = target
        .file_name()
        .ok_or_else(|| io::Error::other("driver directory has no name"))?
        .to_string_lossy();
    let staging = parent.join(format!(".{name}.partial-{}", std::process::id()));
    // A leftover from an earlier interrupted run is safe to discard.
    let _ = std::fs::remove_dir_all(&staging);
    std::fs::create_dir_all(&staging)?;

    let unpacked = unpack_core(core_tgz, &staging)
        .and_then(|()| unpack_node(node_tgz, triple, &staging))
        .and_then(|()| {
            if driver_complete(&staging) {
                Ok(())
            } else {
                Err(io::Error::other(
                    "assembled driver is missing node or package/cli.js",
                ))
            }
        });
    if let Err(err) = unpacked {
        let _ = std::fs::remove_dir_all(&staging);
        return Err(err);
    }
    match std::fs::rename(&staging, target) {
        Ok(()) => Ok(()),
        // A concurrent install finished first; its driver is equally good.
        Err(_) if driver_complete(target) => {
            let _ = std::fs::remove_dir_all(&staging);
            Ok(())
        }
        Err(err) => {
            let _ = std::fs::remove_dir_all(&staging);
            Err(err)
        }
    }
}

/// Extract the npm tarball's `package/` tree into `dest/package/`.
fn unpack_core(tgz: &[u8], dest: &Path) -> io::Result<()> {
    let mut archive = tar::Archive::new(flate2::read::GzDecoder::new(tgz));
    for entry in archive.entries()? {
        let mut entry = entry?;
        if entry.path()?.starts_with("package") {
            // unpack_in refuses paths that escape `dest`.
            entry.unpack_in(dest)?;
        }
    }
    Ok(())
}

/// Extract `bin/node` and Node's LICENSE from the Node dist archive.
fn unpack_node(tgz: &[u8], triple: &str, dest: &Path) -> io::Result<()> {
    let root = PathBuf::from(format!("node-v{NODE_VERSION}-{triple}"));
    let exe = root.join("bin").join("node");
    let license = root.join("LICENSE");
    let mut archive = tar::Archive::new(flate2::read::GzDecoder::new(tgz));
    for entry in archive.entries()? {
        let mut entry = entry?;
        let path = entry.path()?.into_owned();
        if path == exe {
            let node = dest.join("node");
            entry.unpack(&node)?;
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt as _;
                std::fs::set_permissions(&node, std::fs::Permissions::from_mode(0o755))?;
            }
        } else if path == license {
            entry.unpack(dest.join("LICENSE"))?;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pinned_driver_matches_playwright_rs() {
        assert_eq!(PLAYWRIGHT_CORE_VERSION, playwright_rs::PLAYWRIGHT_VERSION);
    }

    #[test]
    fn driver_dir_follows_playwright_rs_user_cache_layout() {
        assert_eq!(
            driver_dir(Path::new("/cache"), "mac-arm64"),
            Path::new("/cache/playwright-rust/1.65.2/playwright-1.65.2-mac-arm64-node26.13.1")
        );
    }

    #[test]
    fn driver_dir_name_matches_the_driver_playwright_rs_resolves() {
        // Catches a playwright-rs upgrade that changes the Node pin: the build's
        // own driver directory carries the name the runtime cache lookup expects.
        if std::env::var_os("PLAYWRIGHT_DRIVER_PATH").is_some() {
            return;
        }
        let (Some(build), Ok((node, _))) = (
            host_node_build(),
            playwright_rs::server::driver::get_driver_executable(),
        ) else {
            return;
        };
        let resolved = node.parent().and_then(Path::file_name);
        assert_eq!(
            resolved.map(|name| name.to_string_lossy().into_owned()),
            Some(driver_dir_name(build.platform))
        );
    }

    #[test]
    fn digest_check_rejects_mismatch() {
        let bytes = b"driver";
        assert!(check_digest("u", &sha256_hex(bytes), &sha256_hex(bytes)).is_ok());
        let err = check_digest("u", &sha256_hex(b"other"), &sha256_hex(bytes)).unwrap_err();
        assert!(err.contains("does not match its pinned digest"), "{err}");
        assert!(sha512_integrity(bytes).starts_with("sha512-"));
    }
}
