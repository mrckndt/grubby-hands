//! Capture policy: JS-shell detection, the usable-Markdown predicate, and browser
//! output validation.

use dom_query::NodeRef;
use pulldown_cmark::{BrokenLink, CowStr, Event, Parser, Tag, TagEnd};
#[cfg(feature = "browser")]
use url::Url;

#[cfg(feature = "browser")]
use crate::browser::BrowserCaptureData;
use crate::dom;
#[cfg(feature = "browser")]
use crate::http::{PageFetchError, PageFetchFailure};
use crate::markdown;
#[cfg(feature = "browser")]
use crate::naming;
#[cfg(feature = "browser")]
use crate::util::{is_html_media_type, media_type_essence};

/// Maximum number of non-whitespace readable body characters still considered "low".
const LOW_READABLE_CHARS: usize = 300;
/// Minimum non-whitespace characters inside `<noscript>` to count as confined content.
const NOSCRIPT_MIN_CHARS: usize = 20;
/// Inline script bytes that indicate script-heavy markup together with low readable text.
const SCRIPT_HEAVY_BYTES: usize = 200;

/// Maximum serialized rendered DOM bytes accepted from a browser capture.
#[cfg(feature = "browser")]
pub(crate) const MAX_DOM_BYTES: usize = 8 * 1024 * 1024;

/// A browser capture that passed the same final-response policy as plain HTTP.
#[cfg(feature = "browser")]
#[derive(Debug)]
pub(crate) struct ValidatedBrowser {
    /// Final HTTP(S) URL with the fragment removed.
    pub final_url: Url,
    pub http_status: Option<u16>,
    pub dom: String,
}

/// Apply the HTTP final-response policy to a browser capture: an HTTP(S) final URL
/// without credentials, a 2xx status when known, an HTML media type when known, and
/// the DOM size bound. Failures reuse the HTTP fetch errors.
#[cfg(feature = "browser")]
pub(crate) fn validate_browser_data(
    data: BrowserCaptureData,
) -> Result<ValidatedBrowser, PageFetchFailure> {
    let mut final_url =
        naming::parse_http_url(&data.final_url).map_err(|reject| PageFetchFailure {
            error: reject.into(),
            final_url: None,
        })?;
    final_url.set_fragment(None);
    let fail = |error| PageFetchFailure {
        error,
        final_url: Some(naming::normalized_url_string(&final_url)),
    };
    if let Some(status) = data.http_status
        && !(200..=299).contains(&status)
    {
        let reason = reqwest::StatusCode::from_u16(status)
            .ok()
            .and_then(|code| code.canonical_reason())
            .unwrap_or("")
            .to_string();
        return Err(fail(PageFetchError::HttpStatus { status, reason }));
    }
    if let Some(content_type) = &data.content_type {
        let essence = media_type_essence(content_type);
        if !essence.is_empty() && !is_html_media_type(&essence) {
            return Err(fail(PageFetchError::UnsupportedMediaType(essence)));
        }
    }
    if data.dom.len() > MAX_DOM_BYTES {
        return Err(fail(PageFetchError::BodyTooLarge));
    }
    Ok(ValidatedBrowser {
        final_url,
        http_status: data.http_status,
        dom: data.dom,
    })
}

fn non_ws_chars(text: &str) -> usize {
    text.chars().filter(|c| !c.is_whitespace()).count()
}

/// Children of `node` in reverse order, so popping a stack visits them in document order.
fn children_rev<'a>(node: &NodeRef<'a>) -> impl Iterator<Item = NodeRef<'a>> {
    node.children().into_iter().rev()
}

fn readable_text_outside_ignored(root: NodeRef<'_>) -> String {
    let mut out = String::new();
    let mut stack = vec![root];
    while let Some(node) = stack.pop() {
        if node.is_text() {
            out.push_str(&node.text());
        } else if node.is_element() && !dom::is_non_content(&node) && !dom::is_hidden(&node) {
            stack.extend(children_rev(&node));
        }
    }
    out
}

fn noscript_text_length(root: NodeRef<'_>) -> usize {
    let mut total = 0;
    // Iterative traversal with explicit noscript depth.
    let mut frames = vec![(root, 0usize)];
    while let Some((node, depth)) = frames.pop() {
        if node.is_text() {
            if depth > 0 {
                total += non_ws_chars(&node.text());
            }
            continue;
        }
        let next_depth = if node.has_name("noscript") {
            depth + 1
        } else {
            depth
        };
        frames.extend(children_rev(&node).map(|child| (child, next_depth)));
    }
    total
}

const MOUNT_CONTENT_TAGS: &[&str] = &[
    "img", "picture", "svg", "canvas", "video", "audio", "iframe", "object", "embed", "table",
    "ul", "ol", "pre", "article", "section", "p", "h1", "h2", "h3", "h4", "h5", "h6", "a",
    "button", "input", "form",
];

fn subtree_is_empty_mount(mount: NodeRef<'_>) -> bool {
    let mut frames = vec![mount];
    let mut text_chars = 0usize;
    while let Some(node) = frames.pop() {
        if node.is_text() {
            // Allow a short loading placeholder inside an application mount, but not content.
            text_chars += non_ws_chars(&node.text());
            if text_chars > 40 {
                return false;
            }
        } else if node.is_element() {
            if dom::is_non_content(&node) || dom::is_hidden(&node) {
                continue;
            }
            if node.id != mount.id && MOUNT_CONTENT_TAGS.iter().any(|tag| node.has_name(tag)) {
                return false;
            }
            frames.extend(node.children());
        }
    }
    true
}

fn is_mount_id(id: &str) -> bool {
    matches!(
        id.trim().to_ascii_lowercase().as_str(),
        "root"
            | "app"
            | "application"
            | "app-root"
            | "react-root"
            | "react_root"
            | "__next"
            | "__nuxt"
            | "svelte"
            | "mount"
            | "main-app"
            | "page-root"
            | "ember-app"
    )
}

fn has_empty_mount(body: NodeRef<'_>) -> bool {
    dom::select(body, "[id]").into_iter().any(|element| {
        element.attr("id").is_some_and(|id| is_mount_id(&id)) && subtree_is_empty_mount(element)
    })
}

fn visible_element_count(body: NodeRef<'_>) -> usize {
    let mut count = 0usize;
    let mut stack: Vec<NodeRef<'_>> = children_rev(&body).collect();
    while let Some(node) = stack.pop() {
        if node.is_element() {
            if dom::is_non_content(&node)
                || ["html", "head", "body"]
                    .iter()
                    .any(|tag| node.has_name(tag))
                || dom::is_hidden(&node)
            {
                continue;
            }
            count += 1;
        }
        stack.extend(children_rev(&node));
    }
    count
}

/// Detect whether an HTML document looks like a JavaScript shell.
///
/// Requires low readable body text combined with at least one shell marker:
/// script-heavy markup, an empty/root-only application mount, or primary content
/// confined to `<noscript>`. Plain empty pages and image-only pages are not shells.
pub(crate) fn detect_js_shell(html: &str) -> bool {
    let doc = dom::parse_html(html);
    let Some(body) = doc.body() else {
        return false;
    };
    let readable = non_ws_chars(&readable_text_outside_ignored(body));
    if readable >= LOW_READABLE_CHARS {
        return false;
    }
    let scripts = doc.select("script");
    let script_count = scripts.length();
    let inline_bytes: usize = scripts
        .nodes()
        .iter()
        .map(|script| script.text().len())
        .sum();
    let script_heavy = script_count >= 2
        || inline_bytes >= SCRIPT_HEAVY_BYTES
        || (script_count >= 1 && visible_element_count(body) == 0);
    let noscript_chars = noscript_text_length(body);
    let noscript_confined = noscript_chars >= NOSCRIPT_MIN_CHARS && noscript_chars > readable;
    script_heavy || noscript_confined || has_empty_mount(body)
}

/// Response headers whose values mark a bot challenge on any status. Only documented
/// vendor signals count; there are no per-site rules.
///
/// - `cf-mitigated: challenge`: Cloudflare served a challenge instead of the page.
/// - `x-amzn-waf-action: challenge` or `captcha`: AWS WAF served a challenge or CAPTCHA.
const CHALLENGE_HEADERS: &[(&str, &[&str])] = &[
    ("cf-mitigated", &["challenge"]),
    ("x-amzn-waf-action", &["challenge", "captcha"]),
];

/// `<title>` texts of documented challenge interstitial pages, lowercase with collapsed
/// whitespace: Cloudflare's JavaScript challenge and its "Attention Required" block
/// page. Kept to exact interstitial titles; generic titles such as "Access denied" are
/// ordinary error pages.
const CHALLENGE_TITLES: &[&str] = &["just a moment...", "attention required! | cloudflare"];

/// Whether response headers carry a vendor bot-challenge signal.
pub(crate) fn has_challenge_header(headers: &reqwest::header::HeaderMap) -> bool {
    CHALLENGE_HEADERS.iter().any(|(name, values)| {
        headers.get_all(*name).iter().any(|value| {
            value.to_str().is_ok_and(|value| {
                values
                    .iter()
                    .any(|expected| value.trim().eq_ignore_ascii_case(expected))
            })
        })
    })
}

/// Statuses whose HTML body is checked for a challenge interstitial title.
pub(crate) fn is_challenge_status(status: u16) -> bool {
    matches!(status, 403 | 429 | 503)
}

/// Whether an HTML document's `<title>` is a known challenge interstitial title.
pub(crate) fn has_challenge_title(html: &str) -> bool {
    let doc = dom::parse_html(html);
    let title = doc.select("title").first().text();
    let title = title
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .to_lowercase();
    CHALLENGE_TITLES.contains(&title.as_str())
}

/// Whether prose text has meaningful visible content: an alphanumeric character
/// outside URL-like tokens. A URL alone (an autolink, or the destination of a
/// bracketed construct that is not a link, like an outer link wrapping a link) is a
/// destination, not readable text.
fn has_meaningful_text(text: &str) -> bool {
    text.split_whitespace()
        .filter(|token| !token.contains("://"))
        .any(|token| token.chars().any(char::is_alphanumeric))
}

/// Visible text of a raw HTML block, ignoring tags, comments and non-rendering elements.
fn html_block_text(html: &str) -> String {
    let doc = dom::parse_html(html);
    doc.body()
        .map(readable_text_outside_ignored)
        .unwrap_or_default()
}

/// Whether Markdown contains at least one meaningful content block.
///
/// Text counts in headings, paragraphs, list items, block quotes, table cells (header
/// cells included) and HTML blocks; any non-whitespace code block counts. Whitespace,
/// horizontal rules, image alt text, link destinations and HTML markup do not, so
/// images alone (even with alt text) and empty or image-only links never make content
/// usable. Reference-style links and images count as links and images even when their
/// definition is missing, because the predicate judges a page fragment.
pub(crate) fn has_usable_markdown(markdown: &str) -> bool {
    let mut as_reference = |_: BrokenLink<'_>| Some((CowStr::from(""), CowStr::from("")));
    let parser =
        Parser::new_with_broken_link_callback(markdown, markdown::GFM, Some(&mut as_reference));
    let mut image_depth = 0usize;
    let mut in_code_block = false;
    let mut html_block = String::new();
    for event in parser {
        match event {
            Event::Start(Tag::Image { .. }) => image_depth += 1,
            Event::End(TagEnd::Image) => image_depth = image_depth.saturating_sub(1),
            Event::Start(Tag::CodeBlock(_)) => in_code_block = true,
            Event::End(TagEnd::CodeBlock) => in_code_block = false,
            Event::Text(text) if in_code_block => {
                if text.chars().any(|c| !c.is_whitespace()) {
                    return true;
                }
            }
            Event::Text(text) | Event::Code(text) if image_depth == 0 => {
                if has_meaningful_text(&text) {
                    return true;
                }
            }
            Event::Html(html) => html_block.push_str(&html),
            Event::End(TagEnd::HtmlBlock) => {
                if has_meaningful_text(&html_block_text(&html_block)) {
                    return true;
                }
                html_block.clear();
            }
            _ => {}
        }
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn challenge_headers_match_documented_vendor_values_only() {
        use reqwest::header::{HeaderMap, HeaderName, HeaderValue};
        let headers = |pairs: &[(&'static str, &'static str)]| {
            let mut map = HeaderMap::new();
            for (name, value) in pairs {
                map.append(
                    HeaderName::from_static(name),
                    HeaderValue::from_static(value),
                );
            }
            map
        };
        assert!(has_challenge_header(&headers(&[(
            "cf-mitigated",
            "challenge"
        )])));
        assert!(has_challenge_header(&headers(&[(
            "cf-mitigated",
            " Challenge "
        )])));
        assert!(has_challenge_header(&headers(&[(
            "x-amzn-waf-action",
            "challenge"
        )])));
        assert!(has_challenge_header(&headers(&[(
            "x-amzn-waf-action",
            "captcha"
        )])));
        assert!(has_challenge_header(&headers(&[
            ("x-amzn-waf-action", "other"),
            ("x-amzn-waf-action", "captcha"),
        ])));
        assert!(!has_challenge_header(&headers(&[])));
        assert!(!has_challenge_header(&headers(&[(
            "cf-mitigated",
            "allow"
        )])));
        assert!(!has_challenge_header(&headers(&[(
            "x-amzn-waf-action",
            "block"
        )])));
        assert!(!has_challenge_header(&headers(&[("cf-ray", "challenge")])));
    }

    #[test]
    fn challenge_titles_are_exact_interstitial_titles() {
        let page =
            |title: &str| format!("<html><head><title>{title}</title></head><body></body></html>");
        assert!(has_challenge_title(&page("Just a moment...")));
        assert!(has_challenge_title(&page("\n  just A   MOMENT... ")));
        assert!(has_challenge_title(&page(
            "Attention Required! | Cloudflare"
        )));
        assert!(!has_challenge_title(&page("Access denied")));
        assert!(!has_challenge_title(&page(
            "Just a moment... please read our article"
        )));
        assert!(!has_challenge_title(
            "<html><body><h1>Just a moment...</h1></body></html>"
        ));
        assert!(is_challenge_status(403) && is_challenge_status(429) && is_challenge_status(503));
        assert!(
            !is_challenge_status(200) && !is_challenge_status(404) && !is_challenge_status(502)
        );
    }

    #[test]
    fn shell_markers_require_low_text() {
        assert!(detect_js_shell(
            r#"<html><body><div id="root"></div><script src="/app.js"></script></body></html>"#
        ));
        assert!(detect_js_shell(
            r#"<html><body><div id="app">Loading...</div><script src="/app.js"></script></body></html>"#
        ));
        assert!(detect_js_shell(
            r#"<html><body><div id="app"></div><script src="/a.js"></script><script src="/b.js"></script></body></html>"#
        ));
        assert!(detect_js_shell(
            r#"<html><body><noscript>Please enable JavaScript to view this documentation site.</noscript><div id="root"></div></body></html>"#
        ));
        assert!(detect_js_shell(
            r#"<html><body><script src="/bundle.js"></script></body></html>"#
        ));
        assert!(detect_js_shell(
            r#"<html><body><script>window.__DATA__ = "{}"; </script><script>window.boot = function(){};</script></body></html>"#
        ));
        // Plain empty, image-only, and ordinary text pages are not shells.
        assert!(!detect_js_shell("<html><body></body></html>"));
        assert!(!detect_js_shell(
            r#"<html><body><img src="/diagram.png" alt="Diagram"></body></html>"#
        ));
        assert!(!detect_js_shell(
            r#"<html><body><h1>Docs</h1><p>This is an ordinary static article with enough readable words to be real content.</p><script src="/analytics.js"></script></body></html>"#
        ));
        // A single small script on a page with visible markup is not script-heavy.
        assert!(!detect_js_shell(
            r#"<html><body><div class="hero">Loading guide</div><script src="/analytics.js"></script></body></html>"#
        ));
        assert!(!detect_js_shell(
            r#"<html><body><div>Loading...</div><script src="/analytics.js"></script></body></html>"#
        ));
        // Low text with a non-shell marker absence: filler from long article is not shell.
        let long = "word ".repeat(200);
        assert!(!detect_js_shell(&format!(
            r#"<html><body><div id="root"></div><p>{long}</p></body></html>"#
        )));
        // Script-heavy markup in <head> still counts as a shell marker.
        assert!(detect_js_shell(
            r#"<html><head><script>window.a=1;</script><script>window.b=2;</script></head><body></body></html>"#
        ));
        assert!(detect_js_shell(
            r#"<html><head><script src="/bundle.js"></script></head><body></body></html>"#
        ));
        // Hidden body text is not readable and must not suppress shell detection.
        let hidden_text = "hidden boilerplate text ".repeat(30);
        assert!(detect_js_shell(&format!(
            r#"<html><body><div id="root"></div><script src="/app.js"></script><div hidden>{hidden_text}</div></body></html>"#
        )));
        assert!(detect_js_shell(&format!(
            r#"<html><body><div id="root"></div><script src="/app.js"></script><div style="display:none">{hidden_text}</div></body></html>"#
        )));
    }

    #[test]
    fn usable_markdown_ignores_link_destinations_and_linked_images() {
        // Normal visible link text remains meaningful in every block type.
        assert!(has_usable_markdown(
            "A [visible link](https://example.com/path) sentence."
        ));
        assert!(has_usable_markdown(
            "# [Heading link](https://example.com/h)"
        ));
        assert!(has_usable_markdown("- [Item link](https://example.com/i)"));
        assert!(has_usable_markdown(
            "1. [Ordered link](https://example.com/o)"
        ));
        assert!(has_usable_markdown("> [Quote link](https://example.com/q)"));
        assert!(has_usable_markdown(
            "| [Cell link](https://example.com/c) | |\n| --- | --- |"
        ));
        assert!(has_usable_markdown(
            "[![alt](img.png) Caption](https://example.com/l)"
        ));
        assert!(has_usable_markdown("[Reference text][ref]"));
        assert!(has_usable_markdown("[![alt](img.png)][ref] Caption"));

        // Empty links and linked images have no visible meaningful text.
        assert!(!has_usable_markdown("[](https://example.com/only-url)"));
        assert!(!has_usable_markdown("[ ](https://example.com/only-url)"));
        assert!(!has_usable_markdown(
            "[![alt text](image.png)](https://example.com/linked-image)"
        ));
        assert!(!has_usable_markdown("[![alt text](image.png)][ref]"));
        assert!(!has_usable_markdown(
            "# [![alt](image.png)](https://example.com/heading)"
        ));
        assert!(!has_usable_markdown(
            "- [![alt](image.png)](https://example.com/list)"
        ));
        assert!(!has_usable_markdown(
            "> [![alt](image.png)](https://example.com/quote)"
        ));
        assert!(!has_usable_markdown(
            "| [![alt](image.png)](https://example.com/table) | |\n| --- | --- |"
        ));
        assert!(!has_usable_markdown(
            "[[ ](https://example.com/inner)](https://example.com/outer)"
        ));
    }

    #[test]
    fn usable_markdown_blocks() {
        assert!(has_usable_markdown("# Heading"));
        assert!(has_usable_markdown("A paragraph with text."));
        assert!(has_usable_markdown("- item text"));
        assert!(has_usable_markdown("1. numbered item"));
        assert!(has_usable_markdown("> quoted prose"));
        assert!(has_usable_markdown("```rust\nlet x = 1;\n```"));
        assert!(has_usable_markdown("```\n{}\n```"));
        assert!(has_usable_markdown("| A | B |\n| --- | --- |\n| 1 | 2 |"));
        assert!(has_usable_markdown("| A | B |\n| --- | --- |"));
        assert!(has_usable_markdown("![alt](x.png) Caption text"));

        assert!(!has_usable_markdown(""));
        assert!(!has_usable_markdown("   \n\t\n"));
        assert!(!has_usable_markdown("---"));
        assert!(!has_usable_markdown("* * *\n\n___"));
        assert!(!has_usable_markdown("![alt text only](image.png)"));
        assert!(!has_usable_markdown("![one](a.png) ![two](b.png)"));
        assert!(!has_usable_markdown("![](a.png)"));
        assert!(!has_usable_markdown("![diagram [v2]](x.png)"));
        assert!(!has_usable_markdown("![diagram \\[v2\\]](x.png)"));
        assert!(!has_usable_markdown("![diagram [v2]][ref]"));
        assert!(!has_usable_markdown("# ![diagram [v2]](x.png)"));
        assert!(!has_usable_markdown("- ![diagram [v2]](x.png)"));
        assert!(!has_usable_markdown("> ![diagram [v2]](x.png)"));
        assert!(!has_usable_markdown(
            "| ![diagram [v2]](x.png) | |\n| --- | --- |"
        ));
        assert!(has_usable_markdown("![diagram [v2]](x.png) Caption text"));
        assert!(!has_usable_markdown("```\n   \n```"));
        assert!(!has_usable_markdown(
            "|  |  |\n| --- | --- |\n| ![x](a.png) | |"
        ));
        assert!(!has_usable_markdown("<!-- boilerplate comment -->"));
        assert!(!has_usable_markdown("###"));
        assert!(!has_usable_markdown("- ![img](x.png)"));
        assert!(!has_usable_markdown("> ![img](x.png)"));
    }

    #[cfg(feature = "browser")]
    fn data(
        final_url: &str,
        status: Option<u16>,
        content_type: Option<&str>,
        dom: &str,
    ) -> BrowserCaptureData {
        BrowserCaptureData {
            final_url: final_url.to_string(),
            http_status: status,
            content_type: content_type.map(str::to_string),
            dom: dom.to_string(),
        }
    }

    /// Validation failure as the entry error code, status, and final URL it reports.
    #[cfg(feature = "browser")]
    fn rejected(data: BrowserCaptureData) -> (Option<String>, crate::error::EntryError) {
        let failure = validate_browser_data(data).unwrap_err();
        (failure.final_url, failure.error.to_entry_error())
    }

    #[cfg(feature = "browser")]
    #[test]
    fn browser_outcome_validation_matrix() {
        use crate::error::EntryErrorCode;

        // Valid HTTP(S) HTML capture.
        let valid = validate_browser_data(data(
            "https://example.com/page#frag",
            Some(200),
            Some("text/html; charset=utf-8"),
            "<html></html>",
        ))
        .unwrap();
        assert_eq!(valid.final_url.as_str(), "https://example.com/page");
        assert_eq!(valid.http_status, Some(200));

        // Missing media type and XHTML are allowed.
        assert!(
            validate_browser_data(data("https://example.com/", Some(200), None, "<p>x</p>"))
                .is_ok()
        );
        assert!(
            validate_browser_data(data(
                "https://example.com/",
                Some(200),
                Some("application/xhtml+xml"),
                "<p>x</p>"
            ))
            .is_ok()
        );
        // Unavailable status is allowed (null http_status).
        assert!(
            validate_browser_data(data(
                "https://example.com/",
                None,
                Some("text/html"),
                "<p>x</p>"
            ))
            .is_ok()
        );

        // Final URL outside HTTP(S) -> non_http_url.
        for url in [
            "data:text/html,hello",
            "about:blank",
            "ftp://example.com/x",
            "not a url",
        ] {
            let (final_url, err) = rejected(data(url, Some(200), None, "<p>x</p>"));
            assert_eq!(err.code, EntryErrorCode::NonHttpUrl, "url {url}");
            assert_eq!(final_url, None);
        }
        // Credential-bearing final URL -> credentials_in_url.
        let (final_url, err) = rejected(data(
            "https://user:pass@example.com/x",
            Some(200),
            Some("text/html"),
            "<p>x</p>",
        ));
        assert_eq!(err.code, EntryErrorCode::CredentialsInUrl);
        assert_eq!(final_url, None);

        // Non-2xx main-document status -> http_status with status attached.
        let (final_url, err) = rejected(data(
            "https://example.com/missing",
            Some(404),
            Some("text/html"),
            "<p>not found</p>",
        ));
        assert_eq!(err.code, EntryErrorCode::HttpStatus);
        assert_eq!(err.http_status, Some(404));
        assert_eq!(final_url.as_deref(), Some("https://example.com/missing"));

        // Available non-HTML media type -> unsupported_media_type.
        let (final_url, err) = rejected(data(
            "https://example.com/plain",
            Some(200),
            Some("text/plain"),
            "text",
        ));
        assert_eq!(err.code, EntryErrorCode::UnsupportedMediaType);
        assert_eq!(final_url.as_deref(), Some("https://example.com/plain"));

        // Oversized serialized DOM -> body_too_large.
        let big = "x".repeat(MAX_DOM_BYTES + 1);
        let (final_url, err) = rejected(data(
            "https://example.com/big",
            Some(200),
            Some("text/html"),
            &big,
        ));
        assert_eq!(err.code, EntryErrorCode::BodyTooLarge);
        assert_eq!(final_url.as_deref(), Some("https://example.com/big"));
    }
}
