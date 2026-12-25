//! Small shared helpers.

/// Current UTC timestamp formatted as RFC 3339 with second precision and `Z`.
pub(crate) fn now_rfc3339() -> String {
    let now = time::OffsetDateTime::now_utc();
    format!(
        "{:04}-{:02}-{:02}T{:02}:{:02}:{:02}Z",
        now.year(),
        u8::from(now.month()),
        now.day(),
        now.hour(),
        now.minute(),
        now.second()
    )
}

/// Extract the lowercase media-type essence from a Content-Type value.
pub(crate) fn media_type_essence(value: &str) -> String {
    value
        .split(';')
        .next()
        .unwrap_or("")
        .trim()
        .to_ascii_lowercase()
}

/// Whether a media type essence is HTML or XHTML.
pub(crate) fn is_html_media_type(essence: &str) -> bool {
    matches!(essence, "text/html" | "application/xhtml+xml")
}

/// Whether a media type essence is Markdown (`text/markdown` or the legacy
/// `text/x-markdown`).
pub(crate) fn is_markdown_media_type(essence: &str) -> bool {
    matches!(essence, "text/markdown" | "text/x-markdown")
}
