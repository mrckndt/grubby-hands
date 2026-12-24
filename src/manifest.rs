//! Run report types shared by the library and `--json`, and atomic manifest writing.

use std::fs::{self, File, OpenOptions};
use std::io::Write;
use std::path::Path;

use serde::{Deserialize, Serialize};

use crate::error::{EntryError, EntryErrorCode, EntryStatus, RunErrorCode, RunErrorInfo};
use crate::metadata::{SCHEMA_VERSION, tool_version};
use crate::naming::{MANIFEST_FILE, manifest_temp_name, nonce16};

/// One URL's outcome in the run report and destination manifest.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CaptureEntry {
    /// URL string supplied by the caller.
    pub source_url: String,
    /// Absolute final URL when known.
    pub final_url: Option<String>,
    /// Finalized per-URL status.
    pub status: EntryStatus,
    /// Destination-relative bundle directory if a bundle exists after the run.
    pub bundle: Option<String>,
    /// True only when `status` is failed and `bundle` is an untouched prior owned bundle.
    pub retained: bool,
    /// Warning count from the referenced bundle metadata, or 0 when `bundle` is null.
    pub warnings: u32,
    /// Structured per-URL error when failed.
    pub error: Option<EntryError>,
}

impl CaptureEntry {
    /// Create a failed entry with no bundle.
    pub(crate) fn failed(
        source_url: impl Into<String>,
        final_url: Option<String>,
        error: EntryError,
    ) -> Self {
        Self {
            source_url: source_url.into(),
            final_url,
            status: EntryStatus::Failed,
            bundle: None,
            retained: false,
            warnings: 0,
            error: Some(error),
        }
    }

    /// Create a failed entry retaining a prior owned bundle.
    pub(crate) fn failed_retained(
        source_url: impl Into<String>,
        final_url: Option<String>,
        bundle: String,
        warnings: u32,
        error: EntryError,
    ) -> Self {
        Self {
            source_url: source_url.into(),
            final_url,
            status: EntryStatus::Failed,
            bundle: Some(bundle),
            retained: true,
            warnings,
            error: Some(error),
        }
    }

    /// Create a completed entry for a new bundle.
    pub(crate) fn bundled(
        source_url: impl Into<String>,
        final_url: String,
        status: EntryStatus,
        bundle: String,
        warnings: u32,
    ) -> Self {
        Self {
            source_url: source_url.into(),
            final_url: Some(final_url),
            status,
            bundle: Some(bundle),
            retained: false,
            warnings,
            error: None,
        }
    }

    /// Create a preflight collision entry (no final URL, no bundle).
    pub(crate) fn collision(source_url: impl Into<String>) -> Self {
        Self::failed(
            source_url,
            None,
            EntryError::new(
                EntryErrorCode::Collision,
                "target bundle path exists and is not a tool-owned bundle for this URL",
            ),
        )
    }
}

/// Completed or partial run report matching `grubby-hands-manifest.json` and `--json` output.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CaptureReport {
    /// Schema version (1).
    pub schema_version: u32,
    /// Tool version.
    pub tool_version: String,
    /// Lexically normalized destination display string.
    pub destination: String,
    /// UTC RFC 3339 run start timestamp.
    pub started_at: String,
    /// UTC RFC 3339 run finish timestamp.
    pub finished_at: String,
    /// Null for completed runs; set on run-level failure reports.
    pub error: Option<RunErrorInfo>,
    /// Per-URL entries in first-occurrence request order.
    pub entries: Vec<CaptureEntry>,
}

impl CaptureReport {
    pub(crate) fn new(
        destination: String,
        started_at: String,
        finished_at: String,
        error: Option<RunErrorInfo>,
        entries: Vec<CaptureEntry>,
    ) -> Self {
        Self {
            schema_version: SCHEMA_VERSION,
            tool_version: tool_version(),
            destination,
            started_at,
            finished_at,
            error,
            entries,
        }
    }
}

/// Serialize a report as pretty JSON with a trailing newline.
pub(crate) fn report_json(report: &CaptureReport) -> Result<String, String> {
    let mut text = serde_json::to_string_pretty(report)
        .map_err(|err| format!("failed to serialize manifest: {err}"))?;
    text.push('\n');
    Ok(text)
}

/// Sync a directory where the platform supports it; unsupported errors are ignored.
#[cfg(unix)]
pub(crate) fn sync_dir(path: &Path) -> std::io::Result<()> {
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
pub(crate) fn sync_dir(_path: &Path) -> std::io::Result<()> {
    Ok(())
}

/// Atomically replace `<destination>/grubby-hands-manifest.json` via a temp file and rename.
pub(crate) fn write_manifest_atomic(
    destination: &Path,
    report: &CaptureReport,
) -> Result<(), String> {
    let bytes = report_json(report)?;
    let final_path = destination.join(MANIFEST_FILE);
    let mut temp_path = None;
    let mut file = None;
    let mut last_error = String::new();
    for _ in 0..8 {
        let candidate = destination.join(manifest_temp_name(&nonce16()));
        match OpenOptions::new()
            .create_new(true)
            .write(true)
            .open(&candidate)
        {
            Ok(opened) => {
                temp_path = Some(candidate);
                file = Some(opened);
                break;
            }
            Err(err) if err.kind() == std::io::ErrorKind::AlreadyExists => {
                last_error = err.to_string();
                continue;
            }
            Err(err) => {
                return Err(format!(
                    "failed to create manifest temp file in {}: {err}",
                    destination.display()
                ));
            }
        }
    }
    let Some(temp_path) = temp_path else {
        return Err(format!(
            "failed to create a unique manifest temp file: {last_error}"
        ));
    };
    let Some(mut file) = file else {
        return Err("failed to open manifest temp file".to_string());
    };
    let write_result = (|| -> std::io::Result<()> {
        file.write_all(bytes.as_bytes())?;
        file.sync_all()?;
        Ok(())
    })();
    drop(file);
    if let Err(err) = write_result {
        let _ = fs::remove_file(&temp_path);
        return Err(format!("failed to write manifest temp file: {err}"));
    }
    if let Err(err) = fs::rename(&temp_path, &final_path) {
        let _ = fs::remove_file(&temp_path);
        return Err(format!("failed to replace manifest: {err}"));
    }
    if let Err(err) = sync_dir(destination) {
        return Err(format!(
            "failed to sync destination after manifest write: {err}"
        ));
    }
    Ok(())
}

/// Construct a partial report carrying a run-level error.
pub(crate) fn partial_report(
    destination: &str,
    started_at: &str,
    finished_at: &str,
    code: RunErrorCode,
    message: &str,
    entries: Vec<CaptureEntry>,
) -> CaptureReport {
    CaptureReport::new(
        destination.to_string(),
        started_at.to_string(),
        finished_at.to_string(),
        Some(RunErrorInfo {
            code,
            message: message.to_string(),
        }),
        entries,
    )
}
