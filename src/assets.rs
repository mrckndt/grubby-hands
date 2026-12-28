//! Content image selection, placeholder pipeline, HTTP/data resolution, bounded data
//! identifiers, deterministic asset naming, and Markdown rewriting.

use std::collections::{HashMap, HashSet};

use base64::Engine;
use base64::alphabet;
use base64::engine::{DecodePaddingMode, GeneralPurpose, GeneralPurposeConfig};
use dom_query::NodeRef;
use percent_encoding::percent_decode_str;
use serde::{Deserialize, Serialize};
use url::Url;

use crate::dom;
use crate::error::{Warning, WarningCode};
use crate::filetypes;
use crate::http::{HttpClient, ImageFetchError, MAX_IMAGE_BYTES, Scheduler};
use crate::markdown::{self, DestinationKind};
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
fn select_srcset_candidate(input: &str) -> Option<String> {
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

/// Single-URL lazy-loading attributes, read in this order before `srcset`/`src`.
/// Normalization strips them together with the srcset attributes.
const LAZY_SRC_ATTRS: [&str; 3] = ["data-src", "data-original", "data-lazy-src"];

fn select_from_element(node: &NodeRef<'_>) -> Option<String> {
    // Lazy attributes first, then ordinary srcset/src.
    if let Some(value) = node.attr("data-srcset")
        && let Some(chosen) = select_srcset_candidate(&value)
    {
        return Some(chosen);
    }
    for attr in LAZY_SRC_ATTRS {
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

/// Elements that may wrap a single image without being content of their own.
const IMAGE_WRAPPERS: &[&str] = &["picture", "span", "div", "a"];

/// The image `node` stands for: the node itself when it is an `img`, or the only
/// `img` inside a text-free wrapper.
fn sole_image<'a>(node: &NodeRef<'a>) -> Option<NodeRef<'a>> {
    if node.has_name("img") {
        return Some(*node);
    }
    if !IMAGE_WRAPPERS.iter().any(|tag| node.has_name(tag)) || !node.text().trim().is_empty() {
        return None;
    }
    match dom::select(*node, "img").as_slice() {
        [img] => Some(*img),
        _ => None,
    }
}

/// The outermost text-free wrapper (or the image itself) that holds only `img`.
fn image_unit<'a>(img: NodeRef<'a>) -> NodeRef<'a> {
    let mut unit = img;
    while let Some(parent) = unit.parent() {
        match sole_image(&parent) {
            Some(only) if only.id == img.id => unit = parent,
            _ => break,
        }
    }
    unit
}

/// The sibling before `node` that holds text or an image, skipping whitespace,
/// comments, and elements with neither (such as icon-only controls); `None` when text
/// separates them or there is no such sibling.
fn previous_content_sibling<'a>(node: &NodeRef<'a>) -> Option<NodeRef<'a>> {
    let mut sibling = node.prev_sibling();
    while let Some(current) = sibling {
        let has_text = !current.text().trim().is_empty();
        if current.is_element() {
            let has_image = current.has_name("img") || !dom::select(current, "img").is_empty();
            if has_text || has_image {
                return Some(current);
            }
        } else if current.is_text() && has_text {
            return None;
        }
        sibling = current.prev_sibling();
    }
    None
}

fn image_alt(img: &NodeRef<'_>) -> Option<String> {
    img.attr("alt")
        .map(|alt| alt.trim().to_string())
        .filter(|alt| !alt.is_empty())
}

/// Drop the second image of each theme-variant pair: two consecutive images in the
/// same block with the same non-empty alt text. Pages commonly ship one image per
/// color theme and hide all but one with CSS, which a capture cannot apply; the
/// variants describe the same picture, so only the first is kept (and downloaded).
/// Images are consecutive when they are siblings, or each sits alone in a text-free
/// wrapper and the wrappers are siblings, with no text or other image between them.
/// A run of three or more same-alt images is a gallery and is kept whole.
fn drop_repeated_images(root: NodeRef<'_>) {
    // Each run holds the units of consecutive same-alt images, with their alt text.
    let mut runs: Vec<(String, Vec<NodeRef<'_>>)> = Vec::new();
    for img in dom::select(root, "img") {
        let Some(alt) = image_alt(&img) else {
            continue;
        };
        let unit = image_unit(img);
        if unit.parent().is_none() {
            continue;
        }
        let previous = previous_content_sibling(&unit);
        match runs.last_mut() {
            Some((run_alt, units))
                if *run_alt == alt
                    && previous.is_some_and(|previous| {
                        units.last().is_some_and(|last| last.id == previous.id)
                    }) =>
            {
                units.push(unit);
            }
            _ => runs.push((alt, vec![unit])),
        }
    }
    for (_, units) in runs {
        if let [_, variant] = units.as_slice() {
            variant.remove_from_parent();
        }
    }
}

/// Point every content image under `root` at a placeholder (dropping images without a
/// usable source, repeated theme variants, and unwrapping `<picture>`), bound `data:`
/// links, and return the resolved source (absolute URI string or the literal `data:`
/// URI) behind each placeholder index.
fn normalize_content_images(
    root: NodeRef<'_>,
    base_url: &Url,
    placeholders: &PlaceholderScheme,
) -> Vec<String> {
    // Source-less images go first, so an image that cannot be captured never
    // displaces a repeated variant that can.
    for img in dom::select(root, "img") {
        if select_picture_source(&img).trim().is_empty() {
            img.remove_from_parent();
        }
    }
    drop_repeated_images(root);
    let mut sources: Vec<String> = Vec::new();
    for img in dom::select(root, "img") {
        let raw = select_picture_source(&img);
        img.set_attr("src", &placeholders.token(sources.len()));
        sources.push(resolve_reference(&raw, base_url));
        img.remove_attrs(&["srcset", "data-srcset"]);
        img.remove_attrs(&LAZY_SRC_ATTRS);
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
    sources: Vec<String>,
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

    /// Source Markdown as served, with relative link destinations resolved against
    /// `base_url`, `data:` link destinations bounded, and image destinations pointed at
    /// placeholders. Every other byte of the source stays as it was.
    pub(crate) fn from_markdown(source: &str, base_url: &Url) -> Self {
        let placeholders = PlaceholderScheme::random();
        let mut sources: Vec<String> = Vec::new();
        let edits = markdown::destinations(source)
            .into_iter()
            .filter_map(|destination| {
                let replacement = match destination.kind {
                    DestinationKind::Image => {
                        let token = placeholders.token(sources.len());
                        sources.push(resolve_reference(&destination.url, base_url));
                        token
                    }
                    DestinationKind::Link => {
                        let target = link_target(&destination.url, base_url)?;
                        if destination.angle || target.contains(['(', ')', '<', '>', '\\']) {
                            markdown_angle_destination(&target)
                        } else {
                            target
                        }
                    }
                };
                Some((destination.span, replacement))
            });
        let markdown = markdown::splice(source, edits);
        Self {
            markdown,
            placeholders,
            sources,
        }
    }
}

/// A source Markdown link destination made absolute (a `data:` URI becomes its bounded
/// identifier), or `None` when it is already absolute or cannot be resolved.
fn link_target(raw: &str, base_url: &Url) -> Option<String> {
    if is_data_uri(raw) {
        return Some(naming::data_identifier(
            raw,
            &data_uri_normalized_media(raw),
        ));
    }
    let joined = base_url.join(raw).ok()?;
    (joined.as_str() != raw).then(|| joined.to_string())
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

/// Standard base64 that accepts unpadded payloads as browsers do; padding, when
/// present, must still be well placed, and the alphabet stays strict.
const DATA_URI_BASE64: GeneralPurpose = GeneralPurpose::new(
    &alphabet::STANDARD,
    GeneralPurposeConfig::new().with_decode_padding_mode(DecodePaddingMode::Indifferent),
);

fn decode_data_uri_payload(uri: &str) -> DataUriDecode {
    let Some((metadata, payload)) = data_uri_body(uri).split_once(',') else {
        return DataUriDecode::Invalid("data URI is missing a comma separator".to_string());
    };
    let is_base64 = metadata
        .split(';')
        .skip(1)
        .any(|part| part.trim().eq_ignore_ascii_case("base64"));
    let percent_decoded: Vec<u8> = percent_decode_str(payload).collect();
    let bytes = if is_base64 {
        // Base64 is decoded after percent-decoding, ignoring ASCII whitespace.
        if std::str::from_utf8(&percent_decoded).is_err() {
            return DataUriDecode::Invalid(
                "data URI base64 payload is not valid ASCII".to_string(),
            );
        }
        let cleaned: Vec<u8> = percent_decoded
            .into_iter()
            .filter(|byte| !byte.is_ascii_whitespace())
            .collect();
        // Reject obviously oversized payloads before allocating decoded bytes.
        if cleaned.len() > MAX_IMAGE_BYTES.saturating_mul(2) {
            return DataUriDecode::TooLarge;
        }
        match DATA_URI_BASE64.decode(&cleaned) {
            Ok(bytes) => bytes,
            Err(_) => {
                return DataUriDecode::Invalid("data URI contains invalid base64".to_string());
            }
        }
    } else {
        percent_decoded
    };
    if bytes.len() > MAX_IMAGE_BYTES {
        DataUriDecode::TooLarge
    } else {
        DataUriDecode::Bytes(bytes)
    }
}

struct SourceSuccess {
    source_uri: String,
    asset_url: String,
    media_type: &'static str,
    extension: &'static str,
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
        let Some((media_type, extension)) = naming::recognized_image_media_type(&normalized) else {
            return data_failure_outcome(
                source_uri,
                &normalized,
                WarningCode::ImageUnsupportedSource,
                "",
            );
        };
        return match decode_data_uri_payload(source_uri) {
            DataUriDecode::Bytes(bytes) if filetypes::validate_image_magic(extension, &bytes) => {
                SourceOutcome::Success(SourceSuccess {
                    source_uri: source_uri.to_string(),
                    asset_url: naming::data_identifier(source_uri, &normalized),
                    media_type,
                    extension,
                    bytes,
                    is_data: true,
                })
            }
            DataUriDecode::Bytes(_) => data_failure_outcome(
                source_uri,
                &normalized,
                WarningCode::ImageDownloadFailed,
                &format!("bytes do not match declared image type {extension}"),
            ),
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
                Ok(data) if filetypes::validate_image_magic(data.extension, &data.bytes) => {
                    if let Some(ext) = filetypes::path_extension(data.final_url.path())
                        && filetypes::is_excluded_extension(&ext)
                    {
                        return plain_failure_outcome(
                            source_uri,
                            WarningCode::ImageDownloadFailed,
                            format!("image final URL has excluded executable extension .{ext}"),
                        );
                    }
                    SourceOutcome::Success(SourceSuccess {
                        source_uri: source_uri.to_string(),
                        asset_url: source_uri.to_string(),
                        media_type: data.media_type,
                        extension: data.extension,
                        bytes: data.bytes,
                        is_data: false,
                    })
                }
                Ok(data) => plain_failure_outcome(
                    source_uri,
                    WarningCode::ImageDownloadFailed,
                    format!(
                        "image bytes do not match chosen image extension {}",
                        data.extension
                    ),
                ),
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
        markdown,
        placeholders,
        sources,
    } = content;
    let surviving = scan_surviving_placeholders(markdown, placeholders, sources.len());
    let (unique_sources, placeholder_source) = dedupe_sources(&surviving, sources);
    let outcomes = resolve_sources(unique_sources, http, scheduler).await;
    assemble_resolution(markdown, placeholders, &placeholder_source, outcomes)
}

/// Deduplicate the surviving placeholders' sources in first-appearance order. Returns
/// the unique sources and, per placeholder index, the index of its unique source.
fn dedupe_sources(surviving: &[usize], sources: &[String]) -> (Vec<String>, Vec<Option<usize>>) {
    let mut unique: Vec<String> = Vec::new();
    let mut index_of: HashMap<&str, usize> = HashMap::new();
    let mut placeholder_source = vec![None; sources.len()];
    for &placeholder in surviving {
        let source = sources[placeholder].as_str();
        let index = *index_of.entry(source).or_insert_with(|| {
            unique.push(source.to_string());
            unique.len() - 1
        });
        placeholder_source[placeholder] = Some(index);
    }
    (unique, placeholder_source)
}

/// Resolve unique sources with bounded concurrency, returning outcomes in source order.
/// HTTP image fetches also share the run scheduler's global permits and per-host gates.
async fn resolve_sources(
    sources: Vec<String>,
    http: &HttpClient,
    scheduler: &std::sync::Arc<Scheduler>,
) -> Vec<SourceOutcome> {
    let mut slots: Vec<Option<SourceOutcome>> = (0..sources.len()).map(|_| None).collect();
    let concurrency = scheduler.concurrency().max(1);
    let shared_http = std::sync::Arc::new(http.clone());
    let mut join_set: tokio::task::JoinSet<(usize, SourceOutcome)> = tokio::task::JoinSet::new();
    let mut task_ids: HashMap<tokio::task::Id, usize> = HashMap::new();
    let mut next = 0usize;
    while next < sources.len() || !join_set.is_empty() {
        while next < sources.len() && join_set.len() < concurrency {
            let idx = next;
            let source = sources[next].clone();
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
                    slots[idx] = Some(task_failure_outcome(&sources[idx], &detail));
                }
            }
        }
    }
    slots
        .into_iter()
        .zip(&sources)
        .map(|(slot, source)| {
            slot.unwrap_or_else(|| {
                task_failure_outcome(source, "image source resolution produced no outcome")
            })
        })
        .collect()
}

/// Name the saved assets, collect metadata, files and warnings in source order, and
/// rewrite every resolved placeholder in one pass.
fn assemble_resolution(
    markdown: &str,
    placeholders: &PlaceholderScheme,
    placeholder_source: &[Option<usize>],
    outcomes: Vec<SourceOutcome>,
) -> ImageResolution {
    let name_items: Vec<(String, String, String)> = outcomes
        .iter()
        .filter_map(|outcome| match outcome {
            SourceOutcome::Success(success) => Some((
                naming::asset_stem(&success.source_uri, success.is_data),
                naming::sha256_hex(success.source_uri.as_bytes()),
                success.extension.to_string(),
            )),
            SourceOutcome::Failure(_) => None,
        })
        .collect();
    // One filename per success, in the same order.
    let mut filenames = assign_asset_filenames(&name_items).into_iter();

    let mut assets = Vec::new();
    let mut files = Vec::new();
    let mut warnings = Vec::new();
    let mut source_replacements: Vec<Option<String>> = Vec::with_capacity(outcomes.len());
    for outcome in outcomes {
        let replacement = match outcome {
            SourceOutcome::Success(success) => filenames.next().map(|filename| {
                let path = format!("assets/{filename}");
                assets.push(AssetMetadata {
                    url: success.asset_url,
                    path: path.clone(),
                    bytes: success.bytes.len() as u64,
                    sha256: naming::sha256_hex(&success.bytes),
                    media_type: success.media_type.to_string(),
                });
                files.push(AssetFile {
                    path: path.clone(),
                    bytes: success.bytes,
                });
                path
            }),
            SourceOutcome::Failure(failure) => {
                warnings.push(failure.warning);
                Some(failure.replacement)
            }
        };
        source_replacements.push(replacement);
    }

    let replacements: Vec<Option<String>> = placeholder_source
        .iter()
        .map(|source| source.and_then(|index| source_replacements[index].clone()))
        .collect();
    ImageResolution {
        markdown: rewrite_placeholders(markdown, placeholders, &replacements),
        assets,
        files,
        warnings,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::CaptureConfig;
    use crate::naming::sha256_prefix;

    /// Build a dummy HTTP client/scheduler pair for data-only unit tests.
    fn test_client() -> (HttpClient, std::sync::Arc<Scheduler>) {
        let config = CaptureConfig::new("unused");
        let http = HttpClient::new(&config).unwrap();
        let scheduler = std::sync::Arc::new(Scheduler::new(1, std::time::Duration::ZERO));
        (http, scheduler)
    }

    /// Normalize the images of an HTML body fragment, returning the serialized body.
    fn normalize_html(
        html: &str,
        base_url: &Url,
        placeholders: &PlaceholderScheme,
    ) -> (String, Vec<String>) {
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
        let resolved: Vec<&str> = sources.iter().map(String::as_str).collect();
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
    async fn data_images_validate_declared_image_magic_and_svg_root() {
        let (http, scheduler) = test_client();
        let base = Url::parse("https://example.com/").unwrap();
        let gif_bytes = b"GIF89a-not-a-png-payload";
        let bad_png = format!(
            "data:image/png;base64,{}",
            base64::engine::general_purpose::STANDARD.encode(gif_bytes)
        );
        let good_svg = "data:image/svg+xml,%3C%3Fxml%20version%3D%221.0%22%3F%3E%3Csvg%20xmlns%3D%22http%3A%2F%2Fwww.w3.org%2F2000%2Fsvg%22%2F%3E";
        let bad_svg = "data:image/svg+xml,%3Chtml%3E%3Cbody%3Ehi%3C%2Fbody%3E%3C%2Fhtml%3E";
        let html = format!(
            r#"<p>Text</p><img src="{bad_png}" alt="mismatch"><img src="{good_svg}" alt="ok svg"><img src="{bad_svg}" alt="html svg">"#
        );
        let result = process_html(&html, &base, &http, &scheduler).await;
        assert_eq!(result.assets.len(), 1, "{result:?}");
        assert_eq!(result.files.len(), 1);
        assert!(result.assets[0].path.ends_with(".svg"));
        assert_eq!(result.warnings.len(), 2);
        for warning in &result.warnings {
            assert_eq!(warning.code, WarningCode::ImageDownloadFailed);
            let url = warning.url.as_deref().unwrap_or("");
            assert!(
                url.starts_with("data:image/png;sha256:")
                    || url.starts_with("data:image/svg+xml;sha256:"),
                "{url}"
            );
            assert!(url.len() <= "data:image/svg+xml;sha256:".len() + 16);
        }
        assert!(!result.markdown.contains("not-a-png"));
        assert!(
            !result
                .markdown
                .contains(&base64::engine::general_purpose::STANDARD.encode(gif_bytes))
        );
        assert_eq!(
            result.markdown.matches("[image omitted: data:").count(),
            2,
            "{}",
            result.markdown
        );
    }

    #[test]
    fn data_uri_base64_accepts_missing_padding_and_rejects_bad_padding() {
        let decode = |payload: &str| match decode_data_uri_payload(&format!(
            "data:image/png;base64,{payload}"
        )) {
            DataUriDecode::Bytes(bytes) => Some(bytes),
            DataUriDecode::Invalid(_) | DataUriDecode::TooLarge => None,
        };
        assert_eq!(decode("aGVsbG8="), Some(b"hello".to_vec()));
        assert_eq!(decode("aGVs bG8"), Some(b"hello".to_vec()));
        assert_eq!(decode("aGVsbG8%3D"), Some(b"hello".to_vec()));
        assert_eq!(decode("aGVsbG8=="), None);
        assert_eq!(decode("aGV=sbG8"), None);
        assert_eq!(decode("aGVsb"), None);
        assert_eq!(decode("aGVs!G8="), None);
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
