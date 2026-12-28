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
    BotChallenge,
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
    AttachmentTooLarge,
    AttachmentTypeMismatch,
}

impl EntryErrorCode {
    /// The stable snake_case wire name of this code.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::HttpStatus => "http_status",
            Self::HttpRequestFailed => "http_request_failed",
            Self::RetryAfterTooLong => "retry_after_too_long",
            Self::BotChallenge => "bot_challenge",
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
            Self::AttachmentTooLarge => "attachment_too_large",
            Self::AttachmentTypeMismatch => "attachment_type_mismatch",
        }
    }
}

impl fmt::Display for EntryErrorCode {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// Maximum characters kept in one diagnostic text field before truncation.
const MAX_DIAGNOSTIC_TEXT_CHARS: usize = 120;

fn bounded_diagnostic_text(value: &str) -> Option<String> {
    let collapsed = value.split_whitespace().collect::<Vec<_>>().join(" ");
    if collapsed.is_empty() {
        return None;
    }
    if collapsed.chars().count() <= MAX_DIAGNOSTIC_TEXT_CHARS {
        return Some(collapsed);
    }
    let mut truncated: String = collapsed.chars().take(MAX_DIAGNOSTIC_TEXT_CHARS).collect();
    truncated.push_str("...");
    Some(truncated)
}

/// The documented vendor signal that identified a bot challenge.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum ChallengeSignal {
    /// A vendor challenge response header matched.
    Header {
        /// Canonical name from the documented challenge-header set.
        name: String,
        /// Canonical matched value.
        value: String,
    },
    /// An HTML challenge interstitial title matched; its text is the diagnostic title.
    Title,
}

/// Bounded, non-secret facts from the final response of a failed entry.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ErrorDiagnostics {
    /// Final response `Content-Type` header value, when available.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub content_type: Option<String>,
    /// Whitespace-collapsed HTML document title, when an inspected response exposed one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    /// Vendor challenge signal that identified `bot_challenge`, when matched.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub challenge_signal: Option<ChallengeSignal>,
    /// Over-limit `Retry-After` delay in seconds for `retry_after_too_long`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub retry_after_seconds: Option<u64>,
}

impl ErrorDiagnostics {
    /// Diagnostics from a response's content type and an inspected document title.
    pub(crate) fn from_response(content_type: Option<&str>, title: Option<&str>) -> Self {
        Self {
            content_type: content_type.and_then(bounded_diagnostic_text),
            title: title.and_then(bounded_diagnostic_text),
            challenge_signal: None,
            retry_after_seconds: None,
        }
    }

    pub(crate) fn with_challenge_signal(mut self, signal: ChallengeSignal) -> Self {
        self.challenge_signal = Some(signal);
        self
    }

    pub(crate) fn with_retry_after_seconds(mut self, seconds: u64) -> Self {
        self.retry_after_seconds = Some(seconds);
        self
    }

    pub(crate) fn is_empty(&self) -> bool {
        self.content_type.is_none()
            && self.title.is_none()
            && self.challenge_signal.is_none()
            && self.retry_after_seconds.is_none()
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
    /// Bounded response facts explaining the failure, when any were inspected.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub diagnostics: Option<ErrorDiagnostics>,
}

impl EntryError {
    /// Creates an error without an attached HTTP status.
    pub fn new(code: EntryErrorCode, message: impl Into<String>) -> Self {
        Self {
            code,
            message: message.into(),
            http_status: None,
            diagnostics: None,
        }
    }

    /// Creates an error carrying a final HTTP status.
    pub fn with_status(code: EntryErrorCode, message: impl Into<String>, http_status: u16) -> Self {
        Self {
            code,
            message: message.into(),
            http_status: Some(http_status),
            diagnostics: None,
        }
    }

    /// Attaches response diagnostics when they carry at least one fact.
    pub fn with_diagnostics(mut self, diagnostics: ErrorDiagnostics) -> Self {
        if !diagnostics.is_empty() {
            self.diagnostics = Some(diagnostics);
        }
        self
    }

    /// Attaches diagnostics and makes the message specific to what they recorded.
    pub(crate) fn describe_diagnostics(mut self, diagnostics: ErrorDiagnostics) -> Self {
        if diagnostics.is_empty() {
            return self;
        }
        match self.code {
            EntryErrorCode::BotChallenge => match &diagnostics.challenge_signal {
                Some(ChallengeSignal::Header { name, value }) => {
                    self.message
                        .push_str(&format!(" (response header {name}: {value}"));
                    if let Some(title) = diagnostics.title.as_deref() {
                        self.message.push_str(&format!(", page title \"{title}\""));
                    }
                    self.message.push(')');
                }
                Some(ChallengeSignal::Title) => match diagnostics.title.as_deref() {
                    Some(title) => self.message.push_str(&format!(" (page title \"{title}\")")),
                    None => self.message.push_str(" (challenge page title)"),
                },
                None => {}
            },
            EntryErrorCode::HttpStatus
            | EntryErrorCode::NoUsableContent
            | EntryErrorCode::RenderRequired => {
                if let Some(title) = diagnostics.title.as_deref() {
                    self.message.push_str(&format!(" (page title \"{title}\")"));
                }
            }
            _ => {}
        }
        self.with_diagnostics(diagnostics)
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
    /// A usable bundle was produced and every content image and every enabled linked
    /// file succeeded.
    Complete,
    /// A usable bundle was produced but something was degraded (for example an image
    /// or linked file failed).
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
    AttachmentDownloadFailed,
    AttachmentTooLarge,
    AttachmentTypeMismatch,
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
            Self::AttachmentDownloadFailed => "attachment_download_failed",
            Self::AttachmentTooLarge => "attachment_too_large",
            Self::AttachmentTypeMismatch => "attachment_type_mismatch",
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
                | Self::AttachmentDownloadFailed
                | Self::AttachmentTooLarge
                | Self::AttachmentTypeMismatch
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
    /// Associated source for image or attachment warnings; omitted otherwise.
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

    /// Creates a warning carrying a bounded image source or attachment URL.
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
        /// The run's report: its real start time and destination, this error, and only
        /// the per-URL outcomes finalized before the failure.
        report: CaptureReport,
    },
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn attachment_codes_wire_names_and_partial_degradation() {
        for (code, wire) in [
            (
                WarningCode::AttachmentDownloadFailed,
                "attachment_download_failed",
            ),
            (WarningCode::AttachmentTooLarge, "attachment_too_large"),
            (
                WarningCode::AttachmentTypeMismatch,
                "attachment_type_mismatch",
            ),
        ] {
            assert_eq!(code.as_str(), wire);
            assert_eq!(code.to_string(), wire);
            assert!(code.makes_partial(), "{wire} makes bundle partial");
            assert_eq!(
                serde_json::to_value(code).unwrap(),
                serde_json::Value::String(wire.to_string())
            );
            let back: WarningCode = serde_json::from_value(serde_json::json!(wire)).unwrap();
            assert_eq!(back, code);
        }
        assert!(!WarningCode::RenderSkipped.makes_partial());
        for (code, wire) in [
            (EntryErrorCode::AttachmentTooLarge, "attachment_too_large"),
            (
                EntryErrorCode::AttachmentTypeMismatch,
                "attachment_type_mismatch",
            ),
        ] {
            assert_eq!(code.as_str(), wire);
            assert_eq!(code.to_string(), wire);
            assert_eq!(
                serde_json::to_value(code).unwrap(),
                serde_json::Value::String(wire.to_string())
            );
            assert_eq!(
                serde_json::from_value::<EntryErrorCode>(serde_json::json!(wire)).unwrap(),
                code
            );
        }
    }
}
