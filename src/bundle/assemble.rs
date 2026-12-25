//! Bundle assembly: render `index.md` and `metadata.json`, stage the bundle files,
//! and replace the target bundle.

use std::path::Path;

use super::{
    RawArtifact, ReplaceOutcome, create_staging, replace_staged_bundle, write_staging_bundle,
};
use crate::assets::{AssetFile, ImageResolution};
use crate::bundle::metadata::{BundleMetadata, ExtractionInfo, FetchInfo};
use crate::bundle::report::CaptureEntry;
use crate::config::ValidUrl;
use crate::error::{EntryError, EntryErrorCode, EntryStatus, Warning};
use crate::extract::ExtractedContent;
use crate::markdown::{Frontmatter, render_index_markdown};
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
}

/// Assemble and commit the bundle for `source` under `destination/bundle_name`.
///
/// Returns the finished entry (bundled, or a collision when the target became foreign
/// before replacement), or a `bundle_assembly_failed` error for the caller to report.
pub(crate) fn assemble_bundle(
    destination: &Path,
    bundle_name: &str,
    source: &ValidUrl,
    page: CapturedPage,
    images: ImageResolution,
) -> Result<CaptureEntry, EntryError> {
    let CapturedPage {
        final_url,
        fetch,
        http_status,
        raw,
        extracted,
        warnings: capture_warnings,
    } = page;
    let mut warnings = extracted.warnings;
    warnings.extend(capture_warnings);
    warnings.extend(images.warnings);
    let status = if warnings.iter().any(|warning| warning.code.makes_partial()) {
        EntryStatus::Partial
    } else {
        EntryStatus::Complete
    };
    let warning_count = warnings.len() as u32;
    let fetched_at = now_rfc3339();
    let index_md = render_index_markdown(
        &Frontmatter {
            title: extracted.metadata.title.as_deref(),
            source_url: &source.original,
            final_url: &final_url,
            fetched_at: &fetched_at,
            fetch_mode: fetch.mode.as_str(),
        },
        &images.markdown,
    );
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
        final_url.clone(),
        http_status,
        fetched_at,
        fetch,
        extraction,
        raw.file,
        images.assets,
        warnings,
    );

    let committed = commit_bundle(
        destination,
        bundle_name,
        &source.normalized,
        &metadata,
        &index_md,
        &raw,
        &images.files,
    )
    .map_err(|message| EntryError::new(EntryErrorCode::BundleAssemblyFailed, message))?;
    Ok(if committed {
        CaptureEntry::bundled(
            source.original.clone(),
            final_url,
            status,
            bundle_name.to_string(),
            warning_count,
        )
    } else {
        CaptureEntry::failed(
            source.original.clone(),
            Some(final_url),
            EntryError::new(
                EntryErrorCode::Collision,
                "target bundle path became foreign before replacement",
            ),
        )
    })
}

/// Serialize, stage, and swap in the bundle files. `Ok(false)` means the target
/// became foreign before replacement and nothing was replaced.
fn commit_bundle(
    destination: &Path,
    bundle_name: &str,
    normalized_source: &str,
    metadata: &BundleMetadata,
    index_md: &str,
    raw: &RawArtifact,
    files: &[AssetFile],
) -> Result<bool, String> {
    let mut metadata_json = serde_json::to_string_pretty(metadata)
        .map_err(|err| format!("failed to serialize bundle metadata: {err}"))?;
    metadata_json.push('\n');
    let staging = create_staging(destination, bundle_name)?;
    if let Err(message) = write_staging_bundle(&staging, index_md, raw, &metadata_json, files) {
        let _ = std::fs::remove_dir_all(&staging);
        return Err(message);
    }
    match replace_staged_bundle(destination, bundle_name, &staging, normalized_source) {
        ReplaceOutcome::Committed => Ok(true),
        ReplaceOutcome::Collision => Ok(false),
        ReplaceOutcome::Failed(message) => Err(message),
    }
}
