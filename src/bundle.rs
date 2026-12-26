//! Destination locking, exact-name orphan recovery, ownership checks, crash-safe
//! staging/trash replacement, bundle file writing, and bundle assembly.

mod assemble;
pub(crate) mod metadata;
pub(crate) mod report;

pub(crate) use assemble::{CapturedPage, StagedBundle, stage_bundle};

use std::fs::{self, File, OpenOptions};
use std::io::Write;
use std::path::{Component, Path, PathBuf};

use fs2::FileExt;

use serde::Deserialize;
use serde::de::IgnoredAny;

use crate::assets::AssetFile;
use crate::error::{EntryStatus, RunErrorCode};
use crate::naming::{
    self, INDEX_FILE, LOCK_FILE, METADATA_FILE, RAW_HTML_FILE, RAW_MARKDOWN_FILE,
    parse_staging_name, parse_trash_name,
};

/// A run-level failure detected while preparing the locked destination.
#[derive(Debug, Clone)]
pub(crate) struct LockFailure {
    pub code: RunErrorCode,
    pub message: String,
}

/// A held exclusive destination lock with a recovered destination directory.
pub(crate) struct LockedDestination {
    pub path: PathBuf,
    _lock_file: File,
}

/// Acquire the exclusive destination lock, then recover orphaned tool-owned entries.
///
/// This function blocks while waiting for another run's lock; callers should invoke
/// it from `spawn_blocking` or a dedicated thread.
pub(crate) fn lock_destination_blocking(path: &Path) -> Result<LockedDestination, LockFailure> {
    let unusable = |message: String| LockFailure {
        code: RunErrorCode::DestinationUnusable,
        message,
    };
    let lock_failed = |message: String| LockFailure {
        code: RunErrorCode::DestinationLockFailed,
        message,
    };

    if path.as_os_str().is_empty() {
        return Err(unusable("destination path is empty".to_string()));
    }
    if let Err(err) = fs::metadata(path)
        && err.kind() == std::io::ErrorKind::NotFound
    {
        fs::create_dir_all(path).map_err(|err| {
            unusable(format!(
                "destination {} could not be created: {err}",
                path.display()
            ))
        })?;
    }
    // One check covers a pre-existing, a just-created, and an inaccessible destination.
    match fs::metadata(path) {
        Ok(meta) if meta.is_dir() => {}
        Ok(_) => {
            return Err(unusable(format!(
                "destination {} exists but is not a directory",
                path.display()
            )));
        }
        Err(err) => {
            return Err(unusable(format!(
                "destination {} cannot be accessed: {err}",
                path.display()
            )));
        }
    }
    if let Err(err) = fs::read_dir(path) {
        return Err(unusable(format!(
            "destination {} cannot be accessed as a directory: {err}",
            path.display()
        )));
    }

    let lock_path = path.join(LOCK_FILE);
    let lock_file = match OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(&lock_path)
    {
        Ok(file) => file,
        Err(err) => {
            return Err(lock_failed(format!(
                "failed to create/open destination lock {}: {err}",
                lock_path.display()
            )));
        }
    };
    if let Err(err) = lock_file.lock_exclusive() {
        return Err(lock_failed(format!(
            "failed to lock destination lock {}: {err}",
            lock_path.display()
        )));
    }

    if let Err(message) = recover_orphans(path) {
        return Err(LockFailure {
            code: RunErrorCode::InternalError,
            message: format!("orphan recovery failed: {message}"),
        });
    }

    Ok(LockedDestination {
        path: path.to_path_buf(),
        _lock_file: lock_file,
    })
}

/// Remove or restore orphaned tool-owned entries under the destination lock.
fn recover_orphans(destination: &Path) -> Result<(), String> {
    let entries = fs::read_dir(destination).map_err(|err| {
        format!(
            "failed to read destination {}: {err}",
            destination.display()
        )
    })?;
    for entry in entries {
        let entry = match entry {
            Ok(entry) => entry,
            Err(err) => return Err(format!("failed to read destination entry: {err}")),
        };
        let file_name = entry.file_name();
        let Some(name) = file_name.to_str() else {
            continue;
        };
        let path = entry.path();
        let metadata = match fs::symlink_metadata(&path) {
            Ok(meta) => meta,
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => continue,
            Err(err) => return Err(format!("failed to inspect {}: {err}", path.display())),
        };
        let file_type = metadata.file_type();

        if parse_staging_name(name).is_some() {
            // Only real directories are removed; symlinks and other types are ignored.
            if file_type.is_dir() {
                fs::remove_dir_all(&path)
                    .map_err(|err| format!("failed to remove staging {}: {err}", path.display()))?;
            }
            continue;
        }
        if let Some(bundle_name) = parse_trash_name(name) {
            if file_type.is_dir() {
                let target = destination.join(bundle_name);
                let target_exists = match fs::symlink_metadata(&target) {
                    Ok(_) => true,
                    Err(err) if err.kind() == std::io::ErrorKind::NotFound => false,
                    Err(_) => true,
                };
                if target_exists {
                    fs::remove_dir_all(&path).map_err(|err| {
                        format!("failed to remove trash {}: {err}", path.display())
                    })?;
                } else {
                    fs::rename(&path, &target).map_err(|err| {
                        format!(
                            "failed to restore trash {} to {}: {err}",
                            path.display(),
                            target.display()
                        )
                    })?;
                }
            }
            continue;
        }
        // Everything else (including .grubby-hands.lock and non-matching .grubby-hands.*) is left untouched.
    }
    Ok(())
}

/// Ownership recognition result for a target bundle path.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum TargetState {
    Absent,
    Owned { warnings: u32 },
    Foreign,
}

fn is_normal_relative(path: &Path) -> bool {
    if path.as_os_str().is_empty() || path.is_absolute() {
        return false;
    }
    let mut any = false;
    for component in path.components() {
        match component {
            Component::Normal(_) => any = true,
            _ => return false,
        }
    }
    any
}

/// Inspect a target bundle directory for ownership by the tool for this normalized URL.
pub(crate) fn inspect_target(
    destination: &Path,
    bundle_name: &str,
    normalized_source: &str,
) -> TargetState {
    let target = destination.join(bundle_name);
    match fs::symlink_metadata(&target) {
        Ok(meta) if meta.file_type().is_dir() => {}
        // Symlinks and non-directories are never owned.
        Ok(_) => return TargetState::Foreign,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => return TargetState::Absent,
        Err(_) => return TargetState::Foreign,
    }
    owned_warning_count(&target, normalized_source).map_or(TargetState::Foreign, |warnings| {
        TargetState::Owned { warnings }
    })
}

/// The `metadata.json` fields ownership recognition reads; other fields are ignored.
#[derive(Deserialize)]
struct OwnershipProbe {
    schema_version: u32,
    status: EntryStatus,
    source_url: String,
    #[serde(default)]
    artifacts: Option<ArtifactsProbe>,
    assets: Vec<AssetProbe>,
    #[serde(default)]
    warnings: Vec<IgnoredAny>,
}

#[derive(Deserialize)]
struct ArtifactsProbe {
    raw: Option<String>,
}

impl OwnershipProbe {
    /// The raw artifact file the bundle must hold: always `raw.html` in schema 1; in
    /// schemas 2 and 3 the `raw.html` or `raw.md` named in `artifacts.raw`. `None` for any
    /// other schema or raw name.
    fn raw_file(&self) -> Option<&'static str> {
        match self.schema_version {
            1 => Some(RAW_HTML_FILE),
            2 | 3 => match self.artifacts.as_ref()?.raw.as_deref()? {
                RAW_HTML_FILE => Some(RAW_HTML_FILE),
                RAW_MARKDOWN_FILE => Some(RAW_MARKDOWN_FILE),
                _ => None,
            },
            _ => None,
        }
    }
}

#[derive(Deserialize)]
struct AssetProbe {
    path: String,
}

/// Warning count of an owned bundle at `target`, or `None` when it is not a tool-owned
/// complete or partial bundle for `normalized_source`.
fn owned_warning_count(target: &Path, normalized_source: &str) -> Option<u32> {
    let root = fs::canonicalize(target).ok()?;
    if !is_file_within(&root, &target.join(METADATA_FILE)) {
        return None;
    }
    let text = fs::read_to_string(target.join(METADATA_FILE)).ok()?;
    let probe: OwnershipProbe = serde_json::from_str(&text).ok()?;
    let raw_file = probe.raw_file()?;
    if probe.status == EntryStatus::Failed
        || ![INDEX_FILE, raw_file]
            .iter()
            .all(|name| is_file_within(&root, &target.join(name)))
    {
        return None;
    }
    let source = naming::parse_http_url(&probe.source_url).ok()?;
    if naming::normalized_url_string(&source) != normalized_source {
        return None;
    }
    let assets_inside = probe.assets.iter().all(|asset| {
        let relative = Path::new(&asset.path);
        is_normal_relative(relative) && is_file_within(&root, &target.join(relative))
    });
    assets_inside.then_some(probe.warnings.len() as u32)
}

/// Whether `path` resolves to a regular file inside the canonical directory `root`.
fn is_file_within(root: &Path, path: &Path) -> bool {
    fs::canonicalize(path).is_ok_and(|canon| canon.starts_with(root) && canon.is_file())
}

fn remove_dir_best_effort(path: &Path) {
    let _ = fs::remove_dir_all(path);
}

/// Create a private staging directory with an exact reserved name.
fn create_staging(destination: &Path, bundle_name: &str) -> Result<PathBuf, String> {
    for _ in 0..8 {
        let nonce = naming::nonce16();
        let path = destination.join(naming::staging_name(bundle_name, &nonce));
        match fs::create_dir(&path) {
            Ok(()) => return Ok(path),
            Err(err) if err.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(err) => {
                return Err(format!(
                    "failed to create staging directory {}: {err}",
                    path.display()
                ));
            }
        }
    }
    Err("failed to create a unique staging directory".to_string())
}

/// Sync a directory where the platform supports it; unsupported errors are ignored.
#[cfg(unix)]
fn sync_dir(path: &Path) -> std::io::Result<()> {
    match File::open(path).and_then(|dir| dir.sync_all()) {
        Ok(()) => Ok(()),
        Err(err)
            if matches!(
                err.kind(),
                std::io::ErrorKind::InvalidInput | std::io::ErrorKind::Unsupported
            ) =>
        {
            Ok(())
        }
        Err(err) => Err(err),
    }
}

/// Sync a directory where the platform supports it.
#[cfg(not(unix))]
fn sync_dir(_path: &Path) -> std::io::Result<()> {
    Ok(())
}

fn write_synced_file(path: &Path, bytes: &[u8]) -> Result<(), String> {
    let mut file =
        File::create(path).map_err(|err| format!("failed to create {}: {err}", path.display()))?;
    file.write_all(bytes)
        .map_err(|err| format!("failed to write {}: {err}", path.display()))?;
    file.sync_all()
        .map_err(|err| format!("failed to flush {}: {err}", path.display()))?;
    Ok(())
}

/// The raw page saved next to `index.md`: its bundle file name and exact bytes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct RawArtifact {
    pub file: &'static str,
    pub bytes: Vec<u8>,
}

impl RawArtifact {
    /// HTML as fetched or rendered, saved as `raw.html`.
    pub(crate) fn html(bytes: Vec<u8>) -> Self {
        Self {
            file: RAW_HTML_FILE,
            bytes,
        }
    }

    /// Markdown as served, saved as `raw.md`.
    pub(crate) fn markdown(bytes: Vec<u8>) -> Self {
        Self {
            file: RAW_MARKDOWN_FILE,
            bytes,
        }
    }
}

/// Write and flush the raw page and assets into staging. Assets are written only when
/// non-empty. `index.md` and `metadata.json` follow at commit time.
fn write_staging_payload(
    staging: &Path,
    raw: &RawArtifact,
    files: &[AssetFile],
) -> Result<(), String> {
    write_synced_file(&staging.join(raw.file), &raw.bytes)?;
    if !files.is_empty() {
        let assets_dir = staging.join("assets");
        fs::create_dir(&assets_dir)
            .map_err(|err| format!("failed to create {}: {err}", assets_dir.display()))?;
        for file in files {
            let target = staging.join(&file.path);
            if let Some(parent) = target.parent() {
                fs::create_dir_all(parent).map_err(|err| {
                    format!(
                        "failed to create asset directory {}: {err}",
                        parent.display()
                    )
                })?;
            }
            write_synced_file(&target, &file.bytes)?;
        }
        sync_dir(&assets_dir)
            .map_err(|err| format!("failed to sync {}: {err}", assets_dir.display()))?;
    }
    Ok(())
}

/// Write and flush `index.md` and `metadata.json` into staging, then persist the
/// directory entries themselves before staging is renamed into place.
fn write_staging_documents(
    staging: &Path,
    index_md: &str,
    metadata_json: &str,
) -> Result<(), String> {
    write_synced_file(&staging.join(INDEX_FILE), index_md.as_bytes())?;
    write_synced_file(&staging.join(METADATA_FILE), metadata_json.as_bytes())?;
    sync_dir(staging).map_err(|err| format!("failed to sync {}: {err}", staging.display()))?;
    Ok(())
}

/// Outcome of attempting to install a staged bundle at its target path.
#[derive(Debug, Clone, PartialEq, Eq)]
enum ReplaceOutcome {
    Committed,
    Collision,
    Failed(String),
}

fn trash_restore_detail(restored: bool) -> &'static str {
    if restored {
        "previous bundle restored"
    } else {
        "previous bundle remains in trash for next-run recovery"
    }
}

fn unique_trash_path(destination: &Path, bundle_name: &str) -> PathBuf {
    for _ in 0..8 {
        let candidate = destination.join(naming::trash_name(bundle_name, &naming::nonce16()));
        if fs::symlink_metadata(&candidate).is_err() {
            return candidate;
        }
    }
    destination.join(naming::trash_name(bundle_name, &naming::nonce16()))
}

/// Revalidate ownership and atomically swap staging into the target bundle path.
fn replace_staged_bundle(
    destination: &Path,
    bundle_name: &str,
    staging: &Path,
    normalized_source: &str,
) -> ReplaceOutcome {
    let target = destination.join(bundle_name);
    match inspect_target(destination, bundle_name, normalized_source) {
        TargetState::Foreign => {
            remove_dir_best_effort(staging);
            ReplaceOutcome::Collision
        }
        TargetState::Absent => {
            if let Err(err) = fs::rename(staging, &target) {
                remove_dir_best_effort(staging);
                return ReplaceOutcome::Failed(format!(
                    "failed to move staged bundle into {}: {err}",
                    target.display()
                ));
            }
            if let Err(err) = sync_dir(destination) {
                // Roll back the fresh install so no un-synced bundle is reported. If the
                // rollback rename fails too, the target is left alone: it holds a complete
                // bundle, and deleting a path in an unknown state is never safe.
                let detail = if fs::rename(&target, staging).is_ok() {
                    remove_dir_best_effort(staging);
                    "new bundle rolled back"
                } else {
                    "new bundle left in place"
                };
                return ReplaceOutcome::Failed(format!(
                    "failed to sync destination after bundle rename: {err} ({detail})"
                ));
            }
            ReplaceOutcome::Committed
        }
        TargetState::Owned { .. } => {
            let trash = unique_trash_path(destination, bundle_name);
            if let Err(err) = fs::rename(&target, &trash) {
                remove_dir_best_effort(staging);
                return ReplaceOutcome::Failed(format!(
                    "failed to move previous bundle to trash: {err}"
                ));
            }
            if let Err(err) = fs::rename(staging, &target) {
                let restored = fs::rename(&trash, &target).is_ok();
                remove_dir_best_effort(staging);
                let detail = trash_restore_detail(restored);
                return ReplaceOutcome::Failed(format!(
                    "failed to move staged bundle into place: {err} ({detail})"
                ));
            }
            if let Err(err) = sync_dir(destination) {
                // Try to restore the previous bundle. If the new bundle cannot be moved
                // out of the way, it stays at the target (never deleted) and the previous
                // bundle stays in trash, which next-run recovery then discards.
                let detail = if fs::rename(&target, staging).is_ok() {
                    let restored = fs::rename(&trash, &target).is_ok();
                    remove_dir_best_effort(staging);
                    trash_restore_detail(restored)
                } else {
                    "new bundle left in place; previous bundle remains in trash"
                };
                return ReplaceOutcome::Failed(format!(
                    "failed to sync destination after bundle swap: {err} ({detail})"
                ));
            }
            // Post-swap trash cleanup failure does not reverse the committed bundle;
            // the trash stays for next-run orphan recovery.
            let _ = fs::remove_dir_all(&trash);
            ReplaceOutcome::Committed
        }
    }
}

#[cfg(test)]
mod tests {
    use super::metadata::{Artifacts, BundleMetadata, ExtractionInfo, FetchInfo};
    use super::*;
    use crate::extract::ExtractionMode;
    use std::sync::atomic::{AtomicU64, Ordering};

    static COUNTER: AtomicU64 = AtomicU64::new(0);

    struct TestDir(PathBuf);
    impl TestDir {
        fn new(prefix: &str) -> Self {
            let root = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
                .join("target/unit-test-tmp")
                .join(format!(
                    "{prefix}-{}-{}",
                    std::process::id(),
                    COUNTER.fetch_add(1, Ordering::SeqCst)
                ));
            let _ = fs::remove_dir_all(&root);
            fs::create_dir_all(&root).unwrap();
            Self(root)
        }
    }
    impl Drop for TestDir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    fn sample_metadata(source_url: &str, status: EntryStatus) -> BundleMetadata {
        BundleMetadata {
            schema_version: 1,
            tool_version: "0.1.0".into(),
            status,
            source_url: source_url.into(),
            final_url: source_url.into(),
            http_status: Some(200),
            fetched_at: "2026-12-24T12:00:00Z".into(),
            fetch: FetchInfo::http(),
            extraction: ExtractionInfo {
                mode: ExtractionMode::Main,
                title: Some("Title".into()),
                byline: None,
                site_name: None,
                published_at: None,
            },
            artifacts: Artifacts {
                markdown: "index.md".into(),
                raw: "raw.html".into(),
            },
            assets: vec![],
            discovered: vec![],
            warnings: vec![],
        }
    }

    /// Stage every bundle file the way a commit does.
    fn write_staging_bundle(
        staging: &Path,
        index_md: &str,
        raw: &RawArtifact,
        metadata_json: &str,
        files: &[AssetFile],
    ) -> Result<(), String> {
        write_staging_payload(staging, raw, files)?;
        write_staging_documents(staging, index_md, metadata_json)
    }

    fn write_bundle(dest: &Path, name: &str, normalized: &str, status: EntryStatus) {
        let staging = create_staging(dest, name).unwrap();
        let metadata = sample_metadata(normalized, status);
        write_staging_payload(
            &staging,
            &RawArtifact::html(b"<html>raw</html>".to_vec()),
            &[],
        )
        .unwrap();
        write_staging_documents(
            &staging,
            "---\nsource_url: \"x\"\n---\n\n# Title\n",
            &serde_json::to_string_pretty(&metadata).unwrap(),
        )
        .unwrap();
        assert_eq!(
            replace_staged_bundle(dest, name, &staging, normalized),
            ReplaceOutcome::Committed
        );
    }

    #[test]
    fn orphan_recovery_removes_restores_and_leaves_other_entries_untouched() {
        let dir = TestDir::new("orphans");
        let dest = &dir.0;
        let bundle = "example.com-page-1a2b3c4d";
        let nonce = "0123456789abcdef";

        // Real staging directory -> removed.
        let staging = dest.join(naming::staging_name(bundle, nonce));
        fs::create_dir(&staging).unwrap();
        fs::write(staging.join("file"), b"x").unwrap();

        // Trash with missing target -> restored.
        let restored_name = "example.com-restored-1a2b3c4d";
        let trash_restore = dest.join(naming::trash_name(restored_name, nonce));
        fs::create_dir(&trash_restore).unwrap();
        fs::write(trash_restore.join("index.md"), b"old").unwrap();

        // Trash with existing target -> removed.
        let existing_name = "example.com-existing-1a2b3c4d";
        let target = dest.join(existing_name);
        fs::create_dir(&target).unwrap();
        let trash_existing = dest.join(naming::trash_name(existing_name, nonce));
        fs::create_dir(&trash_existing).unwrap();

        // Legacy root manifest and manifest temp files are ordinary untouched entries.
        let legacy_manifest = dest.join("grubby-hands-manifest.json");
        fs::write(&legacy_manifest, b"{\"legacy\":true}\n").unwrap();
        let manifest_tmp = dest.join(".grubby-hands.manifest.0123456789abcdef.tmp");
        fs::write(&manifest_tmp, b"{}").unwrap();

        // Lock file preserved; unrelated reserved and non-reserved entries untouched.
        let lock = dest.join(LOCK_FILE);
        fs::write(&lock, b"").unwrap();
        let other_reserved = dest.join(".grubby-hands.other");
        fs::write(&other_reserved, b"keep").unwrap();
        let non_matching_staging = dest.join(".grubby-hands.staging.short");
        fs::create_dir(&non_matching_staging).unwrap();
        let staging_file = dest.join(naming::staging_name("bad", nonce));
        fs::write(&staging_file, b"not a dir").unwrap();

        // Symlink named like staging -> never followed or removed.
        #[cfg(unix)]
        let symlink_staging = {
            use std::os::unix::fs::symlink;
            let link = dest.join(naming::staging_name("link", nonce));
            symlink(&target, &link).unwrap();
            link
        };

        recover_orphans(dest).unwrap();

        assert!(!staging.exists());
        assert!(!trash_restore.exists());
        assert!(dest.join(restored_name).join("index.md").exists());
        assert!(!trash_existing.exists());
        assert!(target.is_dir());
        assert!(legacy_manifest.is_file());
        assert_eq!(fs::read(&legacy_manifest).unwrap(), b"{\"legacy\":true}\n");
        assert!(manifest_tmp.is_file());
        assert_eq!(fs::read(&manifest_tmp).unwrap(), b"{}");
        assert!(lock.exists());
        assert!(other_reserved.exists());
        assert!(non_matching_staging.is_dir());
        assert!(staging_file.is_file());
        #[cfg(unix)]
        {
            assert!(fs::symlink_metadata(&symlink_staging).is_ok());
            assert!(
                !symlink_staging.exists()
                    || fs::symlink_metadata(&symlink_staging)
                        .unwrap()
                        .file_type()
                        .is_symlink()
            );
        }
    }

    #[test]
    fn ownership_detection_handles_valid_and_foreign_states() {
        let dir = TestDir::new("ownership");
        let dest = &dir.0;
        let normalized = "https://example.com/docs/page";
        let bundle_name = naming::bundle_name_for_url(&naming::parse_http_url(normalized).unwrap());
        assert_eq!(
            inspect_target(dest, &bundle_name, normalized),
            TargetState::Absent
        );

        write_bundle(dest, &bundle_name, normalized, EntryStatus::Complete);
        assert_eq!(
            inspect_target(dest, &bundle_name, normalized),
            TargetState::Owned { warnings: 0 }
        );

        // Metadata with fragment/case variant still matches normalized identity.
        let target = dest.join(&bundle_name);
        let mut metadata: serde_json::Value =
            serde_json::from_str(&fs::read_to_string(target.join("metadata.json")).unwrap())
                .unwrap();
        metadata["source_url"] =
            serde_json::Value::String("HTTPS://Example.com:443/docs/page#frag".into());
        fs::write(
            target.join("metadata.json"),
            serde_json::to_vec(&metadata).unwrap(),
        )
        .unwrap();
        assert_eq!(
            inspect_target(dest, &bundle_name, normalized),
            TargetState::Owned { warnings: 0 }
        );

        // Wrong normalized URL is foreign.
        metadata["source_url"] = serde_json::Value::String("https://example.com/other".into());
        fs::write(
            target.join("metadata.json"),
            serde_json::to_vec(&metadata).unwrap(),
        )
        .unwrap();
        assert_eq!(
            inspect_target(dest, &bundle_name, normalized),
            TargetState::Foreign
        );

        // Schema 2 requires the raw file its artifacts name.
        metadata["source_url"] = serde_json::Value::String(normalized.into());
        metadata["schema_version"] = serde_json::json!(2);
        let set_raw = |metadata: &mut serde_json::Value, raw: &str| {
            metadata["artifacts"]["raw"] = serde_json::Value::String(raw.into());
            fs::write(
                target.join("metadata.json"),
                serde_json::to_vec(&*metadata).unwrap(),
            )
            .unwrap();
        };
        set_raw(&mut metadata, "raw.html");
        assert_eq!(
            inspect_target(dest, &bundle_name, normalized),
            TargetState::Owned { warnings: 0 }
        );
        set_raw(&mut metadata, "raw.md");
        assert_eq!(
            inspect_target(dest, &bundle_name, normalized),
            TargetState::Foreign
        );
        fs::write(target.join("raw.md"), b"# Raw").unwrap();
        assert_eq!(
            inspect_target(dest, &bundle_name, normalized),
            TargetState::Owned { warnings: 0 }
        );
        set_raw(&mut metadata, "metadata.json");
        assert_eq!(
            inspect_target(dest, &bundle_name, normalized),
            TargetState::Foreign
        );
        metadata["artifacts"] = serde_json::json!({"markdown": "index.md"});
        fs::write(
            target.join("metadata.json"),
            serde_json::to_vec(&metadata).unwrap(),
        )
        .unwrap();
        assert_eq!(
            inspect_target(dest, &bundle_name, normalized),
            TargetState::Foreign
        );

        // Unsupported schema is foreign.
        metadata["schema_version"] = serde_json::json!(4);
        set_raw(&mut metadata, "raw.html");
        assert_eq!(
            inspect_target(dest, &bundle_name, normalized),
            TargetState::Foreign
        );

        // Failed status is foreign.
        metadata["schema_version"] = serde_json::json!(1);
        metadata["status"] = serde_json::Value::String("failed".into());
        fs::write(
            target.join("metadata.json"),
            serde_json::to_vec(&metadata).unwrap(),
        )
        .unwrap();
        assert_eq!(
            inspect_target(dest, &bundle_name, normalized),
            TargetState::Foreign
        );

        // Missing required file is foreign.
        metadata["status"] = serde_json::Value::String("partial".into());
        metadata["warnings"] = serde_json::json!([{"code":"render_skipped","message":"kept"}]);
        metadata["assets"] = serde_json::json!([{"path":"assets/missing.png"}]);
        fs::write(
            target.join("metadata.json"),
            serde_json::to_vec(&metadata).unwrap(),
        )
        .unwrap();
        assert_eq!(
            inspect_target(dest, &bundle_name, normalized),
            TargetState::Foreign
        );

        // Asset path escaping the bundle is rejected.
        fs::create_dir_all(target.join("assets")).unwrap();
        fs::write(target.join("assets/a.png"), b"png").unwrap();
        metadata["assets"] = serde_json::json!([{"path":"assets/a.png"}]);
        fs::write(
            target.join("metadata.json"),
            serde_json::to_vec(&metadata).unwrap(),
        )
        .unwrap();
        assert_eq!(
            inspect_target(dest, &bundle_name, normalized),
            TargetState::Owned { warnings: 1 }
        );
        metadata["assets"] = serde_json::json!([{"path":"../escape.png"}]);
        fs::write(
            target.join("metadata.json"),
            serde_json::to_vec(&metadata).unwrap(),
        )
        .unwrap();
        assert_eq!(
            inspect_target(dest, &bundle_name, normalized),
            TargetState::Foreign
        );

        // Symlink target is foreign.
        let link_name = format!("{bundle_name}-link");
        #[cfg(unix)]
        {
            use std::os::unix::fs::symlink;
            symlink(&target, dest.join(&link_name)).unwrap();
            assert_eq!(
                inspect_target(dest, &link_name, normalized),
                TargetState::Foreign
            );
        }
        let _ = link_name;
    }

    #[test]
    fn replacement_keeps_old_bundle_on_collision_and_replaces_owned_atomically() {
        let dir = TestDir::new("replace");
        let dest = &dir.0;
        let normalized = "https://example.com/page";
        let bundle_name = naming::bundle_name_for_url(&naming::parse_http_url(normalized).unwrap());

        // Foreign directory at target: collision leaves it untouched and removes staging.
        fs::create_dir(dest.join(&bundle_name)).unwrap();
        fs::write(dest.join(&bundle_name).join("user-file.txt"), b"mine").unwrap();
        let staging = create_staging(dest, &bundle_name).unwrap();
        let metadata = sample_metadata(normalized, EntryStatus::Complete);
        write_staging_bundle(
            &staging,
            "md",
            &RawArtifact::html(b"raw".to_vec()),
            &serde_json::to_string(&metadata).unwrap(),
            &[],
        )
        .unwrap();
        assert_eq!(
            replace_staged_bundle(dest, &bundle_name, &staging, normalized),
            ReplaceOutcome::Collision
        );
        assert!(!staging.exists());
        assert_eq!(
            fs::read(dest.join(&bundle_name).join("user-file.txt")).unwrap(),
            b"mine"
        );
        fs::remove_dir_all(dest.join(&bundle_name)).unwrap();

        // Owned target is replaced; new content wins; no trash left.
        write_bundle(dest, &bundle_name, normalized, EntryStatus::Complete);
        fs::write(dest.join(&bundle_name).join("index.md"), b"old-index").unwrap();
        let staging = create_staging(dest, &bundle_name).unwrap();
        write_staging_bundle(
            &staging,
            "new-index",
            &RawArtifact::html(b"new-raw".to_vec()),
            &serde_json::to_string(&metadata).unwrap(),
            &[],
        )
        .unwrap();
        assert_eq!(
            replace_staged_bundle(dest, &bundle_name, &staging, normalized),
            ReplaceOutcome::Committed
        );
        assert_eq!(
            fs::read_to_string(dest.join(&bundle_name).join("index.md")).unwrap(),
            "new-index"
        );
        let leftover_trash: Vec<_> = fs::read_dir(dest)
            .unwrap()
            .filter_map(Result::ok)
            .filter(|e| {
                e.file_name()
                    .to_string_lossy()
                    .starts_with(".grubby-hands.trash.")
            })
            .collect();
        assert!(leftover_trash.is_empty());
        assert_eq!(super::metadata::METADATA_SCHEMA_VERSION, 3);
    }

    #[test]
    fn lock_destination_creates_and_detects_unusable_and_lock_failure() {
        let dir = TestDir::new("lock");
        let dest = dir.0.join("new-dest");
        let locked = lock_destination_blocking(&dest).unwrap();
        assert!(dest.is_dir());
        assert!(dest.join(LOCK_FILE).is_file());
        drop(locked);

        // Regular file destination -> destination_unusable.
        let file_dest = dir.0.join("file");
        fs::write(&file_dest, b"x").unwrap();
        let err = lock_destination_blocking(&file_dest).err().unwrap();
        assert_eq!(err.code, RunErrorCode::DestinationUnusable);

        // Directory occupying .grubby-hands.lock -> destination_lock_failed.
        let blocked = dir.0.join("blocked");
        fs::create_dir(&blocked).unwrap();
        fs::create_dir(blocked.join(LOCK_FILE)).unwrap();
        let err = lock_destination_blocking(&blocked).err().unwrap();
        assert_eq!(err.code, RunErrorCode::DestinationLockFailed);

        // Destination that cannot be created because parent is a file -> unusable.
        let under_file = file_dest.join("child");
        let err = lock_destination_blocking(&under_file).err().unwrap();
        assert_eq!(err.code, RunErrorCode::DestinationUnusable);
    }
}
