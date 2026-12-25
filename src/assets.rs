//! Content image selection, placeholder pipeline, HTTP/data resolution, bounded data
//! identifiers, deterministic asset naming, and Markdown rewriting.

use std::collections::{HashMap, HashSet};

use base64::Engine;
use dom_query::NodeRef;
use percent_encoding::percent_decode_str;
use serde::{Deserialize, Serialize};
use url::Url;

#[cfg(test)]
use crate::config::CaptureConfig;
use crate::dom;
use crate::error::{Warning, WarningCode};
use crate::http::{HttpClient, ImageFetchError, MAX_IMAGE_BYTES, Scheduler};
use crate::markdown;
use crate::naming;

/// Asset metadata recorded in `metadata.json`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct AssetMetadata {
    pub url: String,
    pub path: String,
    pub bytes: u64,
    pub sha256: String,
    pub media_type: String,
}

/// A saved asset's bundle-relative path and exact bytes.
#[derive(Debug, Clone)]
pub(crate) struct AssetFile {
    pub path: String,
    pub bytes: Vec<u8>,
}

/// Result of the image pipeline for one bundle.
#[derive(Debug, Clone)]
pub(crate) struct ImageResolution {
    pub markdown: String,
    pub assets: Vec<AssetMetadata>,
    pub files: Vec<AssetFile>,
    pub warnings: Vec<Warning>,
}

/// A selected image source before resolution, aligned with its placeholder index.
#[derive(Debug, Clone)]
struct SelectedSource {
    /// Resolved absolute URI string (or the literal `data:` URI).
    resolved: String,
}

/// Base prefix for internal placeholders embedded in Markdown image destinations
/// before rewriting. Random bytes are appended per image pipeline run so page text
/// cannot accidentally match the token.
const PLACEHOLDER_TOKEN: &str = "grubbyhandsassetplaceholder";

#[derive(Debug, Clone)]
struct PlaceholderScheme {
    prefix: String,
}

impl PlaceholderScheme {
    fn random() -> Self {
        Self {
            prefix: format!("{PLACEHOLDER_TOKEN}{}-", naming::nonce16()),
        }
    }

    fn token(&self, index: usize) -> String {
        // The trailing non-digit terminator prevents token 1 from matching inside token 10.
        format!("{}{index}x", self.prefix)
    }

    fn parse_at(&self, markdown: &str, start: usize) -> Option<(usize, usize, usize)> {
        if !markdown[start..].starts_with(&self.prefix) {
            return None;
        }
        let bytes = markdown.as_bytes();
        let digits_start = start + self.prefix.len();
        let mut end = digits_start;
        while end < bytes.len() && bytes[end].is_ascii_digit() {
            end += 1;
        }
        if end == digits_start || end >= bytes.len() || bytes[end] != b'x' {
            return None;
        }
        let index = markdown[digits_start..end].parse::<usize>().ok()?;
        Some((digits_start, end, index))
    }
}

#[derive(Debug, Clone, Copy)]
enum Descriptor {
    Width(f64),
    Density(f64),
}

fn parse_srcset_descriptor(raw: &str) -> Option<Descriptor> {
    let mut tokens = raw.split_whitespace();
    let token = tokens.next()?;
    if tokens.next().is_some() {
        return None;
    }
    let lower = token.to_ascii_lowercase();
    if let Some(num) = lower.strip_suffix('w') {
        match num.parse::<f64>() {
            Ok(width) if width.is_finite() && width > 0.0 => Some(Descriptor::Width(width)),
            _ => None,
        }
    } else if let Some(num) = lower.strip_suffix('x') {
        match num.parse::<f64>() {
            Ok(density) if density.is_finite() && density > 0.0 => {
                Some(Descriptor::Density(density))
            }
            _ => None,
        }
    } else {
        None
    }
}

fn parse_srcset(input: &str) -> Vec<(String, Descriptor)> {
    let mut out = Vec::new();
    let bytes = input.as_bytes();
    let mut pos = 0;
    while pos < bytes.len() {
        while pos < bytes.len() && (bytes[pos].is_ascii_whitespace() || bytes[pos] == b',') {
            pos += 1;
        }
        if pos >= bytes.len() {
            break;
        }
        // A candidate URL runs to ASCII whitespace; commas are preserved inside it
        // (data URIs and other comma-containing URLs), except trailing commas,
        // which act as candidate separators with no descriptors.
        let url_start = pos;
        while pos < bytes.len() && !bytes[pos].is_ascii_whitespace() {
            pos += 1;
        }
        let mut url = &input[url_start..pos];
        let trailing_commas = url.bytes().rev().take_while(|b| *b == b',').count();
        if trailing_commas > 0 {
            url = &url[..url.len() - trailing_commas];
            if !url.is_empty() {
                out.push((url.to_string(), Descriptor::Density(1.0)));
            }
            continue;
        }
        while pos < bytes.len() && bytes[pos].is_ascii_whitespace() {
            pos += 1;
        }
        let desc_start = pos;
        while pos < bytes.len() && bytes[pos] != b',' {
            pos += 1;
        }
        let desc_raw = input[desc_start..pos].trim();
        let descriptor = if desc_raw.is_empty() {
            Some(Descriptor::Density(1.0))
        } else {
            parse_srcset_descriptor(desc_raw)
        };
        if pos < bytes.len() && bytes[pos] == b',' {
            pos += 1;
        }
        if let Some(descriptor) = descriptor {
            out.push((url.to_string(), descriptor));
        }
    }
    out
}

/// Choose the deterministic candidate from a `srcset` attribute value.
pub(crate) fn select_srcset_candidate(input: &str) -> Option<String> {
    let candidates = parse_srcset(input);
    if candidates.is_empty() {
        return None;
    }
    let has_width = candidates
        .iter()
        .any(|(_, d)| matches!(d, Descriptor::Width(_)));
    let mut best: Option<(usize, f64)> = None;
    for (idx, (_, desc)) in candidates.iter().enumerate() {
        let value = match (has_width, desc) {
            (true, Descriptor::Width(w)) => *w,
            (true, _) => continue,
            (false, Descriptor::Density(d)) => *d,
            (false, Descriptor::Width(_)) => continue,
        };
        match best {
            Some((_, best_value)) if value <= best_value => {}
            _ => best = Some((idx, value)),
        }
    }
    best.map(|(idx, _)| candidates[idx].0.clone())
}

fn select_from_element(node: &NodeRef<'_>) -> Option<String> {
    // Lazy attributes first, then ordinary srcset/src.
    if let Some(value) = node.attr("data-srcset")
        && let Some(chosen) = select_srcset_candidate(&value)
    {
        return Some(chosen);
    }
    for attr in ["data-src", "data-original", "data-lazy-src"] {
        if let Some(value) = node.attr(attr) {
            let trimmed = value.trim();
            if !trimmed.is_empty() {
                return Some(trimmed.to_string());
            }
        }
    }
    if let Some(value) = node.attr("srcset")
        && let Some(chosen) = select_srcset_candidate(&value)
    {
        return Some(chosen);
    }
    if let Some(value) = node.attr("src") {
        let trimmed = value.trim();
        if !trimmed.is_empty() {
            return Some(trimmed.to_string());
        }
    }
    None
}

/// The `<picture>` element directly wrapping `img`, if any.
fn picture_parent<'a>(img: &NodeRef<'a>) -> Option<NodeRef<'a>> {
    img.parent().filter(|parent| parent.has_name("picture"))
}

fn select_picture_source(img: &NodeRef<'_>) -> String {
    if let Some(picture) = picture_parent(img) {
        for source in picture.element_children() {
            if !source.has_name("source") {
                continue;
            }
            if let Some(media_type) = source.attr("type") {
                let trimmed = media_type.trim().to_ascii_lowercase();
                if !trimmed.is_empty() && !trimmed.starts_with("image/") {
                    continue;
                }
            }
            if let Some(candidate) = select_from_element(&source) {
                return candidate;
            }
        }
    }
    select_from_element(img).unwrap_or_default()
}

fn is_data_uri(raw: &str) -> bool {
    raw.as_bytes()
        .get(..5)
        .is_some_and(|prefix| prefix.eq_ignore_ascii_case(b"data:"))
}

fn resolve_reference(raw: &str, base_url: &Url) -> String {
    let trimmed = raw.trim();
    if is_data_uri(trimmed) {
        return trimmed.to_string();
    }
    match base_url.join(trimmed) {
        Ok(url) => url.as_str().to_string(),
        Err(_) => trimmed.to_string(),
    }
}

/// Replace `data:` link targets with their bounded identifier so payloads never
/// reach `index.md`.
fn bound_data_links(root: NodeRef<'_>) {
    for link in dom::select(root, "a[href], area[href]") {
        let Some(href) = link.attr("href") else {
            continue;
        };
        let trimmed = href.trim();
        if is_data_uri(trimmed) {
            let identifier = naming::data_identifier(trimmed, &data_uri_normalized_media(trimmed));
            link.set_attr("href", &identifier);
        }
    }
}

/// Point every content image under `root` at a placeholder (dropping images without a
/// usable source and unwrapping `<picture>`), bound `data:` links, and return the
/// resolved source behind each placeholder index.
fn normalize_content_images(
    root: NodeRef<'_>,
    base_url: &Url,
    placeholders: &PlaceholderScheme,
) -> Vec<SelectedSource> {
    let mut sources: Vec<SelectedSource> = Vec::new();
    for img in dom::select(root, "img") {
        let raw = select_picture_source(&img);
        if raw.trim().is_empty() {
            img.remove_from_parent();
            continue;
        }
        let resolved = resolve_reference(&raw, base_url);
        img.set_attr("src", &placeholders.token(sources.len()));
        sources.push(SelectedSource { resolved });
        img.remove_attrs(&[
            "srcset",
            "data-srcset",
            "data-src",
            "data-original",
            "data-lazy-src",
        ]);
        if let Some(picture) = picture_parent(&img)
            && picture.parent().is_some()
        {
            picture.replace_with(&img);
        }
    }
    bound_data_links(root);
    sources
}

/// Content Markdown whose image destinations are internal placeholders, with the
/// resolved source behind each placeholder index.
#[derive(Debug, Clone)]
pub(crate) struct ContentMarkdown {
    pub markdown: String,
    placeholders: PlaceholderScheme,
    sources: Vec<SelectedSource>,
}

impl ContentMarkdown {
    /// Normalize the content images under `root` in place and convert its children to
    /// Markdown once; [`process_images`] later resolves the surviving placeholders.
    pub(crate) fn from_dom(root: NodeRef<'_>, base_url: &Url) -> Self {
        let placeholders = PlaceholderScheme::random();
        let sources = normalize_content_images(root, base_url, &placeholders);
        let markdown = markdown::html_to_markdown(&root.inner_html());
        Self {
            markdown,
            placeholders,
            sources,
        }
    }
}

fn scan_surviving_placeholders(
    markdown_body: &str,
    placeholders: &PlaceholderScheme,
    source_count: usize,
) -> Vec<usize> {
    let mut seen = HashSet::new();
    let mut order = Vec::new();
    let mut search_from = 0usize;
    while let Some(rel) = markdown_body[search_from..].find(&placeholders.prefix) {
        let start = search_from + rel;
        if let Some((_, end, index)) = placeholders.parse_at(markdown_body, start) {
            if index < source_count && seen.insert(index) {
                order.push(index);
            }
            search_from = end + 1;
        } else {
            search_from = start + placeholders.prefix.len();
        }
    }
    order
}

fn data_uri_body(uri: &str) -> &str {
    uri.get(5..).unwrap_or("")
}

/// Parse the normalized media type of a `data:` URI (even if the URI is malformed).
fn data_uri_normalized_media(uri: &str) -> String {
    let metadata = data_uri_body(uri).split(',').next().unwrap_or("");
    let media = metadata.split(';').next().unwrap_or("");
    naming::normalized_media_type(media)
}

enum DataUriDecode {
    Bytes(Vec<u8>),
    Invalid(String),
    TooLarge,
}

fn decode_data_uri_payload(uri: &str) -> DataUriDecode {
    let Some((metadata, payload)) = data_uri_body(uri).split_once(',') else {
        return DataUriDecode::Invalid("data URI is missing a comma separator".to_string());
    };
    let is_base64 = metadata
        .split(';')
        .skip(1)
        .any(|part| part.trim().eq_ignore_ascii_case("base64"));
    if is_base64 {
        // Percent-decode before base64 decoding, then ignore ASCII whitespace.
        let decoded_payload = percent_decode_str(payload).collect::<Vec<u8>>();
        let Ok(text) = String::from_utf8(decoded_payload) else {
            return DataUriDecode::Invalid(
                "data URI base64 payload is not valid ASCII".to_string(),
            );
        };
        let cleaned: String = text.chars().filter(|c| !c.is_ascii_whitespace()).collect();
        // Reject obviously oversized payloads before allocating decoded bytes.
        if cleaned.len() > MAX_IMAGE_BYTES.saturating_mul(2) {
            return DataUriDecode::TooLarge;
        }
        // Accept unpadded base64 as web data URIs do, while keeping strict alphabet
        // and padding validation for malformed input.
        let decoded = if cleaned.contains('=') {
            base64::engine::general_purpose::STANDARD
                .decode(cleaned.as_bytes())
                .ok()
        } else {
            let remainder = cleaned.len() % 4;
            if remainder == 1 {
                None
            } else {
                let mut padded = cleaned.into_bytes();
                padded.extend(std::iter::repeat_n(b'=', (4 - remainder) % 4));
                base64::engine::general_purpose::STANDARD
                    .decode(&padded)
                    .ok()
            }
        };
        match decoded {
            Some(bytes) => {
                if bytes.len() > MAX_IMAGE_BYTES {
                    DataUriDecode::TooLarge
                } else {
                    DataUriDecode::Bytes(bytes)
                }
            }
            None => DataUriDecode::Invalid("data URI contains invalid base64".to_string()),
        }
    } else {
        let bytes: Vec<u8> = percent_decode_str(payload).collect();
        if bytes.len() > MAX_IMAGE_BYTES {
            DataUriDecode::TooLarge
        } else {
            DataUriDecode::Bytes(bytes)
        }
    }
}

struct SourceSuccess {
    source_uri: String,
    asset_url: String,
    media_type: String,
    extension: String,
    bytes: Vec<u8>,
    is_data: bool,
}

struct SourceFailure {
    warning: Warning,
    replacement: String,
}

enum SourceOutcome {
    Success(SourceSuccess),
    Failure(SourceFailure),
}

fn data_failure_outcome(
    source_uri: &str,
    normalized_media: &str,
    code: WarningCode,
    detail: &str,
) -> SourceOutcome {
    let identifier = naming::data_identifier(source_uri, normalized_media);
    let marker = naming::failed_data_marker(normalized_media, source_uri);
    let message = match code {
        WarningCode::ImageDownloadFailed => format!("failed to decode data image: {detail}"),
        WarningCode::ImageTooLarge => "data image exceeds the image size bound".to_string(),
        WarningCode::ImageUnsupportedSource => {
            format!("data image media type {normalized_media} is not a supported image type")
        }
        _ => detail.to_string(),
    };
    SourceOutcome::Failure(SourceFailure {
        warning: Warning::with_url(code, message, identifier),
        replacement: marker,
    })
}

/// Markdown pointy-bracket destination (`<...>`), so raw sources with spaces or
/// parentheses keep the image syntax intact.
fn markdown_angle_destination(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len() + 2);
    out.push('<');
    for ch in raw.chars() {
        match ch {
            '<' | '>' | '\\' => {
                out.push('\\');
                out.push(ch);
            }
            '\n' => out.push_str("%0A"),
            '\r' => out.push_str("%0D"),
            _ => out.push(ch),
        }
    }
    out.push('>');
    out
}

fn plain_failure_outcome(source_uri: &str, code: WarningCode, message: String) -> SourceOutcome {
    SourceOutcome::Failure(SourceFailure {
        warning: Warning::with_url(code, message, source_uri.to_string()),
        replacement: markdown_angle_destination(source_uri),
    })
}

fn task_failure_outcome(source_uri: &str, detail: &str) -> SourceOutcome {
    if is_data_uri(source_uri) {
        let normalized = data_uri_normalized_media(source_uri);
        data_failure_outcome(
            source_uri,
            &normalized,
            WarningCode::ImageDownloadFailed,
            detail,
        )
    } else {
        plain_failure_outcome(
            source_uri,
            WarningCode::ImageDownloadFailed,
            detail.to_string(),
        )
    }
}

async fn resolve_source_uri(
    source_uri: &str,
    http: &HttpClient,
    scheduler: &std::sync::Arc<Scheduler>,
) -> SourceOutcome {
    if is_data_uri(source_uri) {
        let normalized = data_uri_normalized_media(source_uri);
        let Some(extension) = naming::image_extension_for_media_type(&normalized) else {
            return data_failure_outcome(
                source_uri,
                &normalized,
                WarningCode::ImageUnsupportedSource,
                "",
            );
        };
        return match decode_data_uri_payload(source_uri) {
            DataUriDecode::Bytes(bytes) => {
                let identifier = naming::data_identifier(source_uri, &normalized);
                let media_type = naming::canonical_image_media_type(&normalized)
                    .map_or_else(|| normalized.clone(), str::to_string);
                SourceOutcome::Success(SourceSuccess {
                    source_uri: source_uri.to_string(),
                    asset_url: identifier,
                    media_type,
                    extension: extension.to_string(),
                    bytes,
                    is_data: true,
                })
            }
            DataUriDecode::Invalid(detail) => data_failure_outcome(
                source_uri,
                &normalized,
                WarningCode::ImageDownloadFailed,
                &detail,
            ),
            DataUriDecode::TooLarge => {
                data_failure_outcome(source_uri, &normalized, WarningCode::ImageTooLarge, "")
            }
        };
    }

    let Ok(url) = Url::parse(source_uri) else {
        return plain_failure_outcome(
            source_uri,
            WarningCode::ImageUnsupportedSource,
            "image source is not a valid absolute URL".to_string(),
        );
    };
    match url.scheme() {
        "http" | "https" => {
            if !url.username().is_empty() || url.password().is_some() {
                return plain_failure_outcome(
                    source_uri,
                    WarningCode::ImageUnsupportedSource,
                    "image URL contains embedded credentials and is not fetched".to_string(),
                );
            }
            match http.fetch_image(scheduler, &url).await {
                Ok(data) => SourceOutcome::Success(SourceSuccess {
                    source_uri: source_uri.to_string(),
                    asset_url: source_uri.to_string(),
                    media_type: data.media_type,
                    extension: data.extension,
                    bytes: data.bytes,
                    is_data: false,
                }),
                Err(ImageFetchError::TooLarge) => plain_failure_outcome(
                    source_uri,
                    WarningCode::ImageTooLarge,
                    "image exceeds the image size bound".to_string(),
                ),
                Err(ImageFetchError::DownloadFailed(detail)) => plain_failure_outcome(
                    source_uri,
                    WarningCode::ImageDownloadFailed,
                    format!("image download failed: {detail}"),
                ),
            }
        }
        scheme => plain_failure_outcome(
            source_uri,
            WarningCode::ImageUnsupportedSource,
            format!("unsupported image source scheme {scheme}:"),
        ),
    }
}

/// Assign deterministic `<stem>-<hash>.<ext>` filenames, extending hash suffixes on collision.
pub(crate) fn assign_asset_filenames(items: &[(String, String, String)]) -> Vec<String> {
    // Each item: (stem, full_sha256_hex, extension).
    let n = items.len();
    let mut lengths = vec![8usize; n];
    let build = |lengths: &[usize]| -> Vec<String> {
        items
            .iter()
            .enumerate()
            .map(|(i, (stem, hash, ext))| {
                let len = lengths[i].min(hash.len());
                format!("{stem}-{}.{ext}", &hash[..len])
            })
            .collect()
    };
    let mut names = build(&lengths);
    loop {
        let mut groups: HashMap<&str, Vec<usize>> = HashMap::new();
        for (i, name) in names.iter().enumerate() {
            groups.entry(name.as_str()).or_default().push(i);
        }
        let mut changed = false;
        for group in groups.values() {
            if group.len() > 1 {
                for &i in group {
                    let next = (lengths[i] + 4).min(64);
                    if next != lengths[i] {
                        lengths[i] = next;
                        changed = true;
                    }
                }
            }
        }
        if !changed {
            break;
        }
        names = build(&lengths);
    }
    // Astronomically unlikely fallback if full hashes collide.
    let mut seen = HashSet::new();
    for name in &mut names {
        if !seen.insert(name.clone()) {
            let mut counter = 2usize;
            loop {
                let candidate = format!("{name}-{counter}");
                if seen.insert(candidate.clone()) {
                    *name = candidate;
                    break;
                }
                counter += 1;
            }
        }
    }
    names
}

fn rewrite_placeholders(
    markdown: &str,
    placeholders: &PlaceholderScheme,
    replacements: &[Option<String>],
) -> String {
    let mut out = String::with_capacity(markdown.len());
    let mut cursor = 0usize;
    while let Some(rel) = markdown[cursor..].find(&placeholders.prefix) {
        let start = cursor + rel;
        if let Some((digits_start, end, index)) = placeholders.parse_at(markdown, start) {
            if let Some(Some(replacement)) = replacements.get(index) {
                out.push_str(&markdown[cursor..start]);
                out.push_str(replacement);
                cursor = end + 1;
            } else {
                out.push_str(&markdown[cursor..digits_start]);
                cursor = digits_start;
            }
        } else {
            let after_prefix = start + placeholders.prefix.len();
            out.push_str(&markdown[cursor..after_prefix]);
            cursor = after_prefix;
        }
    }
    out.push_str(&markdown[cursor..]);
    out
}

/// Resolve only the placeholders that survived Markdown conversion, and rewrite them to
/// local paths or bounded failure markers.
pub(crate) async fn process_images(
    content: &ContentMarkdown,
    http: &HttpClient,
    scheduler: &std::sync::Arc<Scheduler>,
) -> ImageResolution {
    let ContentMarkdown {
        markdown: preliminary,
        placeholders,
        sources,
    } = content;
    let surviving = scan_surviving_placeholders(preliminary, placeholders, sources.len());

    // Deduplicate surviving sources in first-appearance order before resolving.
    let mut unique_sources: Vec<String> = Vec::new();
    let mut source_index: HashMap<String, usize> = HashMap::new();
    let mut placeholder_to_outcome: Vec<Option<usize>> = vec![None; sources.len()];
    for &placeholder_idx in &surviving {
        let resolved = &sources[placeholder_idx].resolved;
        let outcome_idx = match source_index.get(resolved) {
            Some(&existing) => existing,
            None => {
                let idx = unique_sources.len();
                unique_sources.push(resolved.clone());
                source_index.insert(resolved.clone(), idx);
                idx
            }
        };
        placeholder_to_outcome[placeholder_idx] = Some(outcome_idx);
    }

    // Resolve unique sources with bounded concurrency; HTTP image fetches also share
    // the run scheduler's global permits and per-host gates.
    let mut slots: Vec<Option<SourceOutcome>> = (0..unique_sources.len()).map(|_| None).collect();
    let concurrency = scheduler.concurrency().max(1);
    let shared_http = std::sync::Arc::new(http.clone());
    let mut join_set: tokio::task::JoinSet<(usize, SourceOutcome)> = tokio::task::JoinSet::new();
    let mut task_ids: HashMap<tokio::task::Id, usize> = HashMap::new();
    let mut next = 0usize;
    while next < unique_sources.len() || !join_set.is_empty() {
        while next < unique_sources.len() && join_set.len() < concurrency {
            let idx = next;
            let source = unique_sources[next].clone();
            let http = std::sync::Arc::clone(&shared_http);
            let scheduler = std::sync::Arc::clone(scheduler);
            let handle = join_set.spawn(async move {
                let outcome = resolve_source_uri(&source, &http, &scheduler).await;
                (idx, outcome)
            });
            task_ids.insert(handle.id(), idx);
            next += 1;
        }
        let Some(joined) = join_set.join_next_with_id().await else {
            break;
        };
        match joined {
            Ok((id, (idx, outcome))) => {
                task_ids.remove(&id);
                slots[idx] = Some(outcome);
            }
            Err(join_err) => {
                let detail = format!("image resolution task failed unexpectedly: {join_err}");
                if let Some(idx) = task_ids.remove(&join_err.id()) {
                    slots[idx] = Some(task_failure_outcome(&unique_sources[idx], &detail));
                }
            }
        }
    }
    let outcomes: Vec<SourceOutcome> = slots
        .into_iter()
        .zip(unique_sources.iter())
        .map(|(slot, source)| {
            slot.unwrap_or_else(|| {
                task_failure_outcome(source, "image source resolution produced no outcome")
            })
        })
        .collect();

    // Assign filenames to successful outcomes in first-appearance order.
    let mut filename_by_outcome: Vec<Option<String>> = vec![None; outcomes.len()];
    let mut name_items: Vec<(String, String, String)> = Vec::new();
    let mut outcome_for_item: Vec<usize> = Vec::new();
    for (idx, outcome) in outcomes.iter().enumerate() {
        if let SourceOutcome::Success(success) = outcome {
            let stem = naming::asset_stem(&success.source_uri, success.is_data);
            let hash = naming::sha256_hex(success.source_uri.as_bytes());
            name_items.push((stem, hash, success.extension.clone()));
            outcome_for_item.push(idx);
        }
    }
    let filenames = assign_asset_filenames(&name_items);
    for (item_idx, filename) in filenames.into_iter().enumerate() {
        filename_by_outcome[outcome_for_item[item_idx]] = Some(filename);
    }

    // Build asset metadata/files and warnings.
    let mut assets = Vec::new();
    let mut files = Vec::new();
    let mut warnings = Vec::new();
    for (idx, outcome) in outcomes.iter().enumerate() {
        match outcome {
            SourceOutcome::Success(success) => {
                let Some(filename) = filename_by_outcome[idx].as_ref() else {
                    continue;
                };
                let path = format!("assets/{filename}");
                assets.push(AssetMetadata {
                    url: success.asset_url.clone(),
                    path: path.clone(),
                    bytes: success.bytes.len() as u64,
                    sha256: naming::sha256_hex(&success.bytes),
                    media_type: success.media_type.clone(),
                });
                files.push(AssetFile {
                    path,
                    bytes: success.bytes.clone(),
                });
            }
            SourceOutcome::Failure(failure) => {
                warnings.push(failure.warning.clone());
            }
        }
    }

    // Build replacement strings, then rewrite all placeholders in one pass.
    let mut replacements: Vec<Option<String>> = vec![None; sources.len()];
    for (placeholder_idx, outcome_slot) in placeholder_to_outcome.iter().enumerate() {
        let Some(outcome_idx) = *outcome_slot else {
            continue;
        };
        let replacement = match &outcomes[outcome_idx] {
            SourceOutcome::Success(_) => {
                let filename = filename_by_outcome[outcome_idx]
                    .as_deref()
                    .unwrap_or("image.img");
                format!("assets/{filename}")
            }
            SourceOutcome::Failure(failure) => failure.replacement.clone(),
        };
        replacements[placeholder_idx] = Some(replacement);
    }
    let markdown_body = rewrite_placeholders(preliminary, placeholders, &replacements);

    ImageResolution {
        markdown: markdown_body,
        assets,
        files,
        warnings,
    }
}

/// Build a dummy HTTP client/scheduler pair for data-only unit tests.
#[cfg(test)]
fn test_client() -> (HttpClient, std::sync::Arc<Scheduler>) {
    let config = CaptureConfig::new("unused");
    let http = HttpClient::new(&config).unwrap();
    let scheduler = std::sync::Arc::new(Scheduler::new(1, std::time::Duration::ZERO));
    (http, scheduler)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::naming::sha256_prefix;

    /// Normalize the images of an HTML body fragment, returning the serialized body.
    fn normalize_html(
        html: &str,
        base_url: &Url,
        placeholders: &PlaceholderScheme,
    ) -> (String, Vec<SelectedSource>) {
        let doc = dom::parse_html(html);
        let body = doc.body().unwrap();
        let sources = normalize_content_images(body, base_url, placeholders);
        (body.inner_html().to_string(), sources)
    }

    async fn process_html(
        html: &str,
        base_url: &Url,
        http: &HttpClient,
        scheduler: &std::sync::Arc<Scheduler>,
    ) -> ImageResolution {
        let content = {
            let doc = dom::parse_html(html);
            ContentMarkdown::from_dom(doc.body().unwrap(), base_url)
        };
        process_images(&content, http, scheduler).await
    }

    #[test]
    fn srcset_selection_rules() {
        assert_eq!(
            select_srcset_candidate("small.png 320w, large.png 1024w, medium.png 640w"),
            Some("large.png".to_string())
        );
        // ties go to earlier candidate
        assert_eq!(
            select_srcset_candidate("first.png 800w, second.png 800w"),
            Some("first.png".to_string())
        );
        // density when no width descriptors; default 1x
        assert_eq!(
            select_srcset_candidate("a.png 1x, b.png 2x, c.png 2x"),
            Some("b.png".to_string())
        );
        assert_eq!(
            select_srcset_candidate("one.png, two.png 1.5x"),
            Some("two.png".to_string())
        );
        assert_eq!(
            select_srcset_candidate("single.png"),
            Some("single.png".to_string())
        );
        assert_eq!(select_srcset_candidate("  "), None);
        // width descriptors win over densities
        assert_eq!(
            select_srcset_candidate("a.png 1x, b.png 640w"),
            Some("b.png".to_string())
        );
    }

    #[test]
    fn srcset_preserves_commas_inside_candidate_urls() {
        let data_uri = "data:image/png;base64,iVBORw0KGgo=";
        assert_eq!(
            select_srcset_candidate(&format!("{data_uri} 1x")),
            Some(data_uri.to_string())
        );
        assert_eq!(
            select_srcset_candidate(&format!("small.png 1x, {data_uri} 3x, large.png 2x")),
            Some(data_uri.to_string())
        );
        assert_eq!(
            select_srcset_candidate(
                "https://cdn.example/img/a,b.png 1024w, https://cdn.example/img/c.png 640w"
            ),
            Some("https://cdn.example/img/a,b.png".to_string())
        );
        // Trailing commas act as separators and missing descriptors default to 1x.
        assert_eq!(
            select_srcset_candidate("a.png 0.5x, b.png,"),
            Some("b.png".to_string())
        );
        assert_eq!(
            select_srcset_candidate("a.png, b.png"),
            Some("a.png".to_string())
        );
        assert_eq!(
            select_srcset_candidate("a.png, b.png 2x,"),
            Some("b.png".to_string())
        );
        assert_eq!(
            select_srcset_candidate("a.png 1x,, b.png 2x"),
            Some("b.png".to_string())
        );
        // Invalid candidates and extra descriptors are ignored.
        assert_eq!(
            select_srcset_candidate("bad.png 0w, bad2.png nope, good.png 1x"),
            Some("good.png".to_string())
        );
        assert_eq!(
            select_srcset_candidate("bad.png 1x 2x, good.png 1x"),
            Some("good.png".to_string())
        );
    }

    #[test]
    fn asset_filename_collision_extends_suffix_progressively() {
        let h1 = format!("{}{}", "1".repeat(8), "a".repeat(56));
        let h2 = format!("{}{}", "1".repeat(8), "b".repeat(56));
        // Same 8-char prefix, different later: both extend to 12.
        let items = vec![
            ("image".to_string(), h1.clone(), "png".to_string()),
            ("image".to_string(), h2.clone(), "png".to_string()),
        ];
        let names = assign_asset_filenames(&items);
        assert_eq!(names[0], format!("image-{}aaaa.png", "1".repeat(8)));
        assert_eq!(names[1], format!("image-{}bbbb.png", "1".repeat(8)));
        assert_ne!(names[0], names[1]);

        // Distinct stems do not trigger extension.
        let independent = vec![
            ("one".to_string(), h1.clone(), "png".to_string()),
            ("two".to_string(), h2.clone(), "png".to_string()),
        ];
        let names = assign_asset_filenames(&independent);
        assert!(names[0].starts_with("one-11111111.png"));
        assert!(names[1].starts_with("two-11111111.png"));
    }

    #[test]
    fn lazy_and_picture_source_selection() {
        let placeholders = PlaceholderScheme {
            prefix: PLACEHOLDER_TOKEN.to_string(),
        };
        let html = r#"
            <img src="/fallback.png" data-src="/lazy.png" alt="lazy">
            <img srcset="/small.png 300w, /big.png 900w" src="/fallback.png" alt="srcset">
            <picture>
                <source type="image/webp" srcset="/pic.webp 1x">
                <source type="image/png" srcset="/pic.png 2x">
                <img src="/pic-fallback.jpg" alt="pic">
            </picture>
            <picture>
                <source type="video/mp4" srcset="/skip.mp4">
                <img src="/after-skip.png" alt="skip">
            </picture>
            <img src="data:image/png;base64,iVBORw0KGgo=" alt="data">
            <img alt="no source">
        "#;
        let base = Url::parse("https://example.com/dir/page").unwrap();
        let (normalized, sources) = normalize_html(html, &base, &placeholders);
        let resolved: Vec<&str> = sources.iter().map(|s| s.resolved.as_str()).collect();
        assert_eq!(
            resolved,
            vec![
                "https://example.com/lazy.png",
                "https://example.com/big.png",
                "https://example.com/pic.webp",
                "https://example.com/after-skip.png",
                "data:image/png;base64,iVBORw0KGgo=",
            ]
        );
        assert!(!normalized.contains("data-src="));
        assert!(!normalized.contains("srcset="));
        assert!(!normalized.contains("no source"));
        assert!(normalized.contains("grubbyhandsassetplaceholder0"));
        assert!(!normalized.contains("<picture"));
        // Markdown conversion preserves placeholders exactly once.
        let md = markdown::html_to_markdown(&normalized);
        assert_eq!(
            scan_surviving_placeholders(&md, &placeholders, sources.len()),
            vec![0, 1, 2, 3, 4],
            "{md}"
        );
        assert!(md.contains("grubbyhandsassetplaceholder0"), "{md}");
    }

    #[test]
    fn non_ascii_image_sources_and_data_prefix_checks_are_char_boundary_safe() {
        let base = Url::parse("https://example.com/dir/page").unwrap();
        let placeholders = PlaceholderScheme {
            prefix: PLACEHOLDER_TOKEN.to_string(),
        };
        for src in ["图片.png", "ééé.png", "日本", "数据:图.png"] {
            let html = format!(r#"<p>Text</p><img src="{src}" alt="x">"#);
            let (normalized, sources) = normalize_html(&html, &base, &placeholders);
            assert_eq!(sources.len(), 1, "src {src}");
            assert!(
                normalized.contains("grubbyhandsassetplaceholder0"),
                "src {src}: {normalized}"
            );
            assert!(!is_data_uri(src), "src {src}");
        }
        assert!(is_data_uri("data:image/png;base64,AAAA"));
        assert!(is_data_uri("DATA:image/png;base64,AAAA"));
        assert!(!is_data_uri("图片.png"));
        assert!(!is_data_uri("数据:image/png"));
        assert_eq!(
            data_uri_body("data:image/png;base64,AAAA"),
            "image/png;base64,AAAA"
        );
        assert_eq!(data_uri_body("图片"), "");
    }

    #[test]
    fn placeholder_rewrite_is_single_pass_and_exact() {
        let placeholders = PlaceholderScheme {
            prefix: PLACEHOLDER_TOKEN.to_string(),
        };
        let replacements = vec![
            Some("assets/one.png".to_string()),
            Some("assets/grubbyhandsassetplaceholder0x.png".to_string()),
            None,
        ];
        let markdown = "A grubbyhandsassetplaceholder0x B grubbyhandsassetplaceholder1x \
            C grubbyhandsassetplaceholder2x D grubbyhandsassetplaceholder10x \
            E grubbyhandsassetplaceholder1y F grubbyhandsassetplaceholder0";
        let rewritten = rewrite_placeholders(markdown, &placeholders, &replacements);
        assert_eq!(
            rewritten,
            "A assets/one.png B assets/grubbyhandsassetplaceholder0x.png \
             C grubbyhandsassetplaceholder2x D grubbyhandsassetplaceholder10x \
             E grubbyhandsassetplaceholder1y F grubbyhandsassetplaceholder0"
        );
        assert_eq!(
            scan_surviving_placeholders(
                "A grubbyhandsassetplaceholder0 B grubbyhandsassetplaceholder1x C grubbyhandsassetplaceholder2y",
                &placeholders,
                2
            ),
            vec![1]
        );
    }

    #[tokio::test]
    async fn data_images_succeed_fail_and_use_bounded_identifiers() {
        let (http, scheduler) = test_client();
        let base = Url::parse("https://example.com/").unwrap();
        let png_bytes = b"\x89PNG\r\n\x1a\nhello";
        let b64 = base64::engine::general_purpose::STANDARD.encode(png_bytes);
        let good = format!("data:image/png;base64,{b64}");
        let html = format!(
            r#"<p>Intro text.</p>
            <img src="{good}" alt="good">
            <img src="data:text/plain;base64,aGVsbG8=" alt="plain">
            <img src="data:image/png;base64,!!!!" alt="invalid">
            <img src="data:image/svg+xml,%3Csvg%3E%3C/svg%3E" alt="svg">
            "#
        );
        let result = process_html(&html, &base, &http, &scheduler).await;
        assert_eq!(result.assets.len(), 2);
        assert_eq!(result.files.len(), 2);
        assert_eq!(result.warnings.len(), 2);
        // Assets ordered by first appearance.
        let expected_id = format!("data:image/png;sha256:{}", sha256_prefix(&good, 16));
        assert_eq!(result.assets[0].url, expected_id);
        assert_eq!(result.assets[0].media_type, "image/png");
        assert_eq!(result.assets[0].bytes, png_bytes.len() as u64);
        assert_eq!(result.assets[0].sha256, naming::sha256_hex(png_bytes));
        assert!(result.assets[0].path.starts_with("assets/image-"));
        assert!(result.assets[0].path.ends_with(".png"));
        assert_eq!(result.files[0].bytes, png_bytes);

        // SVG non-base64 percent-decoded.
        let svg_uri = "data:image/svg+xml,%3Csvg%3E%3C/svg%3E";
        assert!(result.assets[1].path.ends_with(".svg"));
        assert_eq!(result.assets[1].media_type, "image/svg+xml");
        assert_eq!(result.files[1].bytes, b"<svg></svg>");
        assert_eq!(
            result.assets[1].url,
            format!("data:image/svg+xml;sha256:{}", sha256_prefix(svg_uri, 16))
        );

        // Warnings + replacements never contain the full data payload.
        assert_eq!(result.warnings[0].code, WarningCode::ImageUnsupportedSource);
        assert_eq!(
            result.warnings[0].url.as_deref(),
            Some(
                format!(
                    "data:text/plain;sha256:{}",
                    sha256_prefix("data:text/plain;base64,aGVsbG8=", 16)
                )
                .as_str()
            )
        );
        assert!(result.warnings[0].message.contains("text/plain"));
        assert_eq!(result.warnings[1].code, WarningCode::ImageDownloadFailed);
        let invalid_uri = "data:image/png;base64,!!!!";
        let invalid_id = format!("data:image/png;sha256:{}", sha256_prefix(invalid_uri, 16));
        assert_eq!(result.warnings[1].url.as_deref(), Some(invalid_id.as_str()));
        let marker = format!(
            "[image omitted: data:image/png; sha256:{}]",
            sha256_prefix(invalid_uri, 16)
        );
        assert!(result.markdown.contains(&marker), "{}", result.markdown);
        assert!(!result.markdown.contains("aGVsbG8="));
        assert!(!result.markdown.contains("!!!!"));
        assert!(!result.markdown.contains(&b64));
        assert!(result.markdown.contains("Intro text."));
        assert!(result.markdown.contains("assets/image-"));
        // metadata contains no payloads
        let serialized = serde_json::to_string(&result.assets).unwrap();
        assert!(!serialized.contains(&b64));
        assert!(!serialized.contains("aGVsbG8"));
    }

    #[tokio::test]
    async fn oversized_data_image_reports_too_large_and_bounded_marker() {
        let (http, scheduler) = test_client();
        let base = Url::parse("https://example.com/").unwrap();
        let big = vec![b'A'; MAX_IMAGE_BYTES + 10];
        let b64 = base64::engine::general_purpose::STANDARD.encode(&big);
        let uri = format!("data:image/png;base64,{b64}");
        let html = format!(r#"<p>Text</p><img src="{uri}" alt="big">"#);
        let result = process_html(&html, &base, &http, &scheduler).await;
        assert!(result.assets.is_empty());
        assert_eq!(result.warnings.len(), 1);
        assert_eq!(result.warnings[0].code, WarningCode::ImageTooLarge);
        let marker = format!(
            "[image omitted: data:image/png; sha256:{}]",
            sha256_prefix(&uri, 16)
        );
        assert!(result.markdown.contains(&marker));
        assert!(result.markdown.len() < 1000, "marker keeps output bounded");
        assert!(!result.markdown.contains(&b64));
    }

    #[tokio::test]
    async fn blob_and_credentialed_http_sources_are_unsupported_without_requests() {
        let (http, scheduler) = test_client();
        let base = Url::parse("https://example.com/").unwrap();
        let html = r#"<p>Text</p>
            <img src="blob:https://example.com/abc" alt="blob">
            <img src="https://user:pass@example.com/secret.png" alt="creds">
            <img src="ftp://example.com/file.png" alt="ftp">
        "#;
        let result = process_html(html, &base, &http, &scheduler).await;
        assert!(result.assets.is_empty());
        assert_eq!(result.warnings.len(), 3);
        for warning in &result.warnings {
            assert_eq!(warning.code, WarningCode::ImageUnsupportedSource);
        }
        assert_eq!(
            result.warnings[0].url.as_deref(),
            Some("blob:https://example.com/abc")
        );
        assert!(result.markdown.contains("blob:https://example.com/abc"));
        assert!(result.markdown.contains("ftp://example.com/file.png"));
    }

    #[tokio::test]
    async fn repeated_resolved_source_dedupes_asset_and_preserves_order() {
        let (http, scheduler) = test_client();
        let base = Url::parse("https://example.com/dir/page").unwrap();
        let svg_a = "data:image/svg+xml,%3Csvg%3EA%3C/svg%3E";
        let svg_b = "data:image/svg+xml,%3Csvg%3EB%3C/svg%3E";
        let html = format!(
            r#"<p>Text</p>
            <img src="{svg_b}" alt="b1">
            <img src="{svg_a}" alt="a">
            <img src="{svg_b}" alt="b2">
        "#
        );
        let result = process_html(&html, &base, &http, &scheduler).await;
        assert_eq!(result.assets.len(), 2);
        assert_eq!(
            result.assets[0].url,
            format!("data:image/svg+xml;sha256:{}", sha256_prefix(svg_b, 16))
        );
        assert_eq!(
            result.assets[1].url,
            format!("data:image/svg+xml;sha256:{}", sha256_prefix(svg_a, 16))
        );
        let count_b = result.markdown.matches(&result.assets[0].path).count();
        assert_eq!(count_b, 2, "{}", result.markdown);
        let count_a = result.markdown.matches(&result.assets[1].path).count();
        assert_eq!(count_a, 1, "{}", result.markdown);
    }
}
