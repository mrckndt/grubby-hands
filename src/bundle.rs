//! Destination locking, exact-name orphan recovery, ownership checks, crash-safe
//! staging/trash replacement, bundle file writing, and bundle assembly.

mod assemble;
pub(crate) mod metadata;
pub(crate) mod report;

pub(crate) use assemble::{CapturedPage, StagedBundle, stage_bundle, stage_file_only_bundle};

pub(crate) use metadata::AttachmentMetadata;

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

/// Whether `relative` is a non-empty relative path of normal components with no
/// backslash, `..`, `.`, or empty segments, and every component (including the
/// parent chain from `target_root`) is non-symlink with a regular file at the leaf.
fn is_safe_bundle_file(target_root: &Path, relative: &str) -> bool {
    if relative.is_empty() || relative.contains('\\') || relative.starts_with('/') {
        return false;
    }
    if !Path::new(relative).is_relative() {
        return false;
    }
    if !relative.split('/').all(|seg| {
        !seg.is_empty()
            && seg != "."
            && seg != ".."
            && Path::new(seg)
                .components()
                .all(|component| matches!(component, Component::Normal(_)))
    }) {
        return false;
    }
    let mut current = target_root.to_path_buf();
    let mut segments = relative.split('/').peekable();
    while let Some(segment) = segments.next() {
        current.push(segment);
        let Ok(meta) = fs::symlink_metadata(&current) else {
            return false;
        };
        if meta.file_type().is_symlink() {
            return false;
        }
        if segments.peek().is_none() {
            return meta.is_file();
        }
    }
    false
}

fn is_direct_attachment_path(relative: &str) -> bool {
    let mut parts = relative.split('/');
    if parts.next() != Some("attachments") {
        return false;
    }
    matches!((parts.next(), parts.next()), (Some(name), None) if !name.is_empty())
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
    #[serde(default)]
    extraction: Option<ExtractionProbe>,
    assets: Vec<AssetProbe>,
    #[serde(default)]
    attachments: Option<Vec<AssetProbe>>,
    #[serde(default)]
    discovered: Option<Vec<IgnoredAny>>,
    #[serde(default)]
    warnings: Vec<IgnoredAny>,
}

#[derive(Deserialize)]
struct ArtifactsProbe {
    raw: Option<String>,
}

#[derive(Deserialize)]
struct ExtractionProbe {
    mode: Option<String>,
}

impl OwnershipProbe {
    /// The raw artifact file the bundle must hold after checking the schema branch
    /// rules (page vs file-only on schema 4, legacy rules on schemas 1-3).
    fn raw_file(&self) -> Option<&str> {
        match self.schema_version {
            1 => Some(RAW_HTML_FILE),
            2 | 3 => match self.artifacts.as_ref()?.raw.as_deref()? {
                RAW_HTML_FILE => Some(RAW_HTML_FILE),
                RAW_MARKDOWN_FILE => Some(RAW_MARKDOWN_FILE),
                _ => None,
            },
            4 => {
                let mode = self.extraction.as_ref()?.mode.as_deref()?;
                let raw = self.artifacts.as_ref()?.raw.as_deref()?;
                let attachments = self.attachments.as_deref()?;
                match mode {
                    "main" | "full" | "fallback_full" | "source_markdown"
                        if raw == RAW_HTML_FILE || raw == RAW_MARKDOWN_FILE =>
                    {
                        Some(raw)
                    }
                    "source_document"
                        if raw
                            .strip_prefix("raw.")
                            .is_some_and(crate::filetypes::is_safe_raw_extension)
                            && self.assets.is_empty()
                            && attachments.is_empty()
                            && self
                                .discovered
                                .as_ref()
                                .is_some_and(|discovered| discovered.is_empty()) =>
                    {
                        Some(raw)
                    }
                    _ => None,
                }
            }
            _ => None,
        }
    }
}

#[derive(Deserialize)]
struct AssetProbe {
    path: String,
}

/// Warning count of an owned bundle at `target`, or `None` when it is not a tool-owned
/// complete or partial bundle for `normalized_source`. Every referenced artifact path
/// is checked component-by-component for non-symlink regular files (schemas 1-4).
fn owned_warning_count(target: &Path, normalized_source: &str) -> Option<u32> {
    if !is_safe_bundle_file(target, METADATA_FILE) {
        return None;
    }
    let text = fs::read_to_string(target.join(METADATA_FILE)).ok()?;
    let probe: OwnershipProbe = serde_json::from_str(&text).ok()?;
    let raw_file = probe.raw_file()?;
    if probe.status == EntryStatus::Failed
        || !is_safe_bundle_file(target, INDEX_FILE)
        || !is_safe_bundle_file(target, raw_file)
    {
        return None;
    }
    let source = naming::parse_http_url(&probe.source_url).ok()?;
    if naming::normalized_url_string(&source) != normalized_source {
        return None;
    }
    let assets_ok = probe
        .assets
        .iter()
        .all(|asset| is_safe_bundle_file(target, &asset.path));
    let attachments_ok = probe.attachments.as_ref().is_none_or(|list| {
        list.iter().all(|item| {
            is_safe_bundle_file(target, &item.path) && is_direct_attachment_path(&item.path)
        })
    });
    if assets_ok && attachments_ok {
        Some(probe.warnings.len() as u32)
    } else {
        None
    }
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

/// RAII owner of a staging directory: removes it on drop unless ownership of the
/// directory was transferred to a `StagedBundle` via `into_path`.
pub(crate) struct StagingWorkspace {
    path: PathBuf,
    active: bool,
}

impl StagingWorkspace {
    pub(crate) fn create(destination: &Path, bundle_name: &str) -> Result<Self, String> {
        let path = create_staging(destination, bundle_name)?;
        Ok(Self { path, active: true })
    }

    pub(crate) fn path(&self) -> &Path {
        &self.path
    }

    /// Transfer directory cleanup responsibility to the caller (the `StagedBundle`).
    pub(crate) fn into_path(mut self) -> PathBuf {
        self.active = false;
        self.path.clone()
    }
}

impl Drop for StagingWorkspace {
    fn drop(&mut self) {
        if self.active {
            remove_dir_best_effort(&self.path);
        }
    }
}

/// The raw artifact saved next to `index.md`: bundle file name and bytes, or `None`
/// bytes when already streamed into staging at `file`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct RawArtifact {
    pub file: String,
    pub bytes: Option<Vec<u8>>,
}

impl RawArtifact {
    /// HTML as fetched or rendered, saved as `raw.html`.
    pub(crate) fn html(bytes: Vec<u8>) -> Self {
        Self {
            file: RAW_HTML_FILE.to_string(),
            bytes: Some(bytes),
        }
    }

    /// Markdown as served, saved as `raw.md`.
    pub(crate) fn markdown(bytes: Vec<u8>) -> Self {
        Self {
            file: RAW_MARKDOWN_FILE.to_string(),
            bytes: Some(bytes),
        }
    }

    /// Raw file already streamed into staging under `file`.
    pub(crate) fn staged(file: impl Into<String>) -> Self {
        Self {
            file: file.into(),
            bytes: None,
        }
    }
}

/// Rename validated streamed attachment temp files into `staging/attachments/` and
/// sync the directory; removes `attachments/` if present and empty. Only non-empty
/// moves should be passed (lazy creation of `attachments/`).
pub(crate) fn place_staged_attachments(
    staging: &Path,
    moves: &[(PathBuf, String)],
) -> Result<(), String> {
    let attachments_dir = staging.join("attachments");
    if moves.is_empty() {
        if attachments_dir.exists() {
            let _ = fs::remove_dir(&attachments_dir);
        }
        return Ok(());
    }
    fs::create_dir(&attachments_dir)
        .or_else(|err| {
            if attachments_dir.is_dir() {
                Ok(())
            } else {
                Err(err)
            }
        })
        .map_err(|err| format!("failed to create {}: {err}", attachments_dir.display()))?;
    for (from, relative) in moves {
        let target = staging.join(relative);
        fs::rename(from, &target).map_err(|err| {
            format!(
                "failed to move {} to {}: {err}",
                from.display(),
                target.display()
            )
        })?;
    }
    sync_dir(&attachments_dir)
        .map_err(|err| format!("failed to sync {}: {err}", attachments_dir.display()))
}

/// Write and flush the raw page and assets into staging. Assets are written only when
/// non-empty. `index.md` and `metadata.json` follow at commit time.
fn write_staging_payload(
    staging: &Path,
    raw: &RawArtifact,
    files: &[AssetFile],
) -> Result<(), String> {
    if let Some(bytes) = &raw.bytes {
        write_synced_file(&staging.join(&raw.file), bytes)?;
    }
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
            attachments: vec![],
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
        metadata["schema_version"] = serde_json::json!(5);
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
        assert_eq!(super::metadata::METADATA_SCHEMA_VERSION, 4);
    }

    fn base_metadata_json(
        normalized: &str,
        schema: u32,
        mode: &str,
        raw: &str,
    ) -> serde_json::Value {
        serde_json::json!({
            "schema_version": schema,
            "tool_version": "0.2.3",
            "status": "complete",
            "source_url": normalized,
            "final_url": normalized,
            "http_status": 200,
            "fetched_at": "2026-12-24T12:00:00Z",
            "fetch": {"mode": "http", "browser": null, "render_reason": null},
            "extraction": {
                "mode": mode,
                "title": null,
                "byline": null,
                "site_name": null,
                "published_at": null
            },
            "artifacts": {"markdown": "index.md", "raw": raw},
            "assets": [],
            "attachments": [],
            "discovered": [],
            "warnings": []
        })
    }

    fn write_json_bundle(
        dest: &Path,
        name: &str,
        metadata: &serde_json::Value,
        extra_files: &[(&str, &[u8])],
    ) -> PathBuf {
        let target = dest.join(name);
        let _ = fs::remove_dir_all(&target);
        fs::create_dir_all(&target).unwrap();
        for (rel, bytes) in extra_files {
            let p = target.join(rel);
            fs::create_dir_all(p.parent().unwrap()).unwrap();
            let _ = fs::write(p, bytes);
        }
        fs::write(target.join("index.md"), b"# Index\n").unwrap();
        if !extra_files.iter().any(|(rel, _)| *rel == "raw.html") {
            fs::write(target.join("raw.html"), b"<html>raw</html>").unwrap();
        }
        fs::write(
            target.join("metadata.json"),
            serde_json::to_vec_pretty(metadata).unwrap(),
        )
        .unwrap();
        target
    }

    #[test]
    fn ownership_schema4_mutually_exclusive_page_and_file_only_branches() {
        let dir = TestDir::new("ownership-v4-branches");
        let dest = &dir.0;
        let normalized = "https://example.com/doc";
        let bundle_name = naming::bundle_name_for_url(&naming::parse_http_url(normalized).unwrap());
        let inspect = || inspect_target(dest, &bundle_name, normalized);

        // Valid schema 4 page bundle with and without attachments.
        let mut page = base_metadata_json(normalized, 4, "main", "raw.html");
        write_json_bundle(dest, &bundle_name, &page, &[]);
        assert_eq!(inspect(), TargetState::Owned { warnings: 0 });

        page["attachments"] = serde_json::json!([{
            "url": "https://example.com/a.pdf",
            "path": "attachments/a-12345678.pdf",
            "bytes": 3,
            "sha256": "ab",
            "media_type": null
        }]);
        write_json_bundle(
            dest,
            &bundle_name,
            &page,
            &[("attachments/a-12345678.pdf", b"pdf")],
        );
        assert_eq!(inspect(), TargetState::Owned { warnings: 0 });

        for mode in ["main", "full", "fallback_full", "source_markdown"] {
            let mut m = base_metadata_json(normalized, 4, mode, "raw.md");
            write_json_bundle(dest, &bundle_name, &m, &[("raw.md", b"# raw")]);
            // helper also writes raw.html but metadata names raw.md -> must be Owned.
            assert_eq!(inspect(), TargetState::Owned { warnings: 0 }, "mode {mode}");
            m["artifacts"]["raw"] = serde_json::json!("raw.pdf");
            write_json_bundle(
                dest,
                &bundle_name,
                &m,
                &[("raw.md", b"# raw"), ("raw.pdf", b"%PDF-")],
            );
            assert_eq!(
                inspect(),
                TargetState::Foreign,
                "page mode {mode} with raw.pdf"
            );
        }

        // Missing attachments key on schema 4 is foreign.
        let mut no_att = base_metadata_json(normalized, 4, "main", "raw.html");
        no_att.as_object_mut().unwrap().remove("attachments");
        write_json_bundle(dest, &bundle_name, &no_att, &[]);
        assert_eq!(inspect(), TargetState::Foreign, "missing attachments key");

        // Valid file-only bundles.
        for raw in ["raw.pdf", "raw.tar.gz", "raw.json", "raw.bin", "raw.svg"] {
            let m = base_metadata_json(normalized, 4, "source_document", raw);
            write_json_bundle(dest, &bundle_name, &m, &[(raw, b"bytes")]);
            assert_eq!(
                inspect(),
                TargetState::Owned { warnings: 0 },
                "file-only {raw}"
            );
        }

        // Unsafe or forbidden raw names on source_document (files exist on disk!).
        for raw in [
            "raw..pdf",
            "raw.a/b",
            "raw.html",
            "raw.htm",
            "raw.xhtml",
            "raw.md",
            "raw.PDF",
            "raw.pdf.",
            "raw.a-b",
        ] {
            let m = base_metadata_json(normalized, 4, "source_document", raw);
            write_json_bundle(dest, &bundle_name, &m, &[(raw, b"bytes")]);
            assert_eq!(inspect(), TargetState::Foreign, "unsafe raw {raw}");
        }

        // source_document with non-empty attachments/assets/discovered is foreign.
        let mut m = base_metadata_json(normalized, 4, "source_document", "raw.pdf");
        write_json_bundle(dest, &bundle_name, &m, &[("raw.pdf", b"%PDF")]);
        m["attachments"] = serde_json::json!([{"path": "attachments/a-12345678.pdf"}]);
        write_json_bundle(
            dest,
            &bundle_name,
            &m,
            &[("raw.pdf", b"%PDF"), ("attachments/a-12345678.pdf", b"x")],
        );
        assert_eq!(
            inspect(),
            TargetState::Foreign,
            "source_document non-empty attachments"
        );

        m["attachments"] = serde_json::json!([]);
        m["assets"] = serde_json::json!([{"path": "assets/a.png"}]);
        write_json_bundle(
            dest,
            &bundle_name,
            &m,
            &[("raw.pdf", b"%PDF"), ("assets/a.png", b"x")],
        );
        assert_eq!(
            inspect(),
            TargetState::Foreign,
            "source_document non-empty assets"
        );

        m["assets"] = serde_json::json!([]);
        m["discovered"] = serde_json::json!([{"url": "https://example.com/x"}]);
        write_json_bundle(dest, &bundle_name, &m, &[("raw.pdf", b"%PDF")]);
        assert_eq!(
            inspect(),
            TargetState::Foreign,
            "source_document non-empty discovered"
        );

        // Schemas 1, 2, 3 still owned; raw name rules per schema.
        for (schema, raw) in [
            (1, "raw.html"),
            (2, "raw.html"),
            (2, "raw.md"),
            (3, "raw.html"),
            (3, "raw.md"),
        ] {
            let m = base_metadata_json(normalized, schema, "main", raw);
            write_json_bundle(dest, &bundle_name, &m, &[(raw, b"raw")]);
            assert_eq!(
                inspect(),
                TargetState::Owned { warnings: 0 },
                "schema {schema} {raw}"
            );
        }
    }

    #[test]
    fn ownership_rejects_traversal_dot_segments_backslash_and_symlinks() {
        let dir = TestDir::new("ownership-paths");
        let dest = &dir.0;
        let normalized = "https://example.com/path-test";
        let bundle_name = naming::bundle_name_for_url(&naming::parse_http_url(normalized).unwrap());

        fs::write(dest.join("outside.png"), b"outside").unwrap();
        fs::create_dir_all(dest.join("outside-dir")).unwrap();
        fs::write(dest.join("outside-dir/x.png"), b"outside").unwrap();

        for schema in [1u32, 2, 3, 4] {
            let m = base_metadata_json(normalized, schema, "main", "raw.html");
            for bad in [
                "../outside.png",
                "/abs.png",
                "assets\\a.png",
                "./assets/a.png",
                "assets/./a.png",
                "assets//a.png",
                "assets/",
                "assets/missing.png",
            ] {
                let mut m = m.clone();
                m["assets"] = serde_json::json!([{"path": bad}]);
                write_json_bundle(dest, &bundle_name, &m, &[]);
                assert_eq!(
                    inspect_target(dest, &bundle_name, normalized),
                    TargetState::Foreign,
                    "schema {schema} bad asset path {bad}"
                );
            }
        }

        // Schema 4 attachment paths must be directly attachments/<filename> and safe.
        let mut m4 = base_metadata_json(normalized, 4, "main", "raw.html");
        for bad in [
            "other/a.pdf",
            "attachments/",
            "attachments/../x.pdf",
            "attachments/a/b.pdf",
        ] {
            m4["attachments"] = serde_json::json!([{"path": bad}]);
            write_json_bundle(dest, &bundle_name, &m4, &[(bad, b"x")]);
            assert_eq!(
                inspect_target(dest, &bundle_name, normalized),
                TargetState::Foreign,
                "attachment path {bad}"
            );
        }

        #[cfg(unix)]
        {
            use std::os::unix::fs::symlink;
            for schema in [1u32, 2, 3, 4] {
                // Symlink raw.html pointing inside bundle.
                let m = base_metadata_json(normalized, schema, "main", "raw.html");
                let target = write_json_bundle(dest, &bundle_name, &m, &[("real.html", b"real")]);
                fs::remove_file(target.join("raw.html")).unwrap();
                symlink("real.html", target.join("raw.html")).unwrap();
                assert_eq!(
                    inspect_target(dest, &bundle_name, normalized),
                    TargetState::Foreign,
                    "schema {schema} raw symlink inside"
                );

                // Symlink raw.html pointing outside bundle.
                fs::remove_file(target.join("raw.html")).unwrap();
                symlink(dest.join("outside.png"), target.join("raw.html")).unwrap();
                assert_eq!(
                    inspect_target(dest, &bundle_name, normalized),
                    TargetState::Foreign,
                    "schema {schema} raw symlink outside"
                );

                // Symlink asset file pointing to real file inside bundle.
                let mut m2 = m.clone();
                m2["assets"] = serde_json::json!([{"path": "assets/a.png"}]);
                write_json_bundle(dest, &bundle_name, &m2, &[("assets/real.png", b"real")]);
                symlink("real.png", target.join("assets/a.png")).unwrap();
                assert_eq!(
                    inspect_target(dest, &bundle_name, normalized),
                    TargetState::Foreign,
                    "schema {schema} asset symlink inside"
                );

                // Symlink parent assets/ directory pointing to real dir inside bundle.
                fs::remove_dir_all(target.join("assets")).unwrap();
                fs::create_dir_all(target.join("real-assets")).unwrap();
                fs::write(target.join("real-assets/a.png"), b"real").unwrap();
                symlink("real-assets", target.join("assets")).unwrap();
                assert_eq!(
                    inspect_target(dest, &bundle_name, normalized),
                    TargetState::Foreign,
                    "schema {schema} parent assets symlink"
                );

                // Symlink index.md and metadata.json.
                for fname in ["index.md", "metadata.json"] {
                    write_json_bundle(dest, &bundle_name, &m, &[]);
                    let backup = format!("real-{fname}");
                    fs::rename(target.join(fname), target.join(&backup)).unwrap();
                    symlink(&backup, target.join(fname)).unwrap();
                    assert_eq!(
                        inspect_target(dest, &bundle_name, normalized),
                        TargetState::Foreign,
                        "schema {schema} symlink {fname}"
                    );
                }
            }
            // Schema 4 symlinked attachments/ parent dir -> foreign.
            let mut m4 = base_metadata_json(normalized, 4, "main", "raw.html");
            m4["attachments"] = serde_json::json!([{"path": "attachments/a.pdf"}]);
            let target = write_json_bundle(dest, &bundle_name, &m4, &[]);
            fs::create_dir_all(dest.join("outside-att")).unwrap();
            fs::write(dest.join("outside-att/a.pdf"), b"x").unwrap();
            symlink("../outside-att", target.join("attachments")).unwrap();
            assert_eq!(
                inspect_target(dest, &bundle_name, normalized),
                TargetState::Foreign,
                "schema 4 attachments parent symlink"
            );
        }
    }

    #[test]
    fn staging_workspace_drop_cleans_unless_transferred() {
        let dir = TestDir::new("workspace-raii");
        let dest = &dir.0;
        let ws = StagingWorkspace::create(dest, "example.com-a-00000000").unwrap();
        let path = ws.path().to_path_buf();
        fs::write(path.join("partial.bin"), b"partial").unwrap();
        drop(ws);
        assert!(!path.exists(), "dropped workspace removes staging");

        let ws2 = StagingWorkspace::create(dest, "example.com-a-00000000").unwrap();
        let path2 = ws2.path().to_path_buf();
        let transferred = ws2.into_path();
        assert_eq!(transferred, path2);
        assert!(path2.exists(), "into_path transfers cleanup to caller");
        fs::remove_dir_all(&transferred).unwrap();

        let leftovers: Vec<_> = fs::read_dir(dest)
            .unwrap()
            .filter_map(Result::ok)
            .filter(|e| {
                e.file_name()
                    .to_string_lossy()
                    .starts_with(".grubby-hands.staging.")
            })
            .collect();
        assert!(leftovers.is_empty());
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
