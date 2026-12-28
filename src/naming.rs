//! Deterministic URL identity, bundle/asset naming, and reserved destination names.
//!
//! URL identity is pinned to the WHATWG serialization produced by the `url` crate
//! with the fragment removed. Changing these algorithms is a breaking identity
//! change that requires a schema or migration decision.

use std::path::{Component, Path};

use percent_encoding::percent_decode_str;
use sha2::{Digest, Sha256};
use url::Url;

use crate::util::media_type_essence;

/// Persistent destination lock file name.
pub(crate) const LOCK_FILE: &str = ".grubby-hands.lock";
/// Staging directory prefix.
const STAGING_PREFIX: &str = ".grubby-hands.staging.";
/// Trash directory prefix.
const TRASH_PREFIX: &str = ".grubby-hands.trash.";
/// Bundle Markdown file name (the model input).
pub(crate) const INDEX_FILE: &str = "index.md";
/// Bundle raw HTML file name.
pub(crate) const RAW_HTML_FILE: &str = "raw.html";
/// Bundle raw Markdown file name, for pages the site served as Markdown.
pub(crate) const RAW_MARKDOWN_FILE: &str = "raw.md";
/// Bundle metadata file name.
pub(crate) const METADATA_FILE: &str = "metadata.json";

/// Why a URL was rejected.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum UrlReject {
    /// Not an absolute HTTP(S) URL with a host.
    NotHttp,
    /// Contains embedded credentials.
    Credentials,
}

impl UrlReject {
    fn describe(self) -> &'static str {
        match self {
            Self::NotHttp => "URL must be an absolute http:// or https:// URL with a host",
            Self::Credentials => "URL must not contain embedded credentials",
        }
    }
}

impl std::fmt::Display for UrlReject {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.describe())
    }
}

/// Parse and validate an absolute HTTP(S) URL without embedded credentials.
pub(crate) fn parse_http_url(input: &str) -> Result<Url, UrlReject> {
    let url = Url::parse(input).map_err(|_| UrlReject::NotHttp)?;
    validate_http_url(url)
}

/// Parse and validate a redirect, browser-final, or asset URL.
pub(crate) fn validate_http_url(url: Url) -> Result<Url, UrlReject> {
    if !matches!(url.scheme(), "http" | "https") {
        return Err(UrlReject::NotHttp);
    }
    if url.host_str().is_none_or(str::is_empty) {
        return Err(UrlReject::NotHttp);
    }
    if !url.username().is_empty() || url.password().is_some() {
        return Err(UrlReject::Credentials);
    }
    Ok(url)
}

/// Normalized identity string: WHATWG serialization with the fragment removed.
pub(crate) fn normalized_url_string(url: &Url) -> String {
    let mut cloned = url.clone();
    cloned.set_fragment(None);
    cloned.as_str().to_string()
}

/// Full lowercase 64-character SHA-256 hex digest.
pub(crate) fn sha256_hex(bytes: &[u8]) -> String {
    let digest = Sha256::digest(bytes);
    let mut out = String::with_capacity(64);
    for byte in digest {
        use std::fmt::Write as _;
        let _ = write!(out, "{byte:02x}");
    }
    out
}

/// First `n` lowercase hex characters of SHA-256 over `text`.
pub(crate) fn sha256_prefix(text: &str, n: usize) -> String {
    let full = sha256_hex(text.as_bytes());
    full[..n.min(full.len())].to_string()
}

fn sanitize_segment(
    raw: &str,
    allowed: impl Fn(char) -> bool,
    trim_chars: &[char],
    max_len: usize,
    fallback: &str,
) -> String {
    let mut sanitized = String::with_capacity(raw.len());
    let mut last_dash = false;
    for ch in raw.chars() {
        if allowed(ch) {
            sanitized.push(ch);
            last_dash = false;
        } else if !last_dash {
            // Runs of hyphens, including pre-existing ones and punycode separators,
            // collapse with characters replaced by hyphens.
            sanitized.push('-');
            last_dash = true;
        }
    }
    let mut trimmed = sanitized.trim_matches(trim_chars).to_string();
    if trimmed.len() > max_len {
        trimmed.truncate(max_len);
        while trimmed.ends_with('-') {
            trimmed.pop();
        }
    }
    if trimmed.is_empty() {
        fallback.to_string()
    } else {
        trimmed
    }
}

fn host_segment(url: &Url) -> String {
    let host = url.host_str().unwrap_or("host");
    let mut raw = host.to_ascii_lowercase();
    if let Some(port) = url.port() {
        raw.push(':');
        raw.push_str(&port.to_string());
    }
    sanitize_segment(
        &raw,
        |ch| ch.is_ascii_lowercase() || ch.is_ascii_digit() || ch == '.',
        &['.', '-'],
        64,
        "host",
    )
}

fn slug_segment(url: &Url) -> String {
    let raw_path = url.path();
    let segment = raw_path
        .split('/')
        .rev()
        .find(|part| !part.is_empty())
        .unwrap_or("");
    if segment.is_empty() {
        return "index".to_string();
    }
    let decoded = percent_decode_str(segment)
        .decode_utf8_lossy()
        .to_lowercase();
    sanitize_segment(
        &decoded,
        |ch| ch.is_ascii_lowercase() || ch.is_ascii_digit(),
        &['-'],
        48,
        "index",
    )
}

/// Bundle directory name `<host>-<slug>-<hash8>` for a normalized URL.
pub(crate) fn bundle_name_for_url(url: &Url) -> String {
    let normalized = normalized_url_string(url);
    let host = host_segment(url);
    let slug = slug_segment(url);
    let hash = sha256_prefix(&normalized, 8);
    format!("{host}-{slug}-{hash}")
}

/// Whether `name` is a valid generated bundle-name character sequence.
fn is_bundle_name_charset(name: &str) -> bool {
    !name.is_empty()
        && name
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'.' || b == b'-')
}

fn is_nonce16(s: &str) -> bool {
    s.len() == 16
        && s.bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

/// Generate a fresh 16-character lowercase hex nonce.
pub(crate) fn nonce16() -> String {
    format!("{:016x}", fastrand::u64(..))
}

fn parse_reserved_bundle_name<'a>(name: &'a str, prefix: &str) -> Option<&'a str> {
    let rest = name.strip_prefix(prefix)?;
    let (bundle, nonce) = rest.rsplit_once('.')?;
    (is_nonce16(nonce) && is_bundle_name_charset(bundle)).then_some(bundle)
}

/// Parse a staging directory name, returning the bundle name when it matches exactly.
pub(crate) fn parse_staging_name(name: &str) -> Option<&str> {
    parse_reserved_bundle_name(name, STAGING_PREFIX)
}

/// Parse a trash directory name, returning the bundle name when it matches exactly.
pub(crate) fn parse_trash_name(name: &str) -> Option<&str> {
    parse_reserved_bundle_name(name, TRASH_PREFIX)
}

/// Format a staging directory name for a bundle.
pub(crate) fn staging_name(bundle: &str, nonce: &str) -> String {
    format!("{STAGING_PREFIX}{bundle}.{nonce}")
}

/// Format a trash directory name for a bundle.
pub(crate) fn trash_name(bundle: &str, nonce: &str) -> String {
    format!("{TRASH_PREFIX}{bundle}.{nonce}")
}

/// Lexically normalize a destination path for display: forward slashes, `.` and `..`
/// resolved without following symlinks, preserving relative vs absolute form.
pub(crate) fn destination_display(path: &Path) -> String {
    let mut absolute = false;
    let mut prefix = String::new();
    let mut parts: Vec<String> = Vec::new();
    for comp in path.components() {
        match comp {
            Component::Prefix(p) => prefix.push_str(&p.as_os_str().to_string_lossy()),
            Component::RootDir => absolute = true,
            Component::CurDir => {}
            Component::ParentDir => {
                if let Some(last) = parts.last()
                    && last != ".."
                {
                    parts.pop();
                    continue;
                }
                if !absolute {
                    parts.push("..".to_string());
                }
            }
            Component::Normal(part) => parts.push(part.to_string_lossy().into_owned()),
        }
    }
    let joined = parts.join("/");
    if !prefix.is_empty() {
        let sep = if joined.is_empty() { "" } else { "/" };
        format!("{prefix}{sep}{joined}")
    } else if absolute {
        format!("/{joined}")
    } else if joined.is_empty() {
        ".".to_string()
    } else {
        joined
    }
}

/// Recognized image types: canonical media type, file extension, and the non-standard
/// media type aliases servers still send.
const IMAGE_TYPES: &[(&str, &str, &[&str])] = &[
    ("image/png", "png", &["image/x-png"]),
    ("image/jpeg", "jpg", &["image/jpg", "image/pjpeg"]),
    ("image/gif", "gif", &[]),
    ("image/webp", "webp", &[]),
    ("image/svg+xml", "svg", &["image/svg"]),
    ("image/avif", "avif", &[]),
    ("image/bmp", "bmp", &[]),
    ("image/x-icon", "ico", &[]),
    ("image/vnd.microsoft.icon", "ico", &[]),
    ("image/tiff", "tiff", &[]),
];

/// Recognize an image media type (any case, parameters allowed, aliases accepted) and
/// return its canonical media type and file extension.
pub(crate) fn recognized_image_media_type(raw: &str) -> Option<(&'static str, &'static str)> {
    let media_type = normalized_media_type(raw);
    IMAGE_TYPES
        .iter()
        .find(|(canonical, _, aliases)| {
            *canonical == media_type || aliases.contains(&media_type.as_str())
        })
        .map(|(canonical, extension, _)| (*canonical, *extension))
}

/// Map a URL path extension to an image media type and extension.
pub(crate) fn image_type_for_extension(ext: &str) -> Option<(&'static str, &'static str)> {
    let ext = ext.to_ascii_lowercase();
    let ext = match ext.as_str() {
        "jpeg" => "jpg",
        "tif" => "tiff",
        other => other,
    };
    IMAGE_TYPES
        .iter()
        .find(|(_, extension, _)| *extension == ext)
        .map(|(canonical, extension, _)| (*canonical, *extension))
}

/// Sanitize an asset stem: ASCII letters, digits, hyphens; collapse/trim hyphens; cap 48.
fn sanitize_asset_stem(raw: &str) -> String {
    sanitize_segment(raw, |ch| ch.is_ascii_alphanumeric(), &['-'], 48, "image")
}

/// Sanitize an attachment stem: ASCII letters/digits with collapsed hyphens, trimmed,
/// capped at 48 characters, falling back to `attachment` when empty.
pub(crate) fn attachment_stem(raw: &str) -> String {
    sanitize_segment(
        raw,
        |ch| ch.is_ascii_alphanumeric(),
        &['-'],
        48,
        "attachment",
    )
}

/// Asset filename stem derived from a resolved source URI (`data:` uses `image`).
pub(crate) fn asset_stem(source_uri: &str, is_data: bool) -> String {
    if is_data {
        return "image".to_string();
    }
    let Ok(url) = Url::parse(source_uri) else {
        return "image".to_string();
    };
    let segment = url.path().rsplit('/').next().unwrap_or("").to_string();
    if segment.is_empty() {
        return "image".to_string();
    }
    let decoded = percent_decode_str(&segment)
        .decode_utf8_lossy()
        .into_owned();
    let stem = match decoded.rsplit_once('.') {
        Some((before, _ext)) if !before.is_empty() => before,
        _ => decoded.as_str(),
    };
    sanitize_asset_stem(stem)
}

/// Normalize a media type for identifiers/metadata: lowercase essence, filtered charset, cap 64.
pub(crate) fn normalized_media_type(raw: &str) -> String {
    let essence = media_type_essence(raw);
    let filtered: String = essence
        .chars()
        .filter(|c| {
            c.is_ascii_lowercase() || c.is_ascii_digit() || matches!(c, '.' | '+' | '-' | '/')
        })
        .take(64)
        .collect();
    if filtered.is_empty() {
        "application/octet-stream".to_string()
    } else {
        filtered
    }
}

/// Bounded identifier for a `data:` source: `data:<media-type>;sha256:<16hex>`.
pub(crate) fn data_identifier(source_uri: &str, normalized_media: &str) -> String {
    format!(
        "data:{normalized_media};sha256:{}",
        sha256_prefix(source_uri, 16)
    )
}

/// Short Markdown marker used when a `data:` image fails.
pub(crate) fn failed_data_marker(normalized_media: &str, source_uri: &str) -> String {
    format!(
        "[image omitted: data:{normalized_media}; sha256:{}]",
        sha256_prefix(source_uri, 16)
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn norm(input: &str) -> String {
        normalized_url_string(&parse_http_url(input).unwrap())
    }

    #[test]
    fn url_identity_golden_vectors() {
        let vectors = [
            ("http://example.com", "http://example.com/"),
            ("HTTP://EXAMPLE.COM:80", "http://example.com/"),
            ("https://EXAMPLE.com:443/", "https://example.com/"),
            (
                "https://example.com:8443/a/../b/./c?x=1#frag",
                "https://example.com:8443/b/c?x=1",
            ),
            ("http://example.com/a//b/", "http://example.com/a//b/"),
            ("http://example.com/a b", "http://example.com/a%20b"),
            ("http://example.com/%7euser", "http://example.com/%7euser"),
            (
                "https://bücher.example/Über",
                "https://xn--bcher-kva.example/%C3%9Cber",
            ),
            ("http://[2001:DB8::1]:80/a", "http://[2001:db8::1]/a"),
            (
                "http://example.com/p?b=2&a=1#frag",
                "http://example.com/p?b=2&a=1",
            ),
        ];
        for (input, expected) in vectors {
            assert_eq!(norm(input), expected, "input {input}");
        }
    }

    #[test]
    fn parse_rejects_non_http_relative_and_credentials() {
        assert_eq!(
            parse_http_url("relative/path").unwrap_err(),
            UrlReject::NotHttp
        );
        assert_eq!(
            parse_http_url("ftp://example.com/x").unwrap_err(),
            UrlReject::NotHttp
        );
        assert_eq!(
            parse_http_url("https://user:pass@example.com/").unwrap_err(),
            UrlReject::Credentials
        );
        assert_eq!(
            parse_http_url("https://user@example.com/").unwrap_err(),
            UrlReject::Credentials
        );
        assert_eq!(
            parse_http_url("https://:pass@example.com/").unwrap_err(),
            UrlReject::Credentials
        );
    }

    #[test]
    fn bundle_name_golden_vectors() {
        let cases = [
            ("https://example.com/docs/page", "example.com-page-"),
            ("https://example.com/", "example.com-index-"),
            (
                "https://example.com/docs/Getting%20Started/",
                "example.com-getting-started-",
            ),
            ("https://example.com/docs/a%2Fb", "example.com-a-b-"),
            ("http://Example.COM:8080/x", "example.com-8080-x-"),
            ("http://[2001:db8::1]/x", "2001-db8-1-x-"),
            ("https://bücher.example/Über", "xn-bcher-kva.example-ber-"),
            ("https://a--b.example/x", "a-b.example-x-"),
            ("https://a---b--c.example/x", "a-b-c.example-x-"),
            ("https://example.com/%E2%9C%93", "example.com-index-"),
        ];
        for (url, prefix) in cases {
            let parsed = parse_http_url(url).unwrap();
            let name = bundle_name_for_url(&parsed);
            assert!(
                name.starts_with(prefix),
                "{url} -> {name}, expected prefix {prefix}"
            );
            let hash = sha256_prefix(&normalized_url_string(&parsed), 8);
            assert!(name.ends_with(&format!("-{hash}")), "{name}");
            assert!(
                !name.contains("index-") || url.contains("%E2%9C%93") || url.ends_with('/'),
                "{name}"
            );
        }
        // Exact golden values pinned to the normalization + naming algorithms.
        let exact = bundle_name_for_url(&parse_http_url("https://example.com/docs/page").unwrap());
        assert_eq!(
            exact,
            format!(
                "example.com-page-{}",
                &sha256_hex(b"https://example.com/docs/page")[..8]
            )
        );
        let query_a = bundle_name_for_url(&parse_http_url("https://example.com/p?x=1").unwrap());
        let query_b = bundle_name_for_url(&parse_http_url("https://example.com/p?x=2").unwrap());
        assert_ne!(query_a, query_b);
        assert_eq!(query_a.rsplit('-').next().unwrap().len(), 8);
    }

    #[test]
    fn long_host_and_slug_are_capped_and_trimmed() {
        let long_host = format!("https://{}.example/x", "a".repeat(80));
        let name = bundle_name_for_url(&parse_http_url(&long_host).unwrap());
        let host_part = name.split('-').next().unwrap();
        assert!(name.len() > 64);
        // The sanitized host segment is capped to 64 bytes before the next '-'.
        let first_dash_after_cap = &name[..64];
        assert!(
            first_dash_after_cap
                .bytes()
                .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit())
        );
        assert_eq!(host_part.len(), 64);
        let long_slug = format!("https://example.com/{}", "word-".repeat(30));
        let parsed = parse_http_url(&long_slug).unwrap();
        let slug = slug_segment(&parsed);
        assert!(slug.len() <= 48);
        assert!(!slug.ends_with('-'));
    }

    #[test]
    fn reserved_hidden_name_parsing_is_exact() {
        let bundle = "example.com-page-1a2b3c4d";
        let nonce = "0123456789abcdef";
        assert_eq!(
            parse_staging_name(&staging_name(bundle, nonce)),
            Some(bundle)
        );
        assert_eq!(parse_trash_name(&trash_name(bundle, nonce)), Some(bundle));
        assert!(
            parse_staging_name(&format!(".grubby-hands.staging.{bundle}.0123456789ABCDEF"))
                .is_none()
        );
        assert!(parse_staging_name(&format!(".grubby-hands.staging.{bundle}.short")).is_none());
        assert!(parse_staging_name(&format!(".grubby-hands.staging.{}", "A".repeat(3))).is_none());
        assert!(
            parse_staging_name(&format!(".grubby-hands.staging.{bundle}.{nonce}.extra")).is_none()
        );
        assert!(parse_trash_name(".grubby-hands.trash.-bad.0123456789abcdef").is_some());
        assert!(parse_trash_name(".grubby-hands.trash.Bad.0123456789abcdef").is_none());
        assert!(parse_trash_name(".grubby-hands.lock").is_none());
        assert!(
            parse_trash_name(".grubby-hands.manifest.0123456789abcdef.tmp").is_none(),
            "legacy manifest temp names are ordinary unknown entries"
        );
    }

    #[test]
    fn destination_display_lexically_normalizes() {
        let cases = [
            ("", "."),
            (".", "."),
            ("./foo/../bar", "bar"),
            ("foo/./bar/", "foo/bar"),
            ("../foo", "../foo"),
            ("/a/b/../c", "/a/c"),
            ("/a/../../b", "/b"),
            ("/", "/"),
            ("a/..", "."),
            ("foo//bar", "foo/bar"),
        ];
        for (input, expected) in cases {
            assert_eq!(
                destination_display(Path::new(input)),
                expected,
                "input {input:?}"
            );
        }
    }

    #[test]
    fn asset_stem_and_media_type_vectors() {
        assert_eq!(
            asset_stem("https://cdn.example/img/Diagram%20One.PNG", false),
            "Diagram-One"
        );
        assert_eq!(
            asset_stem("https://cdn.example/img/photo.JPG?x=1", false),
            "photo"
        );
        assert_eq!(
            asset_stem("https://cdn.example/img/b.tar.gz", false),
            "b-tar"
        );
        assert_eq!(asset_stem("https://cdn.example/", false), "image");
        assert_eq!(asset_stem("https://cdn.example/%20.png", false), "image");
        assert_eq!(asset_stem("data:image/png;base64,AAAA", true), "image");
        assert_eq!(sanitize_asset_stem(&"a".repeat(60)), "a".repeat(48));
        assert_eq!(sanitize_asset_stem("--a__b--"), "a-b");
        assert_eq!(normalized_media_type(" IMAGE/PNG ; charset=x"), "image/png");
        assert_eq!(
            normalized_media_type("image/svg+xml;charset=utf-8"),
            "image/svg+xml"
        );
        assert_eq!(normalized_media_type("image/we<ird>"), "image/weird");
        assert_eq!(normalized_media_type("  "), "application/octet-stream");
        let long = normalized_media_type(&format!("image/{}", "a".repeat(100)));
        assert_eq!(long.len(), 64);
        let id = data_identifier("data:image/png;base64,AAAA", "image/png");
        assert_eq!(
            id,
            format!(
                "data:image/png;sha256:{}",
                sha256_prefix("data:image/png;base64,AAAA", 16)
            )
        );
        assert_eq!(id.len(), "data:image/png;sha256:".len() + 16);
        let marker = failed_data_marker("image/png", "data:image/png;base64,AAAA");
        assert!(marker.starts_with("[image omitted: data:image/png; sha256:"));
        assert!(marker.ends_with(']'));
        assert!(!marker.contains("AAAA"));
    }

    #[test]
    fn image_media_types_and_extensions_share_one_table() {
        for (raw, expected) in [
            ("image/png", ("image/png", "png")),
            ("IMAGE/X-PNG; q=1", ("image/png", "png")),
            ("image/jpg", ("image/jpeg", "jpg")),
            ("image/pjpeg", ("image/jpeg", "jpg")),
            ("image/svg", ("image/svg+xml", "svg")),
            (
                "image/vnd.microsoft.icon",
                ("image/vnd.microsoft.icon", "ico"),
            ),
        ] {
            assert_eq!(recognized_image_media_type(raw), Some(expected), "{raw}");
        }
        assert_eq!(recognized_image_media_type("text/plain"), None);
        assert_eq!(recognized_image_media_type("image/x-unknown"), None);
        assert_eq!(
            image_type_for_extension("JPEG"),
            Some(("image/jpeg", "jpg"))
        );
        assert_eq!(
            image_type_for_extension("tif"),
            Some(("image/tiff", "tiff"))
        );
        assert_eq!(
            image_type_for_extension("ico"),
            Some(("image/x-icon", "ico"))
        );
        assert_eq!(image_type_for_extension("txt"), None);
    }
}
