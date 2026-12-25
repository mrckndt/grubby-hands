//! Capture report types shared by the library and `--json`.

use serde::{Deserialize, Serialize};

use super::metadata::{SCHEMA_VERSION, tool_version};
use crate::error::{EntryError, EntryErrorCode, EntryStatus, RunErrorCode, RunErrorInfo};

/// One URL's outcome in the run report.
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

/// Completed or partial capture report matching `--json` output.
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
