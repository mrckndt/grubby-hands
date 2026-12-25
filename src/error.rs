//! Stable error, warning, status, and report types shared by the library and CLI.

use serde::{Deserialize, Serialize};
use std::fmt;

use crate::bundle::report::CaptureReport;

/// Stable per-URL error codes recorded in capture report entries.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EntryErrorCode {
    HttpStatus,
    HttpRequestFailed,
    RetryAfterTooLong,
    TooManyRedirects,
    NonHttpUrl,
    CredentialsInUrl,
    UnsupportedMediaType,
    BodyTooLarge,
    NoUsableContent,
    RenderRequired,
    BrowserMissing,
    BrowserCaptureFailed,
    Collision,
    BundleAssemblyFailed,
}

impl EntryErrorCode {
    /// The stable snake_case wire name of this code.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::HttpStatus => "http_status",
            Self::HttpRequestFailed => "http_request_failed",
            Self::RetryAfterTooLong => "retry_after_too_long",
            Self::TooManyRedirects => "too_many_redirects",
            Self::NonHttpUrl => "non_http_url",
            Self::CredentialsInUrl => "credentials_in_url",
            Self::UnsupportedMediaType => "unsupported_media_type",
            Self::BodyTooLarge => "body_too_large",
            Self::NoUsableContent => "no_usable_content",
            Self::RenderRequired => "render_required",
            Self::BrowserMissing => "browser_missing",
            Self::BrowserCaptureFailed => "browser_capture_failed",
            Self::Collision => "collision",
            Self::BundleAssemblyFailed => "bundle_assembly_failed",
        }
    }
}

impl fmt::Display for EntryErrorCode {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// A structured per-URL failure in a capture report.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EntryError {
    /// Stable error code.
    pub code: EntryErrorCode,
    /// Human-readable explanation (prose is not contractual).
    pub message: String,
    /// Attached final HTTP status when the code carries one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub http_status: Option<u16>,
}

impl EntryError {
    /// Creates an error without an attached HTTP status.
    pub fn new(code: EntryErrorCode, message: impl Into<String>) -> Self {
        Self {
            code,
            message: message.into(),
            http_status: None,
        }
    }

    /// Creates an error carrying a final HTTP status.
    pub fn with_status(code: EntryErrorCode, message: impl Into<String>, http_status: u16) -> Self {
        Self {
            code,
            message: message.into(),
            http_status: Some(http_status),
        }
    }
}

impl fmt::Display for EntryError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self.http_status {
            Some(status) => write!(f, "{} (HTTP {}): {}", self.code, status, self.message),
            None => write!(f, "{}: {}", self.code, self.message),
        }
    }
}

/// Stable run-level error codes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RunErrorCode {
    DestinationUnusable,
    DestinationLockFailed,
    InternalError,
}

impl RunErrorCode {
    /// The stable snake_case wire name of this code.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::DestinationUnusable => "destination_unusable",
            Self::DestinationLockFailed => "destination_lock_failed",
            Self::InternalError => "internal_error",
        }
    }
}

impl fmt::Display for RunErrorCode {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// A run-level error in the top-level report.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RunErrorInfo {
    /// Stable run-level code.
    pub code: RunErrorCode,
    /// Human-readable explanation (prose is not contractual).
    pub message: String,
}

impl fmt::Display for RunErrorInfo {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}: {}", self.code, self.message)
    }
}

/// Per-URL status.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EntryStatus {
    /// A usable bundle was produced and every content image succeeded.
    Complete,
    /// A usable bundle was produced but something was degraded (for example an image failed).
    Partial,
    /// No usable new bundle was produced.
    Failed,
}

impl EntryStatus {
    /// The snake_case wire name.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Complete => "complete",
            Self::Partial => "partial",
            Self::Failed => "failed",
        }
    }
}

impl fmt::Display for EntryStatus {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// Stable warning codes recorded in bundle metadata.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WarningCode {
    ExtractionFallback,
    RenderSkipped,
    RenderFallbackFailed,
    ImageDownloadFailed,
    ImageTooLarge,
    ImageUnsupportedSource,
}

impl WarningCode {
    /// The snake_case wire name.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::ExtractionFallback => "extraction_fallback",
            Self::RenderSkipped => "render_skipped",
            Self::RenderFallbackFailed => "render_fallback_failed",
            Self::ImageDownloadFailed => "image_download_failed",
            Self::ImageTooLarge => "image_too_large",
            Self::ImageUnsupportedSource => "image_unsupported_source",
        }
    }

    /// Whether this warning degrades a usable bundle to `partial`.
    pub(crate) fn makes_partial(self) -> bool {
        matches!(
            self,
            Self::RenderFallbackFailed
                | Self::ImageDownloadFailed
                | Self::ImageTooLarge
                | Self::ImageUnsupportedSource
        )
    }
}

impl fmt::Display for WarningCode {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// A structured warning attached to a bundle.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Warning {
    /// Stable warning code.
    pub code: WarningCode,
    /// Human-readable explanation (prose is not contractual).
    pub message: String,
    /// Associated source for image warnings; omitted otherwise.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub url: Option<String>,
}

impl Warning {
    /// Creates a warning without a URL.
    pub fn new(code: WarningCode, message: impl Into<String>) -> Self {
        Self {
            code,
            message: message.into(),
            url: None,
        }
    }

    /// Creates a warning carrying a bounded/asset URL.
    pub fn with_url(code: WarningCode, message: impl Into<String>, url: impl Into<String>) -> Self {
        Self {
            code,
            message: message.into(),
            url: Some(url.into()),
        }
    }
}

/// Configuration error codes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ConfigErrorCode {
    /// Invalid input URLs or capture options.
    InvalidInput,
    /// The requested render mode is unavailable in this build.
    UnsupportedRenderMode,
}

/// A configuration or input error discovered before any work starts.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConfigError {
    /// Stable configuration error code.
    pub code: ConfigErrorCode,
    /// Human-readable explanation.
    pub message: String,
}

impl ConfigError {
    /// Creates a configuration error.
    pub fn new(code: ConfigErrorCode, message: impl Into<String>) -> Self {
        Self {
            code,
            message: message.into(),
        }
    }
}

impl ConfigErrorCode {
    fn as_str(self) -> &'static str {
        match self {
            Self::InvalidInput => "invalid_input",
            Self::UnsupportedRenderMode => "unsupported_render_mode",
        }
    }
}

impl fmt::Display for ConfigError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}: {}", self.code.as_str(), self.message)
    }
}

impl std::error::Error for ConfigError {}

/// Top-level library error.
#[derive(Debug)]
pub enum CaptureError {
    /// Invalid input or unsupported configuration; no work started.
    Config(ConfigError),
    /// A run-level failure after configuration validation.
    Run {
        /// Stable run-level code.
        code: RunErrorCode,
        /// Human-readable explanation.
        message: String,
        /// Report with only finalized entries, when any URL outcome was recorded.
        partial_report: Option<CaptureReport>,
    },
}

impl CaptureError {
    /// A run-level `internal_error` without a partial report.
    pub(crate) fn internal(message: impl Into<String>) -> Self {
        Self::Run {
            code: RunErrorCode::InternalError,
            message: message.into(),
            partial_report: None,
        }
    }
}

impl fmt::Display for CaptureError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Config(err) => write!(f, "{err}"),
            Self::Run { code, message, .. } => write!(f, "{code}: {message}"),
        }
    }
}

impl std::error::Error for CaptureError {}

/// Installer failure stage (browser feature only).
#[cfg(feature = "browser")]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum InstallStage {
    /// Downloading/installing the browser build failed.
    Install,
    /// The post-install headless launch smoke test failed.
    SmokeTest,
}

/// Installer error with its failing stage (browser feature only).
#[cfg(feature = "browser")]
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InstallError {
    /// Which installer stage failed.
    pub stage: InstallStage,
    /// Human-readable explanation.
    pub message: String,
}

#[cfg(feature = "browser")]
impl fmt::Display for InstallError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let stage = match self.stage {
            InstallStage::Install => "install",
            InstallStage::SmokeTest => "smoke test",
        };
        write!(f, "{stage} failed: {}", self.message)
    }
}

#[cfg(feature = "browser")]
impl std::error::Error for InstallError {}
