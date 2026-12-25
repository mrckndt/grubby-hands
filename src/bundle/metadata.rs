//! Bundle `metadata.json` shape and schema version.

use serde::{Deserialize, Serialize};

use crate::assets::AssetMetadata;
use crate::error::{EntryStatus, Warning};

/// Current metadata and capture report schema version.
pub(crate) const SCHEMA_VERSION: u32 = 1;

/// Tool version recorded in metadata and capture reports.
pub(crate) fn tool_version() -> String {
    env!("CARGO_PKG_VERSION").to_string()
}

/// Fetch provenance fields.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct FetchInfo {
    pub mode: String,
    pub browser: Option<String>,
    pub render_reason: Option<String>,
}

impl FetchInfo {
    /// Provenance of a page fetched over plain HTTP.
    pub(crate) fn http() -> Self {
        Self {
            mode: "http".to_string(),
            browser: None,
            render_reason: None,
        }
    }

    /// Provenance of a page rendered by `engine` for `render_reason`.
    #[cfg(feature = "browser")]
    pub(crate) fn browser(engine: crate::config::BrowserEngine, render_reason: &str) -> Self {
        Self {
            mode: "browser".to_string(),
            browser: Some(engine.as_str().to_string()),
            render_reason: Some(render_reason.to_string()),
        }
    }
}

/// Extraction metadata fields.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct ExtractionInfo {
    pub mode: String,
    pub title: Option<String>,
    pub byline: Option<String>,
    pub site_name: Option<String>,
    pub published_at: Option<String>,
}

/// Artifact filenames inside a bundle.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct Artifacts {
    pub markdown: String,
    pub raw_html: String,
}

/// `metadata.json` for a complete or partial bundle.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct BundleMetadata {
    pub schema_version: u32,
    pub tool_version: String,
    pub status: EntryStatus,
    pub source_url: String,
    pub final_url: String,
    pub http_status: Option<u16>,
    pub fetched_at: String,
    pub fetch: FetchInfo,
    pub extraction: ExtractionInfo,
    pub artifacts: Artifacts,
    pub assets: Vec<AssetMetadata>,
    pub warnings: Vec<Warning>,
}

impl BundleMetadata {
    // Constructor mirrors the metadata schema fields one-to-one.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn new(
        status: EntryStatus,
        source_url: impl Into<String>,
        final_url: impl Into<String>,
        http_status: Option<u16>,
        fetched_at: impl Into<String>,
        fetch: FetchInfo,
        extraction: ExtractionInfo,
        assets: Vec<AssetMetadata>,
        warnings: Vec<Warning>,
    ) -> Self {
        Self {
            schema_version: SCHEMA_VERSION,
            tool_version: tool_version(),
            status,
            source_url: source_url.into(),
            final_url: final_url.into(),
            http_status,
            fetched_at: fetched_at.into(),
            fetch,
            extraction,
            artifacts: Artifacts {
                markdown: "index.md".to_string(),
                raw_html: "raw.html".to_string(),
            },
            assets,
            warnings,
        }
    }
}
