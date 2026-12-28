//! Bundle assembly: stage the raw page and assets, then render `index.md` and
//! `metadata.json` (with the Discovered List) and replace the target bundle.

use std::path::{Path, PathBuf};

use super::{
    AttachmentMetadata, RawArtifact, ReplaceOutcome, remove_dir_best_effort, replace_staged_bundle,
    write_staging_documents, write_staging_payload,
};
use crate::assets::ImageResolution;
use crate::bundle::metadata::{BundleMetadata, DiscoveredPage, ExtractionInfo, FetchInfo};
use crate::bundle::report::CaptureEntry;
use crate::config::ValidUrl;
use crate::error::{EntryError, EntryErrorCode, EntryStatus, Warning};
use crate::extract::ExtractedContent;
use crate::extract::ExtractionMode;
use crate::markdown::{DiscoveredLink, Frontmatter, render_index_markdown};
use crate::util::now_rfc3339;

/// One captured page, extracted and ready to become a bundle.
pub(crate) struct CapturedPage {
    /// Normalized final URL.
    pub final_url: String,
    pub fetch: FetchInfo,
    pub http_status: Option<u16>,
    /// The raw page saved as `raw.html` or `raw.md`.
    pub raw: RawArtifact,
    pub extracted: ExtractedContent,
    /// Capture-path warnings recorded after the extraction warnings.
    pub warnings: Vec<Warning>,
    /// Attachment download warnings recorded after image warnings.
    pub attachment_warnings: Vec<Warning>,
    /// Saved linked attachments metadata (their files already renamed in staging).
    pub attachments: Vec<AttachmentMetadata>,
}

/// A usable bundle whose raw page and assets are written to its staging directory,
/// waiting for its Discovered List and commit. Dropping it uncommitted removes the
/// staging directory.
pub(crate) struct StagedBundle {
    /// `None` once committed; otherwise the staging directory to clean up.
    staging: Option<PathBuf>,
    destination: PathBuf,
    bundle_name: String,
    normalized_source: String,
    metadata: BundleMetadata,
    /// Final Markdown body of `index.md`.
    body: String,
}

impl StagedBundle {
    /// Destination-relative bundle directory this bundle commits to.
    pub(crate) fn bundle_name(&self) -> &str {
        &self.bundle_name
    }

    /// Normalized final URL.
    pub(crate) fn final_url(&self) -> &str {
        &self.metadata.final_url
    }

    /// Whether this is a file-only bundle (`source_document`, `raw.<ext>`).
    pub(crate) fn is_file_only(&self) -> bool {
        self.metadata.extraction.mode == ExtractionMode::SourceDocument
    }

    /// Discovered title, if any.
    pub(crate) fn title(&self) -> Option<&str> {
        self.metadata.extraction.title.as_deref()
    }

    /// The final Markdown body that `index.md` will hold.
    pub(crate) fn body(&self) -> &str {
        &self.body
    }

    /// Write `index.md` and `metadata.json` with `discovered` as the Discovered List,
    /// then revalidate ownership and swap the bundle into place.
    ///
    /// Returns the finished entry (bundled, or a collision when the target became
    /// foreign before replacement), or a `bundle_assembly_failed` error for the caller
    /// to report.
    pub(crate) fn commit(
        mut self,
        discovered: Vec<DiscoveredPage>,
    ) -> Result<CaptureEntry, EntryError> {
        let Some(staging) = self.staging.take() else {
            return Err(assembly_failed("staged bundle was already committed"));
        };
        self.metadata.discovered = if self.is_file_only() {
            Vec::new()
        } else {
            discovered
        };
        let links: Vec<DiscoveredLink<'_>> = self
            .metadata
            .discovered
            .iter()
            .map(|page| DiscoveredLink {
                title: page.title.as_deref(),
                url: &page.url,
                path: format!("../{}/index.md", page.bundle),
            })
            .collect();
        let index_md = render_index_markdown(
            &Frontmatter {
                title: self.metadata.extraction.title.as_deref(),
                source_url: &self.metadata.source_url,
                final_url: &self.metadata.final_url,
                fetched_at: &self.metadata.fetched_at,
                fetch_mode: self.metadata.fetch.mode.as_str(),
                discovered: &links,
            },
            &self.body,
        );
        let outcome = serde_json::to_string_pretty(&self.metadata)
            .map_err(|err| format!("failed to serialize bundle metadata: {err}"))
            .and_then(|mut metadata_json| {
                metadata_json.push('\n');
                write_staging_documents(&staging, &index_md, &metadata_json)
            });
        if let Err(message) = outcome {
            remove_dir_best_effort(&staging);
            return Err(assembly_failed(message));
        }
        let final_url = self.metadata.final_url.clone();
        match replace_staged_bundle(
            &self.destination,
            &self.bundle_name,
            &staging,
            &self.normalized_source,
        ) {
            ReplaceOutcome::Committed => Ok(CaptureEntry::bundled(
                self.metadata.source_url.clone(),
                final_url,
                self.metadata.status,
                self.bundle_name.clone(),
                self.metadata.warnings.len() as u32,
            )),
            ReplaceOutcome::Collision => Ok(CaptureEntry::failed(
                self.metadata.source_url.clone(),
                Some(final_url),
                EntryError::new(
                    EntryErrorCode::Collision,
                    "target bundle path became foreign before replacement",
                ),
            )),
            ReplaceOutcome::Failed(message) => Err(assembly_failed(message)),
        }
    }
}

impl Drop for StagedBundle {
    fn drop(&mut self) {
        if let Some(staging) = self.staging.take() {
            remove_dir_best_effort(&staging);
        }
    }
}

fn assembly_failed(message: impl Into<String>) -> EntryError {
    EntryError::new(EntryErrorCode::BundleAssemblyFailed, message)
}

/// Stage a validated file-only bundle whose `raw.<ext>` file has already been renamed
/// into `staging_dir`: schema 4 `source_document` metadata, stub `index.md` body, and
/// empty assets/attachments/discovered/warnings. The stub is rendered at commit.
#[allow(clippy::too_many_arguments)]
pub(crate) fn stage_file_only_bundle(
    destination: &Path,
    bundle_name: &str,
    source: &ValidUrl,
    final_url: String,
    http_status: Option<u16>,
    fetch: FetchInfo,
    raw_name: String,
    staging_dir: std::path::PathBuf,
) -> Result<StagedBundle, EntryError> {
    let extraction = ExtractionInfo {
        mode: ExtractionMode::SourceDocument,
        title: None,
        byline: None,
        site_name: None,
        published_at: None,
    };
    let raw = RawArtifact::staged(raw_name);
    let metadata = BundleMetadata::new(
        EntryStatus::Complete,
        source.original.clone(),
        final_url,
        http_status,
        now_rfc3339(),
        fetch,
        extraction,
        &raw.file,
        Vec::new(),
        Vec::new(),
        Vec::new(),
    );
    let body = format!("[{0}]({0})", raw.file);
    Ok(StagedBundle {
        staging: Some(staging_dir),
        destination: destination.to_path_buf(),
        bundle_name: bundle_name.to_string(),
        normalized_source: source.normalized.clone(),
        metadata,
        body,
    })
}

/// Stage the bundle for `source` under `destination/bundle_name`: write its raw page and
/// assets into a new staging directory and keep its documents for [`StagedBundle::commit`].
pub(crate) fn stage_bundle(
    destination: &Path,
    bundle_name: &str,
    source: &ValidUrl,
    page: CapturedPage,
    images: ImageResolution,
    staging_dir: std::path::PathBuf,
) -> Result<StagedBundle, EntryError> {
    let CapturedPage {
        final_url,
        fetch,
        http_status,
        raw,
        extracted,
        warnings: capture_warnings,
        attachment_warnings,
        attachments,
    } = page;
    let mut warnings = extracted.warnings;
    warnings.extend(capture_warnings);
    warnings.extend(images.warnings);
    warnings.extend(attachment_warnings);
    let status = if warnings.iter().any(|warning| warning.code.makes_partial()) {
        EntryStatus::Partial
    } else {
        EntryStatus::Complete
    };
    let extraction = ExtractionInfo {
        mode: extracted.mode,
        title: extracted.metadata.title,
        byline: extracted.metadata.byline,
        site_name: extracted.metadata.site_name,
        published_at: extracted.metadata.published_at,
    };
    let metadata = BundleMetadata::new(
        status,
        source.original.clone(),
        final_url,
        http_status,
        now_rfc3339(),
        fetch,
        extraction,
        &raw.file,
        images.assets,
        attachments,
        warnings,
    );

    let staging = staging_dir;
    if let Err(message) = write_staging_payload(&staging, &raw, &images.files) {
        remove_dir_best_effort(&staging);
        return Err(assembly_failed(message));
    }
    Ok(StagedBundle {
        staging: Some(staging),
        destination: destination.to_path_buf(),
        bundle_name: bundle_name.to_string(),
        normalized_source: source.normalized.clone(),
        metadata,
        body: images.markdown,
    })
}
