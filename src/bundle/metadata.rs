//! Bundle `metadata.json` shape and schema version.

use serde::{Deserialize, Serialize, Serializer};

use crate::assets::AssetMetadata;
use crate::config::BrowserEngine;
use crate::error::{EntryStatus, Warning};
use crate::extract::ExtractionMode;
use crate::naming::INDEX_FILE;

/// Current `metadata.json` schema version.
pub(crate) const METADATA_SCHEMA_VERSION: u32 = 4;

/// Tool version recorded in metadata and capture reports.
pub(crate) fn tool_version() -> String {
    env!("CARGO_PKG_VERSION").to_string()
}

/// How the captured page was fetched.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum FetchMode {
    Http,
    #[cfg_attr(not(feature = "browser"), allow(dead_code))]
    Browser,
}

impl FetchMode {
    /// Lowercase name used in metadata and the `index.md` frontmatter.
    pub(crate) fn as_str(self) -> &'static str {
        match self {
            Self::Http => "http",
            Self::Browser => "browser",
        }
    }
}

/// Why a page was captured in a browser.
#[cfg_attr(not(feature = "browser"), allow(dead_code))]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum RenderReason {
    /// The HTTP HTML looked like a JavaScript shell.
    JsShell,
    /// Rendering was forced (`--render`).
    Forced,
}

/// Fetch provenance fields.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub(crate) struct FetchInfo {
    pub mode: FetchMode,
    #[serde(serialize_with = "serialize_engine")]
    pub browser: Option<BrowserEngine>,
    pub render_reason: Option<RenderReason>,
}

/// Serialize the engine by its lowercase name; the public `BrowserEngine` carries no
/// serde impls of its own.
fn serialize_engine<S: Serializer>(
    engine: &Option<BrowserEngine>,
    serializer: S,
) -> Result<S::Ok, S::Error> {
    engine.map(BrowserEngine::as_str).serialize(serializer)
}

impl FetchInfo {
    /// Provenance of a page fetched over plain HTTP.
    pub(crate) fn http() -> Self {
        Self {
            mode: FetchMode::Http,
            browser: None,
            render_reason: None,
        }
    }

    /// Provenance of a page rendered by `engine` for `render_reason`.
    #[cfg(feature = "browser")]
    pub(crate) fn browser(engine: BrowserEngine, render_reason: RenderReason) -> Self {
        Self {
            mode: FetchMode::Browser,
            browser: Some(engine),
            render_reason: Some(render_reason),
        }
    }
}

/// Extraction metadata fields.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub(crate) struct ExtractionInfo {
    pub mode: ExtractionMode,
    pub title: Option<String>,
    pub byline: Option<String>,
    pub site_name: Option<String>,
    pub published_at: Option<String>,
}

/// Artifact filenames inside a bundle.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub(crate) struct Artifacts {
    pub markdown: String,
    /// The raw page (`raw.html`, `raw.md`) or file-only `raw.<ext>` artifact name.
    pub raw: String,
}

/// One saved linked attachment in `attachments/` (`media_type` essence or `null`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct AttachmentMetadata {
    /// Fragment-cleared normalized link URL identity.
    pub url: String,
    /// Bundle-relative path `attachments/<filename>`.
    pub path: String,
    pub bytes: u64,
    pub sha256: String,
    /// Lowercase media-type essence of the response, or `None` when missing/empty.
    pub media_type: Option<String>,
}

/// One Discovered List item: a page this bundle links to that the same run captured.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub(crate) struct DiscoveredPage {
    /// Normalized link target as it appears in this page.
    pub url: String,
    /// The linked page's title, when it has one.
    pub title: Option<String>,
    /// Destination-relative bundle directory of the linked page.
    pub bundle: String,
}

/// `metadata.json` for a complete or partial bundle.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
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
    /// Downloaded linked files (schema 4+); empty when none.
    pub attachments: Vec<AttachmentMetadata>,
    /// The Discovered List; empty when the run did not follow links.
    pub discovered: Vec<DiscoveredPage>,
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
        raw_file: &str,
        assets: Vec<AssetMetadata>,
        attachments: Vec<AttachmentMetadata>,
        warnings: Vec<Warning>,
    ) -> Self {
        Self {
            schema_version: METADATA_SCHEMA_VERSION,
            tool_version: tool_version(),
            status,
            source_url: source_url.into(),
            final_url: final_url.into(),
            http_status,
            fetched_at: fetched_at.into(),
            fetch,
            extraction,
            artifacts: Artifacts {
                markdown: INDEX_FILE.to_string(),
                raw: raw_file.to_string(),
            },
            assets,
            attachments,
            discovered: Vec::new(),
            warnings,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::error::WarningCode;

    #[test]
    fn metadata_serializes_to_the_schema_shape() {
        let metadata = BundleMetadata {
            schema_version: METADATA_SCHEMA_VERSION,
            tool_version: "0.1.0".into(),
            status: EntryStatus::Partial,
            source_url: "https://example.com/a#x".into(),
            final_url: "https://example.com/a".into(),
            http_status: Some(200),
            fetched_at: "2026-12-24T12:00:00Z".into(),
            fetch: FetchInfo {
                mode: FetchMode::Browser,
                browser: Some(BrowserEngine::WebKit),
                render_reason: Some(RenderReason::JsShell),
            },
            extraction: ExtractionInfo {
                mode: ExtractionMode::FallbackFull,
                title: Some("Title".into()),
                byline: None,
                site_name: None,
                published_at: None,
            },
            artifacts: Artifacts {
                markdown: INDEX_FILE.into(),
                raw: "raw.md".into(),
            },
            assets: vec![AssetMetadata {
                url: "https://example.com/a.png".into(),
                path: "assets/a-12345678.png".into(),
                bytes: 3,
                sha256: "ab".into(),
                media_type: "image/png".into(),
            }],
            attachments: vec![
                AttachmentMetadata {
                    url: "https://example.com/doc.pdf".into(),
                    path: "attachments/doc-12345678.pdf".into(),
                    bytes: 12,
                    sha256: "cd".into(),
                    media_type: Some("application/pdf".into()),
                },
                AttachmentMetadata {
                    url: "https://example.com/data.csv".into(),
                    path: "attachments/data-87654321.csv".into(),
                    bytes: 4,
                    sha256: "ef".into(),
                    media_type: None,
                },
            ],
            discovered: vec![
                DiscoveredPage {
                    url: "https://example.com/b".into(),
                    title: Some("B".into()),
                    bundle: "example.com-b-00000000".into(),
                },
                DiscoveredPage {
                    url: "https://example.com/c".into(),
                    title: None,
                    bundle: "example.com-c-00000000".into(),
                },
            ],
            warnings: vec![Warning::new(WarningCode::RenderSkipped, "kept")],
        };
        assert_eq!(
            serde_json::to_value(&metadata).unwrap(),
            serde_json::json!({
                "schema_version": 4,
                "tool_version": "0.1.0",
                "status": "partial",
                "source_url": "https://example.com/a#x",
                "final_url": "https://example.com/a",
                "http_status": 200,
                "fetched_at": "2026-12-24T12:00:00Z",
                "fetch": {"mode": "browser", "browser": "webkit", "render_reason": "js_shell"},
                "extraction": {
                    "mode": "fallback_full",
                    "title": "Title",
                    "byline": null,
                    "site_name": null,
                    "published_at": null
                },
                "artifacts": {"markdown": "index.md", "raw": "raw.md"},
                "assets": [{
                    "url": "https://example.com/a.png",
                    "path": "assets/a-12345678.png",
                    "bytes": 3,
                    "sha256": "ab",
                    "media_type": "image/png"
                }],
                "attachments": [
                    {
                        "url": "https://example.com/doc.pdf",
                        "path": "attachments/doc-12345678.pdf",
                        "bytes": 12,
                        "sha256": "cd",
                        "media_type": "application/pdf"
                    },
                    {
                        "url": "https://example.com/data.csv",
                        "path": "attachments/data-87654321.csv",
                        "bytes": 4,
                        "sha256": "ef",
                        "media_type": null
                    }
                ],
                "discovered": [
                    {"url": "https://example.com/b", "title": "B", "bundle": "example.com-b-00000000"},
                    {"url": "https://example.com/c", "title": null, "bundle": "example.com-c-00000000"}
                ],
                "warnings": [{"code": "render_skipped", "message": "kept"}]
            })
        );

        let http = serde_json::to_value(FetchInfo::http()).unwrap();
        assert_eq!(
            http,
            serde_json::json!({"mode": "http", "browser": null, "render_reason": null})
        );
        for (mode, name) in [
            (ExtractionMode::Main, "main"),
            (ExtractionMode::Full, "full"),
            (ExtractionMode::SourceMarkdown, "source_markdown"),
        ] {
            assert_eq!(serde_json::to_value(mode).unwrap(), name);
        }
        assert_eq!(
            serde_json::to_value(RenderReason::Forced).unwrap(),
            "forced"
        );
        assert_eq!(FetchMode::Http.as_str(), "http");
        assert_eq!(FetchMode::Browser.as_str(), "browser");
    }
}
