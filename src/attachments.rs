//! Linked file candidate resolution from final Markdown (after `process_images`),
//! per-bundle deduplication by fragment-cleared identity, concurrent bounded downloads
//! through the shared scheduler, staged validation, deterministic naming, and local
//! Markdown link rewriting.

use std::collections::{BTreeMap, HashMap};
use std::ops::Range;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use tokio::task::JoinSet;
use url::Url;

use crate::bundle::metadata::AttachmentMetadata;
use crate::bundle::place_staged_attachments;
use crate::error::{EntryError, EntryErrorCode, Warning, WarningCode};
use crate::filetypes::{self, FileBucket, FileValidationError};
use crate::http::{HttpClient, PageFetchError, PageFetchFailure, Scheduler};
use crate::markdown::{self, LinkSyntax};
use crate::naming;
use crate::util::media_type_essence;

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) struct AttachmentFlags {
    pub documents: bool,
    pub risky_documents: bool,
    pub attachments: bool,
}

impl AttachmentFlags {
    fn enabled_for(self, bucket: FileBucket) -> bool {
        match bucket {
            FileBucket::Documents => self.documents,
            FileBucket::RiskyDocuments => self.risky_documents,
            FileBucket::Attachments => self.attachments,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct AttachmentResolution {
    pub markdown: String,
    pub attachments: Vec<AttachmentMetadata>,
    pub warnings: Vec<Warning>,
}

#[derive(Debug, Clone)]
pub(crate) struct CandidateDownload {
    /// Fragment-cleared normalized WHATWG URL string (identity, metadata `url`, warning `url`).
    pub identity: String,
    /// Fragment-cleared URL to request.
    pub url: Url,
    pub stem: String,
    pub ext: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum OccurrenceKind {
    InlineOrRef,
    Autolink,
}

#[derive(Debug, Clone)]
pub(crate) struct LinkRewriteOccurrence {
    pub candidate_index: usize,
    pub span: Range<usize>,
    pub kind: OccurrenceKind,
    pub fragment: Option<String>,
    pub parser_url: String,
}

#[derive(Debug)]
pub(crate) struct AttachmentPlan {
    pub candidates: Vec<CandidateDownload>,
    pub occurrences: Vec<LinkRewriteOccurrence>,
}

/// Outcome for one unique candidate slot (indexed in first-appearance order).
pub(crate) enum SlotOutcome {
    Success {
        temp_path: std::path::PathBuf,
        bytes: u64,
        sha256: String,
        media_type: Option<String>,
    },
    Failure(Warning),
}

/// Resolve enabled linked files from the post-image Markdown into staging, place
/// successful files into `attachments/`, and rewrite their links locally.
/// Returns `bundle_assembly_failed` on local staging placement errors; download and
/// validation failures become warnings in `AttachmentResolution` with unedited links.
pub(crate) async fn process_attachments(
    markdown_body: &str,
    page_final_url: &Url,
    flags: AttachmentFlags,
    staging: &Path,
    http: &HttpClient,
    scheduler: &Arc<Scheduler>,
) -> Result<AttachmentResolution, EntryError> {
    if !flags.documents && !flags.risky_documents && !flags.attachments {
        return Ok(AttachmentResolution {
            markdown: markdown_body.to_string(),
            attachments: Vec::new(),
            warnings: Vec::new(),
        });
    }
    let plan = plan_attachments(markdown_body, page_final_url, flags);
    if plan.candidates.is_empty() {
        return Ok(AttachmentResolution {
            markdown: markdown_body.to_string(),
            attachments: Vec::new(),
            warnings: Vec::new(),
        });
    }
    let outcomes = match resolve_candidates(&plan.candidates, staging, http, scheduler).await {
        Ok(outcomes) => outcomes,
        Err(message) => {
            return Err(EntryError::new(
                EntryErrorCode::BundleAssemblyFailed,
                message,
            ));
        }
    };
    let (_, resolution, moves) = build_result(markdown_body, &plan, outcomes);
    place_staged_attachments(staging, &moves)
        .map_err(|message| EntryError::new(EntryErrorCode::BundleAssemblyFailed, message))?;
    Ok(resolution)
}

fn attachment_stem_and_ext(url: &Url) -> Option<(String, String)> {
    let ext = filetypes::path_extension(url.path())?;
    let decoded = filetypes::decoded_last_segment(url.path());
    let stem_len = decoded.len().checked_sub(ext.len().checked_add(1)?)?;
    let raw_stem = decoded.get(..stem_len)?;
    Some((naming::attachment_stem(raw_stem), ext))
}

fn candidate_url(parser_url: &str, page_final_url: &Url) -> Option<Url> {
    let trimmed = parser_url.trim();
    if let Ok(url) = Url::parse(trimmed) {
        return naming::validate_http_url(url).ok();
    }
    if trimmed.starts_with("assets/") || trimmed.starts_with("./assets/") {
        return None;
    }
    let joined = page_final_url.join(trimmed).ok()?;
    naming::validate_http_url(joined).ok()
}

fn plan_attachments(
    markdown: &str,
    page_final_url: &Url,
    flags: AttachmentFlags,
) -> AttachmentPlan {
    let page_identity = naming::normalized_url_string(page_final_url);
    let mut candidates: Vec<CandidateDownload> = Vec::new();
    let mut index_of: HashMap<String, usize> = HashMap::new();
    let mut occurrences = Vec::new();
    for link in markdown::scan_link_spans(markdown) {
        let Some(mut url) = candidate_url(&link.url, page_final_url) else {
            continue;
        };
        let fragment = url.fragment().map(str::to_string);
        url.set_fragment(None);
        let identity = naming::normalized_url_string(&url);
        if identity == page_identity {
            continue;
        }
        let Some(ext) = filetypes::path_extension(url.path()) else {
            continue;
        };
        let Some(bucket) = filetypes::bucket_for_extension(&ext) else {
            continue;
        };
        if !flags.enabled_for(bucket) {
            continue;
        }
        let Some((stem, ext)) = attachment_stem_and_ext(&url) else {
            continue;
        };
        let candidate_index = match index_of.get(&identity) {
            Some(&idx) => idx,
            None => {
                let idx = candidates.len();
                index_of.insert(identity.clone(), idx);
                candidates.push(CandidateDownload {
                    identity,
                    url,
                    stem,
                    ext,
                });
                idx
            }
        };
        let (span, kind) = match link.syntax {
            LinkSyntax::Inline | LinkSyntax::Reference => match link.dest_span {
                Some(span) => (span, OccurrenceKind::InlineOrRef),
                None => continue,
            },
            LinkSyntax::Autolink => (link.construct_span, OccurrenceKind::Autolink),
        };
        occurrences.push(LinkRewriteOccurrence {
            candidate_index,
            span,
            kind,
            fragment,
            parser_url: link.url,
        });
    }
    AttachmentPlan {
        candidates,
        occurrences,
    }
}

fn linked_fetch_warning(failure: &PageFetchFailure, identity: &str) -> Warning {
    let (code, message) = match &failure.error {
        PageFetchError::BodyTooLarge | PageFetchError::FileTooLarge => (
            WarningCode::AttachmentTooLarge,
            "file exceeds the 64 MiB download size bound".to_string(),
        ),
        PageFetchError::UnsupportedMediaType(detail) => (
            WarningCode::AttachmentDownloadFailed,
            format!("linked file response has non-downloadable media type ({detail})"),
        ),
        _ => (
            WarningCode::AttachmentDownloadFailed,
            failure.to_entry_error().to_string(),
        ),
    };
    Warning::with_url(code, message, identity.to_string())
}

fn linked_validation_warning(error: FileValidationError, ext: &str, identity: &str) -> Warning {
    let (code, message) = match error {
        FileValidationError::TypeMismatch => (
            WarningCode::AttachmentTypeMismatch,
            format!("downloaded file failed type validation for .{ext}"),
        ),
        FileValidationError::HtmlContent => (
            WarningCode::AttachmentDownloadFailed,
            "downloaded file body is HTML".to_string(),
        ),
        FileValidationError::ExecutableContent => (
            WarningCode::AttachmentTypeMismatch,
            format!("downloaded file matched an executable guard for .{ext}"),
        ),
    };
    Warning::with_url(code, message, identity.to_string())
}

async fn resolve_one_candidate(
    candidate: &CandidateDownload,
    staging: &Path,
    http: &HttpClient,
    scheduler: &Arc<Scheduler>,
) -> Result<SlotOutcome, String> {
    let temp_path = staging.join(format!(".attachment-{}.part", temp_file_key(candidate)));
    let fetched = http.fetch_file(scheduler, &candidate.url, temp_path).await;
    let response = match fetched {
        Ok(response) => response,
        Err(failure) => {
            if let PageFetchError::LocalAssembly(message) = &failure.error {
                return Err(message.clone());
            }
            return Ok(SlotOutcome::Failure(linked_fetch_warning(
                &failure,
                &candidate.identity,
            )));
        }
    };
    let streamed = response.body;
    let mut file = match std::fs::File::open(&streamed.path) {
        Ok(file) => file,
        Err(err) => {
            drop(streamed);
            return Err(format!("failed to open staged download: {err}"));
        }
    };
    let validation = filetypes::validate_file_reader(
        &candidate.ext,
        response.final_url.path(),
        response.content_type.as_deref(),
        &mut file,
        streamed.bytes,
    );
    drop(file);
    match validation {
        Ok(()) => {
            let media_type = response
                .content_type
                .as_deref()
                .map(media_type_essence)
                .filter(|s| !s.is_empty());
            let bytes = streamed.bytes;
            let sha256 = streamed.sha256.clone();
            let kept = streamed.into_kept_path();
            Ok(SlotOutcome::Success {
                temp_path: kept,
                bytes,
                sha256,
                media_type,
            })
        }
        Err(err) => {
            drop(streamed);
            Ok(SlotOutcome::Failure(linked_validation_warning(
                err,
                &candidate.ext,
                &candidate.identity,
            )))
        }
    }
}

/// Deterministic per-candidate temp-file key derived from its identity so retries and
/// concurrent tasks never collide within a staging directory.
fn temp_file_key(candidate: &CandidateDownload) -> String {
    naming::sha256_prefix(&candidate.identity, 16)
}

async fn resolve_candidates(
    candidates: &[CandidateDownload],
    staging: &Path,
    http: &HttpClient,
    scheduler: &Arc<Scheduler>,
) -> Result<Vec<SlotOutcome>, String> {
    let mut slots: Vec<Option<SlotOutcome>> = (0..candidates.len()).map(|_| None).collect();
    let concurrency = scheduler.concurrency().max(1);
    let shared_http = Arc::new(http.clone());
    let mut join_set: JoinSet<(usize, Result<SlotOutcome, String>)> = JoinSet::new();
    let mut task_ids: HashMap<tokio::task::Id, usize> = HashMap::new();
    let mut next = 0usize;
    while next < candidates.len() || !join_set.is_empty() {
        while next < candidates.len() && join_set.len() < concurrency {
            let idx = next;
            let candidate = candidates[idx].clone();
            let staging = staging.to_path_buf();
            let http = Arc::clone(&shared_http);
            let scheduler = Arc::clone(scheduler);
            let handle = join_set.spawn(async move {
                let outcome = resolve_one_candidate(&candidate, &staging, &http, &scheduler).await;
                (idx, outcome)
            });
            task_ids.insert(handle.id(), idx);
            next += 1;
        }
        let Some(joined) = join_set.join_next_with_id().await else {
            break;
        };
        match joined {
            Ok((id, (idx, Ok(outcome)))) => {
                task_ids.remove(&id);
                slots[idx] = Some(outcome);
            }
            Ok((id, (_, Err(message)))) => {
                task_ids.remove(&id);
                join_set.abort_all();
                while join_set.join_next().await.is_some() {}
                return Err(message);
            }
            Err(join_err) => {
                if let Some(idx) = task_ids.remove(&join_err.id()) {
                    slots[idx] = Some(SlotOutcome::Failure(Warning::with_url(
                        WarningCode::AttachmentDownloadFailed,
                        format!("attachment download task failed unexpectedly: {join_err}"),
                        candidates[idx].identity.clone(),
                    )));
                }
            }
        }
    }
    Ok(slots
        .into_iter()
        .enumerate()
        .map(|(idx, slot)| {
            slot.unwrap_or_else(|| {
                SlotOutcome::Failure(Warning::with_url(
                    WarningCode::AttachmentDownloadFailed,
                    "attachment download produced no outcome".to_string(),
                    candidates[idx].identity.clone(),
                ))
            })
        })
        .collect())
}

fn escape_link_text(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for ch in text.chars() {
        if matches!(ch, '\\' | '[' | ']' | '<' | '>') {
            out.push('\\');
        }
        out.push(ch);
    }
    out
}

fn local_target_with_fragment(rel_path: &str, fragment: Option<&str>) -> String {
    let mut target = rel_path.to_string();
    if let Some(fragment) = fragment {
        target.push('#');
        target.push_str(fragment);
    }
    let needs_angle = target.chars().any(|ch| {
        ch.is_whitespace() || ch.is_control() || matches!(ch, '(' | ')' | '<' | '>' | '\\')
    });
    if !needs_angle {
        return target;
    }
    let mut wrapped = String::with_capacity(target.len() + 2);
    wrapped.push('<');
    for ch in target.chars() {
        match ch {
            '\\' | '<' | '>' => {
                wrapped.push('\\');
                wrapped.push(ch);
            }
            '\n' => wrapped.push_str("%0A"),
            '\r' => wrapped.push_str("%0D"),
            _ => wrapped.push(ch),
        }
    }
    wrapped.push('>');
    wrapped
}

/// Pure naming/assembly over slot outcomes: returns bundle-local relative paths per slot,
/// the resolution metadata/warnings/body, and `(temp_path, relative_path)` rename moves.
fn build_result(
    markdown: &str,
    plan: &AttachmentPlan,
    outcomes: Vec<SlotOutcome>,
) -> (
    Vec<Option<String>>,
    AttachmentResolution,
    Vec<(PathBuf, String)>,
) {
    let name_items: Vec<(String, String, String)> = outcomes
        .iter()
        .enumerate()
        .filter_map(|(idx, outcome)| match outcome {
            SlotOutcome::Success { .. } => {
                let candidate = &plan.candidates[idx];
                Some((
                    candidate.stem.clone(),
                    naming::sha256_hex(candidate.identity.as_bytes()),
                    candidate.ext.clone(),
                ))
            }
            SlotOutcome::Failure(_) => None,
        })
        .collect();
    let mut filenames = crate::assets::assign_asset_filenames(&name_items).into_iter();

    let mut rel_paths = Vec::with_capacity(outcomes.len());
    let mut attachments = Vec::new();
    let mut warnings = Vec::new();
    let mut moves = Vec::new();
    for (idx, outcome) in outcomes.into_iter().enumerate() {
        match outcome {
            SlotOutcome::Success {
                temp_path,
                bytes,
                sha256,
                media_type,
            } => {
                let filename = filenames
                    .next()
                    .unwrap_or_else(|| format!("attachment-{idx}.bin"));
                let rel = format!("attachments/{filename}");
                attachments.push(AttachmentMetadata {
                    url: plan.candidates[idx].identity.clone(),
                    path: rel.clone(),
                    bytes,
                    sha256,
                    media_type,
                });
                moves.push((temp_path, rel.clone()));
                rel_paths.push(Some(rel));
            }
            SlotOutcome::Failure(warning) => {
                warnings.push(warning);
                rel_paths.push(None);
            }
        }
    }

    let mut edits: BTreeMap<usize, (Range<usize>, String)> = BTreeMap::new();
    for occurrence in &plan.occurrences {
        let Some(Some(rel)) = rel_paths.get(occurrence.candidate_index) else {
            continue;
        };
        let target = local_target_with_fragment(rel, occurrence.fragment.as_deref());
        let replacement = match occurrence.kind {
            OccurrenceKind::InlineOrRef => target,
            OccurrenceKind::Autolink => {
                format!("[{}]({target})", escape_link_text(&occurrence.parser_url))
            }
        };
        edits
            .entry(occurrence.span.start)
            .or_insert((occurrence.span.clone(), replacement));
    }
    let rewritten = markdown::splice(markdown, edits.into_values());
    (
        rel_paths,
        AttachmentResolution {
            markdown: rewritten,
            attachments,
            warnings,
        },
        moves,
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn url(raw: &str) -> Url {
        Url::parse(raw).unwrap()
    }

    fn fake_outcomes(plan: &AttachmentPlan, fail_indices: &[usize]) -> Vec<SlotOutcome> {
        plan.candidates
            .iter()
            .enumerate()
            .map(|(idx, candidate)| {
                if fail_indices.contains(&idx) {
                    SlotOutcome::Failure(Warning::with_url(
                        crate::error::WarningCode::AttachmentDownloadFailed,
                        "failed",
                        candidate.identity.clone(),
                    ))
                } else {
                    SlotOutcome::Success {
                        temp_path: std::path::PathBuf::from(format!("part-{idx}")),
                        bytes: 10,
                        sha256: "ab".repeat(32),
                        media_type: Some("application/pdf".to_string()),
                    }
                }
            })
            .collect()
    }

    fn plan(markdown: &str, flags: AttachmentFlags) -> AttachmentPlan {
        plan_attachments(markdown, &url("https://page.example/docs/page"), flags)
    }

    fn apply(
        markdown: &str,
        plan: &AttachmentPlan,
        outcomes: Vec<SlotOutcome>,
    ) -> (String, Vec<AttachmentMetadata>) {
        let (_, res, _) = build_result(markdown, plan, outcomes);
        (res.markdown, res.attachments)
    }

    #[test]
    fn candidate_classification_flags_and_local_asset_exclusion() {
        let md = "[pdf](a.pdf) [csv](b.csv) [epub](c.epub) [txt](d.txt) \
                  [docx](e.docx) [zip](f.zip) [exe](SETUP.EXE) [enc](setup%2Eexe) \
                  [page](/page.html) [json](/data.json) [dl](/download) \
                  [assets](assets/a.pdf) [dotassets](./assets/b.pdf) \
                  [rel](sub/rel.pdf) [cred](https://u:p@x/c.pdf) [mail](mailto:a@b.c) \
                  [img-syntax] ![img](g.pdf)";
        let default = plan(
            md,
            AttachmentFlags {
                documents: true,
                ..Default::default()
            },
        );
        let default_paths: Vec<String> = default
            .candidates
            .iter()
            .map(|c| c.identity.clone())
            .collect();
        assert_eq!(
            default_paths,
            vec![
                "https://page.example/docs/a.pdf",
                "https://page.example/docs/b.csv",
                "https://page.example/docs/c.epub",
                "https://page.example/docs/d.txt",
                "https://page.example/docs/sub/rel.pdf",
            ]
        );

        let none = plan(md, AttachmentFlags::default());
        assert!(none.candidates.is_empty());

        let risky_only = plan(
            md,
            AttachmentFlags {
                documents: false,
                risky_documents: true,
                attachments: false,
            },
        );
        assert_eq!(risky_only.candidates.len(), 1);
        assert_eq!(
            risky_only.candidates[0].identity,
            "https://page.example/docs/e.docx"
        );

        let attach_only = plan(
            md,
            AttachmentFlags {
                documents: false,
                risky_documents: false,
                attachments: true,
            },
        );
        let attach_ids: Vec<&str> = attach_only
            .candidates
            .iter()
            .map(|c| c.identity.as_str())
            .collect();
        assert_eq!(attach_ids, vec!["https://page.example/docs/f.zip"]);
    }

    #[test]
    fn plan_skips_page_self_fragments_and_empty_destinations() {
        let flags = AttachmentFlags {
            documents: true,
            ..Default::default()
        };
        let manual = url("https://page.example/manual.pdf");
        let md = "[contents](#toc) [empty]() [other](/manual.pdf?x=1) [self](/manual.pdf#part)";
        let p = plan_attachments(md, &manual, flags);
        let identities: Vec<&str> = p.candidates.iter().map(|c| c.identity.as_str()).collect();
        assert_eq!(identities, vec!["https://page.example/manual.pdf?x=1"]);
        assert_eq!(p.occurrences.len(), 1, "{:?}", p.occurrences);

        let notes = url("https://page.example/notes.txt");
        let self_links = "[contents](#toc) [empty]()";
        let p = plan_attachments(self_links, &notes, flags);
        assert!(p.candidates.is_empty(), "{:?}", p.candidates);
        assert!(p.occurrences.is_empty(), "{:?}", p.occurrences);
    }

    #[test]
    fn escaped_definition_label_bytes_stay_exact_when_destination_rewrites() {
        let md = "[x][a\\]: b]\n\n[a\\]: b]: https://example.com/a.pdf \"Title\"\n";
        let flags = AttachmentFlags {
            documents: true,
            ..Default::default()
        };
        let p = plan(md, flags);
        assert_eq!(p.candidates.len(), 1, "{:?}", p.candidates);
        assert_eq!(p.occurrences.len(), 1, "{:?}", p.occurrences);
        let outcomes = fake_outcomes(&p, &[]);
        let (rewritten, meta) = apply(md, &p, outcomes);
        assert_eq!(meta.len(), 1, "{meta:?}");
        assert_eq!(
            rewritten,
            format!("[x][a\\]: b]\n\n[a\\]: b]: {} \"Title\"\n", meta[0].path),
            "only the definition destination token changes"
        );
    }

    #[test]
    fn naming_golden_vectors_and_success_only_collision_extension() {
        let vectors = [
            (
                "https://files.example/files/My%20Report.tar.gz",
                "My-Report",
                "tar.gz",
            ),
            (
                "https://files.example/ARCHIVE.TAR.BZ2",
                "ARCHIVE",
                "tar.bz2",
            ),
            ("https://files.example/a.tar.xz", "a", "tar.xz"),
            ("https://files.example/b.tar.zst", "b", "tar.zst"),
            ("https://files.example/UPPER.PDF", "UPPER", "pdf"),
            ("https://files.example/.pdf", "attachment", "pdf"),
            ("https://files.example/%%%20.pdf", "attachment", "pdf"),
            ("https://files.example/simple.pdf", "simple", "pdf"),
        ];
        for (raw, stem, ext) in vectors {
            let (got_stem, got_ext) = attachment_stem_and_ext(&url(raw)).unwrap();
            assert_eq!(got_stem, stem, "{raw}");
            assert_eq!(got_ext, ext, "{raw}");
        }
        let long = format!("https://files.example/{}.pdf", "a".repeat(60));
        let (long_stem, _) = attachment_stem_and_ext(&url(&long)).unwrap();
        assert_eq!(long_stem, "a".repeat(48));

        let md = "[a](https://f.example/same.pdf) [fail](https://f.example/fail.pdf) [b](https://f.example/other/same.pdf)";
        let plan_res = plan(
            md,
            AttachmentFlags {
                documents: true,
                ..Default::default()
            },
        );
        assert_eq!(plan_res.candidates.len(), 3);
        let outcomes = fake_outcomes(&plan_res, &[1]);
        let (body, meta) = apply(md, &plan_res, outcomes);
        assert_eq!(meta.len(), 2, "{meta:?}");
        assert_eq!(meta[0].url, "https://f.example/same.pdf");
        assert_eq!(meta[1].url, "https://f.example/other/same.pdf");
        assert!(
            body.contains("[fail](https://f.example/fail.pdf)"),
            "{body}"
        );
        assert!(body.contains(&format!("]({})", meta[0].path)));
        assert!(body.contains(&format!("]({})", meta[1].path)));
        for m in &meta {
            let name = m.path.strip_prefix("attachments/").unwrap();
            assert!(name.starts_with("same-"), "{name}");
            assert!(name.ends_with(".pdf"), "{name}");
            assert_eq!(name.len(), "same-".len() + 8 + ".pdf".len(), "{name}");
        }

        let h1 = format!("{}{}", "12345678", "a".repeat(56));
        let h2 = format!("{}{}", "12345678", "b".repeat(56));
        let names = crate::assets::assign_asset_filenames(&[
            ("doc".to_string(), h1, "tar.gz".to_string()),
            ("doc".to_string(), h2, "tar.gz".to_string()),
        ]);
        assert_eq!(
            names,
            vec!["doc-12345678aaaa.tar.gz", "doc-12345678bbbb.tar.gz"]
        );
    }

    #[tokio::test]
    async fn aborted_attachment_task_cleans_staging_via_workspace_drop_mid_stream() {
        use std::io::{Read as _, Write as _};
        use std::sync::atomic::{AtomicBool, Ordering};
        use std::time::Duration;

        // Slow trickle server: sends headers + PDF magic, signals first chunk, then trickles.
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let started_stream = Arc::new(AtomicBool::new(false));
        let started_for_server = Arc::clone(&started_stream);
        let server = std::thread::spawn(move || {
            if let Ok((mut stream, _)) = listener.accept() {
                let mut buf = [0u8; 1024];
                let _ = stream.read(&mut buf);
                let _ = stream.write_all(b"HTTP/1.1 200 OK\r\nContent-Type: application/pdf\r\nContent-Length: 10000000\r\nConnection: close\r\n\r\n%PDF-1.7\n");
                let _ = stream.flush();
                started_for_server.store(true, Ordering::SeqCst);
                for _ in 0..200 {
                    if stream.write_all(b"0123456789abcdef").is_err() {
                        break;
                    }
                    let _ = stream.flush();
                    std::thread::sleep(Duration::from_millis(20));
                }
            }
        });

        let dest = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("target/unit-test-tmp")
            .join(format!("abort-staging-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dest);
        std::fs::create_dir_all(&dest).unwrap();

        let workspace =
            crate::bundle::StagingWorkspace::create(&dest, "example.com-test-00000000").unwrap();
        let staging_path = workspace.path().to_path_buf();
        let config = crate::config::CaptureConfig::new(&dest)
            .with_timeout(Duration::from_secs(30))
            .with_retries(0);
        let http = HttpClient::new(&config).unwrap();
        let scheduler = Arc::new(Scheduler::new(1, Duration::ZERO));
        let page_url = url(&format!("http://127.0.0.1:{port}/page"));
        let markdown = format!("[slow](http://127.0.0.1:{port}/slow.pdf)");

        let handle = tokio::spawn(async move {
            // Workspace owned inside the task: dropped if task future is aborted.
            let _owner = workspace;
            process_attachments(
                &markdown,
                &page_url,
                AttachmentFlags {
                    documents: true,
                    ..Default::default()
                },
                _owner.path(),
                &http,
                &scheduler,
            )
            .await
        });

        // Wait for streaming to be mid-body inside staging.
        for _ in 0..200 {
            if started_stream.load(Ordering::SeqCst)
                && staging_path.exists()
                && std::fs::read_dir(&staging_path)
                    .map(|mut i| i.next().is_some())
                    .unwrap_or(false)
            {
                break;
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        assert!(
            started_stream.load(Ordering::SeqCst),
            "server started streaming"
        );

        handle.abort();
        let joined = handle.await;
        assert!(joined.is_err(), "task was cancelled");

        assert!(
            !staging_path.exists(),
            "aborted mid-stream task removed its staging immediately"
        );
        let leftovers: Vec<_> = std::fs::read_dir(&dest)
            .unwrap()
            .filter_map(Result::ok)
            .filter(|e| {
                e.file_name()
                    .to_string_lossy()
                    .starts_with(".grubby-hands.staging.")
            })
            .collect();
        assert!(
            leftovers.is_empty(),
            "no staging dirs remain after abort: {leftovers:?}"
        );
        drop(server);
        let _ = std::fs::remove_dir_all(&dest);
    }

    #[tokio::test]
    async fn process_attachments_local_staging_io_error_is_bundle_assembly_failed() {
        use std::io::{Read as _, Write as _};
        use std::time::Duration;

        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let server = std::thread::spawn(move || {
            if let Ok((mut stream, _)) = listener.accept() {
                let mut buf = [0u8; 1024];
                let _ = stream.read(&mut buf);
                let body = b"%PDF-1.7\nstaging-file\n";
                let head = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: application/pdf\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                    body.len()
                );
                let _ = stream.write_all(head.as_bytes());
                let _ = stream.write_all(body);
                let _ = stream.flush();
            }
        });

        let dir = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("target/unit-test-tmp")
            .join(format!("att-local-io-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let staging_file = dir.join("not-a-directory");
        std::fs::write(&staging_file, b"regular file").unwrap();
        let config = crate::config::CaptureConfig::new(&dir)
            .with_timeout(Duration::from_secs(5))
            .with_retries(2);
        let http = HttpClient::new(&config).unwrap();
        let scheduler = Arc::new(Scheduler::new(1, Duration::ZERO));
        let page_url = url(&format!("http://127.0.0.1:{port}/page"));
        let markdown = format!("[doc](http://127.0.0.1:{port}/doc.pdf)");

        let result = process_attachments(
            &markdown,
            &page_url,
            AttachmentFlags {
                documents: true,
                ..Default::default()
            },
            &staging_file,
            &http,
            &scheduler,
        )
        .await;
        server.join().unwrap();

        let error = result.expect_err("local staging open failure is fatal, not a warning");
        assert_eq!(
            error.code,
            EntryErrorCode::BundleAssemblyFailed,
            "{error:?}"
        );
        assert!(
            error.message.contains("failed to open staging file"),
            "{error:?}"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn link_rewrite_matrix_preserves_text_titles_fragments_and_untouched_bytes() {
        let md = concat!(
            "[inline](https://f.example/doc.pdf \"My title\") prose\n",
            "[ang](<https://f.example/angle.pdf>) after\n",
            "[r1][ref] middle [r2][ref] and [col][] [short]\n",
            "<https://f.example/auto.pdf#page=3> and <https://f.example/nofrag.pdf>\n",
            "[q](https://f.example/q.pdf?a[]=1&b=2) [e](https://f.example/ent.pdf?a=1&amp;b=2)\n",
            "\n<Frame>\n\n[jx](https://f.example/jx.pdf)\n\n</Frame>\n\n",
            "![pic](pic.png) <a href=\"https://f.example/rawhtml.pdf\">raw</a> [bad](https://f.example/bad.pdf#frag)\n",
            "[r1again][ref]\n\n",
            "[ref]: https://f.example/ref.pdf#page=1 \"Ref Title\"\n",
            "[col]: https://f.example/col.pdf\n",
            "[short]: https://f.example/short.pdf\n",
        );
        let flags = AttachmentFlags {
            documents: true,
            ..Default::default()
        };
        let p = plan(md, flags);
        let ids: Vec<&str> = p.candidates.iter().map(|c| c.identity.as_str()).collect();
        assert_eq!(ids.len(), 11, "{ids:#?}");
        assert!(!ids.contains(&"https://f.example/rawhtml.pdf"));
        let bad_idx = ids
            .iter()
            .position(|id| *id == "https://f.example/bad.pdf")
            .unwrap();
        let outcomes = fake_outcomes(&p, &[bad_idx]);
        let (rewritten, meta) = apply(md, &p, outcomes);
        assert_eq!(meta.len(), 10);

        let path_for = |prefix: &str| -> String {
            meta.iter()
                .find(|m| m.url.starts_with(prefix))
                .unwrap_or_else(|| panic!("missing {prefix} in {meta:?}"))
                .path
                .clone()
        };

        assert!(
            rewritten.contains(&format!(
                "[inline]({} \"My title\") prose\n",
                path_for("https://f.example/doc.pdf")
            )),
            "{rewritten}"
        );
        assert!(
            rewritten.contains(&format!(
                "[ang]({}) after\n",
                path_for("https://f.example/angle.pdf")
            )),
            "{rewritten}"
        );
        let ref_path = path_for("https://f.example/ref.pdf");
        assert!(
            rewritten.contains("[r1][ref] middle [r2][ref] and [col][] [short]\n"),
            "{rewritten}"
        );
        assert!(rewritten.contains("[r1again][ref]"), "{rewritten}");
        assert!(
            rewritten.contains(&format!("[ref]: {ref_path}#page=1 \"Ref Title\"\n")),
            "{rewritten}"
        );
        assert_eq!(
            rewritten.matches(&ref_path).count(),
            1,
            "definition replaced once: {rewritten}"
        );
        assert!(
            rewritten.contains(&format!(
                "[col]: {}\n",
                path_for("https://f.example/col.pdf")
            )),
            "{rewritten}"
        );
        assert!(
            rewritten.contains(&format!(
                "[short]: {}\n",
                path_for("https://f.example/short.pdf")
            )),
            "{rewritten}"
        );

        let auto_path = path_for("https://f.example/auto.pdf");
        assert!(
            rewritten.contains(&format!(
                "[https://f.example/auto.pdf#page=3]({auto_path}#page=3)"
            )),
            "{rewritten}"
        );
        assert!(
            !rewritten.contains("<https://f.example/auto.pdf"),
            "{rewritten}"
        );
        let nofrag_path = path_for("https://f.example/nofrag.pdf");
        assert!(
            rewritten.contains(&format!("[https://f.example/nofrag.pdf]({nofrag_path})")),
            "{rewritten}"
        );

        let q_path = path_for("https://f.example/q.pdf");
        let e_path = path_for("https://f.example/ent.pdf");
        assert!(rewritten.contains(&format!("[q]({q_path})")), "{rewritten}");
        assert!(rewritten.contains(&format!("[e]({e_path})")), "{rewritten}");
        assert_eq!(
            p.candidates
                .iter()
                .find(|c| c.identity.contains("/q.pdf"))
                .unwrap()
                .identity,
            "https://f.example/q.pdf?a[]=1&b=2"
        );
        assert_eq!(
            p.candidates
                .iter()
                .find(|c| c.identity.contains("/ent.pdf"))
                .unwrap()
                .identity,
            "https://f.example/ent.pdf?a=1&b=2"
        );

        assert!(
            rewritten.contains(&format!(
                "<Frame>\n\n[jx]({})\n\n</Frame>",
                path_for("https://f.example/jx.pdf")
            )),
            "{rewritten}"
        );
        assert!(rewritten.contains("![pic](pic.png) <a href=\"https://f.example/rawhtml.pdf\">raw</a> [bad](https://f.example/bad.pdf#frag)\n"), "{rewritten}");

        let shared_md = "![img][r] and [doc][r]\n\n[r]: assets/img-12345678.png\n";
        let p2 = plan(shared_md, flags);
        assert!(p2.candidates.is_empty(), "{p2:?}");
    }
}
