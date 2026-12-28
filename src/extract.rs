//! Readability-style extraction, full-body cleanup, extraction fallback, and metadata discovery.
//!
//! Each page is parsed once: the base URL is read and boilerplate removed on that
//! document, which then goes to Readability; its article is post-cleaned in place,
//! content images are normalized, and the result is converted to Markdown once. Only a
//! whole-body fallback parses the page again, because the main path consumed it.

use dom_query::{Document, NodeRef};
use dom_smoothie::{Config, Metadata, Readability};
use serde::Serialize;
use url::Url;

use crate::assets::ContentMarkdown;
use crate::dom;
use crate::error::{Warning, WarningCode};
use crate::markdown;
use crate::naming;
use crate::policy;

/// Which extraction pipeline produced the cleaned content.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum ExtractionMode {
    Main,
    Full,
    FallbackFull,
    /// The site served Markdown; it is kept as written.
    SourceMarkdown,
    /// A non-page file saved directly from an explicit Seed URL as `raw.<ext>`.
    SourceDocument,
}

/// Discovered page metadata.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct PageMetadata {
    pub title: Option<String>,
    pub byline: Option<String>,
    pub site_name: Option<String>,
    pub published_at: Option<String>,
}

/// Result of extraction: content Markdown with image placeholders, plus metadata.
#[derive(Debug, Clone)]
pub(crate) struct ExtractedContent {
    pub mode: ExtractionMode,
    pub content: ContentMarkdown,
    pub metadata: PageMetadata,
    pub warnings: Vec<Warning>,
    pub usable: bool,
}

fn non_empty(value: &str) -> Option<String> {
    let trimmed = value.trim();
    if trimmed.is_empty() {
        None
    } else {
        Some(trimmed.to_string())
    }
}

fn non_empty_opt(value: Option<String>) -> Option<String> {
    value.as_deref().and_then(non_empty)
}

fn metadata_from_meta(meta: Metadata) -> PageMetadata {
    PageMetadata {
        title: non_empty(&meta.title),
        byline: non_empty_opt(meta.byline),
        site_name: non_empty_opt(meta.site_name),
        published_at: non_empty_opt(meta.published_time),
    }
}

/// Readability over an already parsed document. Built directly rather than through
/// `Readability::with_document`, whose only failure is a document URL that is not
/// absolute; `final_url` is always a validated absolute HTTP(S) URL.
fn readability(doc: Document, final_url: &Url, config: Config) -> Readability {
    Readability {
        doc,
        doc_url: Some(final_url.to_string()),
        config,
    }
}

/// Readability metadata (meta tags and JSON-LD) of an unmodified document, which is
/// handed back for further processing.
fn document_metadata(doc: Document, final_url: &Url) -> (PageMetadata, Document) {
    let readability = readability(doc, final_url, Config::default());
    let meta = readability.get_article_metadata(readability.parse_json_ld());
    (metadata_from_meta(meta), readability.doc)
}

/// Resolve the document base URL from the first `<base href>` (resolved against the
/// final URL). As in browsers only the first `<base>` with an `href` counts; when it is
/// empty, unparseable, or not HTTP(S), the final URL is the base.
fn document_base_url(doc: &Document, final_url: &Url) -> Url {
    doc.select("base[href]")
        .nodes()
        .first()
        .and_then(|base| base.attr("href"))
        .map(|href| href.trim().to_string())
        .filter(|href| !href.is_empty())
        .and_then(|href| final_url.join(&href).ok())
        .filter(|base| matches!(base.scheme(), "http" | "https"))
        .unwrap_or_else(|| final_url.clone())
}

/// Where links in the captured page resolve.
struct PageUrls<'a> {
    /// Document base URL (`<base href>` or the final URL).
    base: Url,
    /// Final URL of the captured page.
    page: &'a Url,
}

const HEADINGS: &str = "h1, h2, h3, h4, h5, h6";

fn is_heading(node: &NodeRef<'_>) -> bool {
    ["h1", "h2", "h3", "h4", "h5", "h6"]
        .iter()
        .any(|tag| node.has_name(tag))
}

/// Replace `node` with its children.
fn unwrap(node: &NodeRef<'_>) {
    if let Some(first) = node.first_child() {
        node.insert_siblings_before(&first);
    }
    node.remove_from_parent();
}

const BOILERPLATE_MARKERS: &[&str] = &[
    "cookie",
    "consent",
    "gdpr",
    "sidebar",
    "related",
    "breadcrumb",
    "newsletter",
    "subscribe",
    "advert",
    "sponsor",
    "editsection",
    "edit-section",
    "popup",
    "modal",
    "social-share",
    "share-buttons",
    "site-footer",
    "site-nav",
    "main-nav",
    "navbar",
];

/// Class/id tokens such as `with-sidebar`, `has-sidebar`, or `no-sidebar`
/// describe layout state rather than a boilerplate region to remove.
fn is_layout_modifier_token(token: &str) -> bool {
    const MODIFIER_PREFIXES: &[&str] = &["with-", "without-", "has-", "no-"];
    let normalized = token.replace('_', "-");
    MODIFIER_PREFIXES
        .iter()
        .any(|prefix| normalized.starts_with(prefix) || normalized.contains(&format!("-{prefix}")))
}

/// Whether `marker` occurs in a class token as a whole word: preceded by the token start
/// or a non-alphanumeric separator, and followed by the token end or a separator
/// (an optional plural `s` is allowed, as in `cookies-banner`).
fn token_contains_marker(token: &str, marker: &str) -> bool {
    let is_word_char = |ch: char| ch.is_ascii_alphanumeric();
    let mut offset = 0usize;
    while let Some(found) = token[offset..].find(marker) {
        let start = offset + found;
        let end = start + marker.len();
        let before_ok = token[..start]
            .chars()
            .next_back()
            .is_none_or(|ch| !is_word_char(ch));
        let rest = &token[end..];
        let rest = rest.strip_prefix('s').unwrap_or(rest);
        let after_ok = rest.chars().next().is_none_or(|ch| !is_word_char(ch));
        if before_ok && after_ok {
            return true;
        }
        offset = end;
    }
    false
}

fn matched_boilerplate_markers(class_tokens: &[String], id: Option<&str>) -> Vec<&'static str> {
    let mut matched = Vec::new();
    for token in class_tokens {
        if is_layout_modifier_token(token) {
            continue;
        }
        for &marker in BOILERPLATE_MARKERS {
            if token_contains_marker(token, marker) && !matched.contains(&marker) {
                matched.push(marker);
            }
        }
    }
    // Ids name document sections (`cookie-settings`, `subscribe-to-events`), so only an
    // id that is exactly a marker identifies a boilerplate region.
    if let Some(id) = id
        && let Some(&marker) = BOILERPLATE_MARKERS.iter().find(|marker| **marker == id)
        && !matched.contains(&marker)
    {
        matched.push(marker);
    }
    matched
}

fn is_main_cleanup_target(node: &NodeRef<'_>) -> bool {
    if dom::is_non_content(node)
        || ["nav", "aside", "footer", "dialog"]
            .iter()
            .any(|tag| node.has_name(tag))
    {
        return true;
    }
    if is_heading(node) {
        return false;
    }
    if let Some(role) = node.attr("role")
        && matches!(
            role.trim().to_ascii_lowercase().as_str(),
            "navigation"
                | "banner"
                | "contentinfo"
                | "complementary"
                | "dialog"
                | "search"
                | "menubar"
                | "menu"
        )
    {
        return true;
    }
    let class_tokens: Vec<String> = node
        .attr("class")
        .map(|class| {
            class
                .split_whitespace()
                .map(|token| token.to_ascii_lowercase())
                .collect()
        })
        .unwrap_or_default();
    let id = node.attr("id").map(|id| id.trim().to_ascii_lowercase());
    let matched = matched_boilerplate_markers(&class_tokens, id.as_deref());
    if matched.is_empty() {
        return false;
    }
    // Layout wrappers around the main landmark (or the landmark itself) are kept, as are
    // `sidebar` layouts around an article.
    if node.has_name("main") || !dom::select(*node, "main").is_empty() {
        return false;
    }
    if matched.iter().all(|marker| *marker == "sidebar")
        && !dom::select(*node, "article").is_empty()
    {
        return false;
    }
    true
}

fn is_empty_anchor(node: &NodeRef<'_>) -> bool {
    node.has_name("a") && node.first_element_child().is_none() && node.text().trim().is_empty()
}

/// Whether `href` points at a fragment of the captured page itself.
fn is_same_page_fragment(href: &str, base_url: &Url, page_url: &Url) -> bool {
    let trimmed = href.trim();
    if trimmed.starts_with('#') {
        return true;
    }
    let Ok(resolved) = base_url.join(trimmed) else {
        return false;
    };
    if resolved.fragment().is_none() {
        return false;
    }
    naming::normalized_url_string(&resolved) == naming::normalized_url_string(page_url)
}

fn is_same_page_anchor(node: &NodeRef<'_>, urls: &PageUrls<'_>) -> bool {
    node.has_name("a")
        && node
            .attr("href")
            .is_some_and(|href| is_same_page_fragment(&href, &urls.base, urls.page))
}

/// Permalink glyphs that carry no content once a heading anchor is gone.
fn is_permalink_glyph(ch: char) -> bool {
    ch.is_whitespace()
        || matches!(
            ch,
            '#' | '\u{00B6}' | '\u{00A7}' | '\u{1F517}' | '\u{200B}'
                ..='\u{200D}' | '\u{2060}' | '\u{FEFF}'
        )
}

/// Same-page permalink anchors such as `<a href="#x">¶</a>` or icon-only
/// `<a href="#x"><svg>...</svg></a>` that would render as noise links.
fn is_decorative_fragment_anchor(node: &NodeRef<'_>, urls: &PageUrls<'_>) -> bool {
    is_same_page_anchor(node, urls)
        && node.text().chars().all(is_permalink_glyph)
        && dom::select(*node, "img").is_empty()
}

fn is_ignorable_child(node: &NodeRef<'_>) -> bool {
    node.is_comment() || (node.is_text() && node.text().trim().is_empty())
}

/// Headings whose only content is a link to their own fragment, such as
/// `<h2><a href="#sign-in">Sign in</a></h2>`, become plain heading text.
fn unwrap_heading_self_links(root: NodeRef<'_>, urls: &PageUrls<'_>) {
    for heading in dom::select(root, HEADINGS) {
        let content: Vec<NodeRef<'_>> = heading
            .children()
            .into_iter()
            .filter(|child| !is_ignorable_child(child))
            .collect();
        if let [only] = content.as_slice()
            && is_same_page_anchor(only, urls)
        {
            unwrap(only);
        }
    }
}

fn normalize_heading_buttons(root: NodeRef<'_>) {
    for heading in dom::select(root, HEADINGS) {
        heading.strip_elements(&["button"]);
    }
}

fn resolve_anchors(root: NodeRef<'_>, base_url: &Url) {
    for element in dom::select(root, "a[href], area[href]") {
        let Some(href) = element.attr("href") else {
            continue;
        };
        let trimmed = href.trim();
        if trimmed.is_empty() {
            continue;
        }
        if let Ok(joined) = base_url.join(trimmed) {
            element.set_attr("href", joined.as_str());
        }
    }
}

/// Negative class/id substrings used by Readability's class-weight heuristic, mirrored
/// so that class tokens which only contain one by accident can be removed before
/// Readability scores the page; otherwise it drops the content they mark.
const READABILITY_NEGATIVE_MARKERS: &[&str] = &[
    "-ad-",
    "hidden",
    "banner",
    "combx",
    "comment",
    "com-",
    "contact",
    "footer",
    "gdpr",
    "masthead",
    "media",
    "meta",
    "outbrain",
    "promo",
    "related",
    "share",
    "shoutbox",
    "sidebar",
    "skyscraper",
    "sponsor",
    "shopping",
    "tags",
    "widget",
];

const CSS_UTILITY_PREFIXES: &[&str] = &[
    "overflow-",
    "overflow-x-",
    "overflow-y-",
    "outline-",
    "backface-",
];

fn token_has_readability_negative_marker(token: &str) -> bool {
    READABILITY_NEGATIVE_MARKERS
        .iter()
        .any(|marker| token.contains(marker))
}

fn token_is_css_utility(token: &str) -> bool {
    let utility = token
        .rsplit([':', '/'])
        .next()
        .unwrap_or(token)
        .trim_end_matches('!');
    CSS_UTILITY_PREFIXES
        .iter()
        .any(|prefix| token.starts_with(prefix) || utility.starts_with(prefix))
}

fn marker_is_semantic_plural(token: &str, start: usize, marker: &str) -> bool {
    if !marker
        .chars()
        .next_back()
        .is_some_and(|ch| ch.is_ascii_alphanumeric())
    {
        return false;
    }
    let preceded_by_alphanumeric = token
        .get(..start)
        .and_then(|before| before.chars().next_back())
        .is_some_and(|ch| ch.is_ascii_alphanumeric());
    if preceded_by_alphanumeric {
        return false;
    }
    let Some(after_marker) = token.get(start + marker.len()..) else {
        return false;
    };
    let Some(after_s) = after_marker.strip_prefix('s') else {
        return false;
    };
    after_s.is_empty()
        || after_s
            .chars()
            .next()
            .is_some_and(|ch| !ch.is_ascii_alphanumeric())
}

/// Whether a class token only trips Readability's substring matcher by accident,
/// such as the CSS utility class `overflow-hidden` containing `hidden` or
/// `unrelated` containing `related`.
fn should_drop_readability_class_token(token: &str) -> bool {
    let lower = token.to_ascii_lowercase();
    if !token_has_readability_negative_marker(&lower) {
        return false;
    }
    if token_is_css_utility(&lower) {
        return true;
    }
    // The marker check above guarantees the loop sees at least one marker.
    for marker in READABILITY_NEGATIVE_MARKERS {
        let mut offset = 0;
        while let Some(found) = lower[offset..].find(marker) {
            let start = offset + found;
            let before = lower[..start].chars().next_back();
            let after = lower[start + marker.len()..].chars().next();
            let marker_is_word = marker
                .chars()
                .next()
                .is_some_and(|ch| ch.is_ascii_alphabetic());
            let embedded = marker_is_word
                && (before.is_some_and(|ch| ch.is_ascii_alphanumeric())
                    || after.is_some_and(|ch| ch.is_ascii_alphanumeric()));
            if !embedded || marker_is_semantic_plural(&lower, start, marker) {
                return false;
            }
            offset = start + marker.len();
        }
    }
    true
}

/// Clear CSS `url(...)` values from inline styles on image-associated elements before
/// Readability runs. dom_smoothie's lazy-image handling otherwise treats the whole
/// `style` attribute of a `figure`, `picture`, or `img` element as an image source and
/// fabricates an `<img>` destination from it. Elements hidden by that inline style are
/// removed instead so their hidden state is preserved; CSS backgrounds are skipped.
fn sanitize_readability_styles(root: NodeRef<'_>) {
    for element in dom::select(root, "figure[style], picture[style], img[style]") {
        let Some(style) = element.attr("style") else {
            continue;
        };
        if !style.to_ascii_lowercase().contains("url(") {
            continue;
        }
        if dom::is_hidden(&element) {
            element.remove_from_parent();
        } else {
            element.remove_attr("style");
        }
    }
}

fn sanitize_readability_classes(root: NodeRef<'_>) {
    for element in dom::select(root, "[class]") {
        let Some(class) = element.attr("class") else {
            continue;
        };
        let tokens: Vec<&str> = class.split_whitespace().collect();
        let kept: Vec<&str> = tokens
            .iter()
            .copied()
            .filter(|token| !should_drop_readability_class_token(token))
            .collect();
        if kept.len() == tokens.len() {
            continue;
        }
        if kept.is_empty() {
            element.remove_attr("class");
        } else {
            element.set_attr("class", &kept.join(" "));
        }
    }
}

fn valid_language_hint(raw: &str) -> Option<String> {
    let lang = raw
        .trim()
        .trim_matches(|ch: char| matches!(ch, ',' | ';'))
        .to_ascii_lowercase();
    if lang.is_empty() || lang.len() > 32 {
        return None;
    }
    if matches!(
        lang.as_str(),
        "none" | "default" | "highlight" | "name" | "notranslate"
    ) {
        return None;
    }
    if !lang
        .chars()
        .all(|ch| ch.is_ascii_alphanumeric() || matches!(ch, '+' | '#' | '_' | '-' | '.'))
    {
        return None;
    }
    Some(lang)
}

fn class_language_hint(node: &NodeRef<'_>) -> Option<String> {
    let class = node.attr("class")?;
    for token in class.split_whitespace() {
        let lower = token.to_ascii_lowercase();
        for prefix in ["language-", "lang-"] {
            if let Some(rest) = lower.strip_prefix(prefix)
                && let Some(lang) = valid_language_hint(rest)
            {
                return Some(lang);
            }
        }
    }
    None
}

fn data_language_hint(node: &NodeRef<'_>) -> Option<String> {
    for name in ["data-lang", "data-language"] {
        if let Some(value) = node.attr(name) {
            let trimmed = value.trim();
            let raw = trimmed
                .strip_prefix("language-")
                .or_else(|| trimmed.strip_prefix("lang-"))
                .unwrap_or(trimmed);
            if let Some(lang) = valid_language_hint(raw) {
                return Some(lang);
            }
        }
    }
    None
}

/// The language hint in `node`'s `class` attribute, if any.
fn class_attr_language_hint(node: &NodeRef<'_>) -> Option<String> {
    let class_attr = node.attr("class")?;
    let tokens: Vec<&str> = class_attr.split_whitespace().collect();
    for (idx, token) in tokens.iter().enumerate() {
        let lower = token.to_ascii_lowercase();
        if lower == "brush:"
            && let Some(next) = tokens.get(idx + 1)
            && let Some(lang) = valid_language_hint(next)
        {
            return Some(lang);
        }
        if let Some(rest) = lower.strip_prefix("brush:")
            && let Some(lang) = valid_language_hint(rest)
        {
            return Some(lang);
        }
    }
    for token in tokens {
        let lower = token.to_ascii_lowercase();
        if let Some(lang) = marked_language(&lower).or_else(|| {
            let rest = lower.strip_prefix("highlight-")?;
            valid_language_hint(rest.strip_prefix("source-").unwrap_or(rest))
        }) {
            return Some(lang);
        }
    }
    None
}

/// The language of a class token ending in `language-<x>` or `lang-<x>`, either
/// alone or after any prefix ending in a separator (`code-lang-html`).
fn marked_language(token: &str) -> Option<String> {
    ["language-", "lang-"].iter().find_map(|marker| {
        let start = token.rfind(marker)?;
        let separated = token[..start]
            .chars()
            .next_back()
            .is_none_or(|ch| !ch.is_ascii_alphanumeric());
        separated
            .then(|| valid_language_hint(&token[start + marker.len()..]))
            .flatten()
    })
}

/// How many ancestors of a `pre` are searched for highlighter class hints.
const LANGUAGE_HINT_ANCESTOR_LEVELS: usize = 2;

fn detect_language_hint(pre: &NodeRef<'_>) -> Option<String> {
    if let Some(lang) = data_language_hint(pre).or_else(|| class_attr_language_hint(pre)) {
        return Some(lang);
    }
    for code in pre.element_children() {
        if code.has_name("code")
            && let Some(lang) =
                data_language_hint(&code).or_else(|| class_attr_language_hint(&code))
        {
            return Some(lang);
        }
    }
    // Wrappers carry highlighter classes (`highlight-python3 > highlight > pre`), but
    // `data-lang` far up the tree is usually an i18n marker, so data attributes are only
    // read from the direct parent and classes from at most two ancestor levels.
    let mut ancestor = pre.parent();
    for level in 0..LANGUAGE_HINT_ANCESTOR_LEVELS {
        let Some(node) = ancestor else {
            break;
        };
        if node.has_name("body") || node.has_name("html") {
            break;
        }
        if level == 0
            && let Some(lang) = data_language_hint(&node)
        {
            return Some(lang);
        }
        if let Some(lang) = class_attr_language_hint(&node) {
            return Some(lang);
        }
        ancestor = node.parent();
    }
    None
}

fn annotate_code_languages(root: NodeRef<'_>) {
    for pre in dom::select(root, "pre") {
        if class_language_hint(&pre).is_some() {
            continue;
        }
        let code_has_language = pre
            .element_children()
            .iter()
            .any(|child| child.has_name("code") && class_language_hint(child).is_some());
        if code_has_language {
            continue;
        }
        let Some(lang) = detect_language_hint(&pre) else {
            continue;
        };
        let class = match pre.attr("class") {
            Some(existing) if !existing.trim().is_empty() => {
                format!("{} language-{lang}", existing.trim())
            }
            _ => format!("language-{lang}"),
        };
        pre.set_attr("class", &class);
    }
}

fn is_placeholder_var_text(text: &str) -> bool {
    let trimmed = text.trim();
    trimmed.len() >= 2
        && trimmed.chars().any(|ch| ch.is_ascii_uppercase())
        && trimmed
            .chars()
            .all(|ch| ch.is_ascii_uppercase() || ch.is_ascii_digit() || matches!(ch, '_' | '-'))
}

fn restore_code_placeholders(root: NodeRef<'_>) {
    for var in dom::select(root, "pre var") {
        let text = var.text();
        if !is_placeholder_var_text(&text) {
            continue;
        }
        let replacement = var.tree.new_text(format!("<{}>", text.trim()));
        var.replace_with(&replacement);
    }
}

fn table_row_cells<'a>(row: &NodeRef<'a>) -> Vec<NodeRef<'a>> {
    row.element_children()
        .into_iter()
        .filter(|child| child.has_name("td") || child.has_name("th"))
        .collect()
}

/// Rows of a table with whether each sits in its `<thead>`.
fn table_rows<'a>(table: &NodeRef<'a>) -> Vec<(NodeRef<'a>, bool)> {
    let mut rows = Vec::new();
    for child in table.element_children() {
        if child.has_name("tr") {
            rows.push((child, false));
        } else if child.has_name("thead") || child.has_name("tbody") || child.has_name("tfoot") {
            let in_thead = child.has_name("thead");
            rows.extend(
                child
                    .element_children()
                    .into_iter()
                    .filter(|row| row.has_name("tr"))
                    .map(|row| (row, in_thead)),
            );
        }
    }
    rows
}

fn normalize_tables(root: NodeRef<'_>) {
    for table in dom::select(root, "table") {
        let has_thead = table
            .element_children()
            .iter()
            .any(|child| child.has_name("thead"));
        let rows = table_rows(&table);
        let Some((first_row, _)) = rows.first() else {
            continue;
        };
        let preserve_first_header = !has_thead && {
            let first_cells = table_row_cells(first_row);
            !first_cells.is_empty() && first_cells.iter().all(|cell| cell.has_name("th"))
        };
        for (idx, (row, in_thead)) in rows.iter().enumerate() {
            for cell in table_row_cells(row) {
                if *in_thead {
                    if cell.has_name("td") {
                        cell.rename("th");
                    }
                } else if !(idx == 0 && preserve_first_header) && cell.has_name("th") {
                    cell.rename("td");
                }
            }
        }
        if has_thead || preserve_first_header {
            continue;
        }
        let columns = rows
            .iter()
            .map(|(row, _)| table_row_cells(row).len())
            .max()
            .unwrap_or(0);
        if columns == 0 {
            continue;
        }
        // GFM tables need a header row: add an empty one after any caption/colgroup.
        let tree = table.tree;
        let thead = tree.new_element("thead");
        let header_row = tree.new_element("tr");
        for _ in 0..columns {
            header_row.append_child(&tree.new_element("th"));
        }
        thead.append_child(&header_row);
        match table
            .element_children()
            .into_iter()
            .rev()
            .find(|child| child.has_name("caption") || child.has_name("colgroup"))
        {
            Some(preceding) => preceding.insert_after(&thead),
            None => table.prepend_child(&thead),
        }
    }
}

fn clean_body(
    body: NodeRef<'_>,
    urls: &PageUrls<'_>,
    should_remove: impl Fn(&NodeRef<'_>) -> bool,
) {
    let targets: Vec<NodeRef<'_>> = dom::select(body, "*")
        .into_iter()
        .filter(|node| {
            should_remove(node)
                || is_empty_anchor(node)
                || is_decorative_fragment_anchor(node, urls)
        })
        .collect();
    for target in targets {
        target.remove_from_parent();
    }
    normalize_heading_buttons(body);
    unwrap_heading_self_links(body, urls);
    annotate_code_languages(body);
    resolve_anchors(body, &urls.base);
}

/// Main-content text below this many non-whitespace characters counts as "too little"
/// when the whole body holds much more (see [`FALLBACK_FULL_TEXT_RATIO`]).
const MIN_MAIN_TEXT_CHARS: usize = 200;

/// The whole body must hold at least this many times the main-content text before a
/// too-short main extraction is replaced by whole-body conversion.
const FALLBACK_FULL_TEXT_RATIO: usize = 5;

/// Cleaned, image-normalized content of one extraction attempt.
struct Candidate {
    content: ContentMarkdown,
    /// Visible text size, counted in non-whitespace characters.
    text_chars: usize,
}

/// Clean the content under `body` in place, normalize its images, and convert it to
/// Markdown once.
fn content_candidate(
    body: NodeRef<'_>,
    urls: &PageUrls<'_>,
    should_remove: impl Fn(&NodeRef<'_>) -> bool,
) -> Candidate {
    clean_body(body, urls, should_remove);
    restore_code_placeholders(body);
    normalize_tables(body);
    let text_chars = body.text().chars().filter(|ch| !ch.is_whitespace()).count();
    Candidate {
        content: ContentMarkdown::from_dom(body, &urls.base),
        text_chars,
    }
}

/// Readability main-content extraction. Boilerplate is removed from the body in place
/// (the head stays intact for Readability metadata), and the article Readability finds
/// is post-cleaned in its own document. `None` when Readability finds no article.
fn main_extraction(doc: Document, urls: &PageUrls<'_>) -> Option<(PageMetadata, Candidate)> {
    {
        let body = doc.body().unwrap_or_else(|| doc.root());
        clean_body(body, urls, is_main_cleanup_target);
        sanitize_readability_classes(body);
        sanitize_readability_styles(body);
    }
    let config = Config {
        keep_classes: true,
        ..Config::default()
    };
    let extracted = readability(doc, urls.page, config).extract().ok()?;
    let metadata = metadata_from_meta(extracted.metadata);
    let doc = extracted.document;
    let root = doc.tree.get(&extracted.root)?;
    let body = doc.body()?;
    // Make the article root the only body child, as if its HTML had been parsed alone.
    if root.id != body.id {
        body.remove_children();
        body.append_child(&root);
    }
    Some((
        metadata,
        content_candidate(body, urls, is_main_cleanup_target),
    ))
}

fn extraction_fallback_warning() -> Warning {
    Warning::new(
        WarningCode::ExtractionFallback,
        "readability extraction failed or yielded too little usable content; converted the whole body",
    )
}

/// Whole-body conversion. Without `metadata` (full mode, or Readability found no
/// article) it is read from the document first.
fn full_body_extraction(
    doc: Document,
    urls: &PageUrls<'_>,
    metadata: Option<PageMetadata>,
    mode: ExtractionMode,
) -> (ExtractedContent, usize) {
    let (metadata, doc) = match metadata {
        Some(metadata) => (metadata, doc),
        None => document_metadata(doc, urls.page),
    };
    let body = doc.body().unwrap_or_else(|| doc.root());
    let Candidate {
        content,
        text_chars,
    } = content_candidate(body, urls, dom::is_unrendered);
    let usable = policy::has_usable_markdown(&content.markdown);
    let warnings = if mode == ExtractionMode::FallbackFull {
        vec![extraction_fallback_warning()]
    } else {
        Vec::new()
    };
    let extracted = ExtractedContent {
        mode,
        content,
        metadata,
        warnings,
        usable,
    };
    (extracted, text_chars)
}

/// Extract main content (or whole body) from decoded HTML.
pub(crate) fn extract_content(html: &str, final_url: &Url, full: bool) -> ExtractedContent {
    let doc = dom::parse_html(html);
    let urls = PageUrls {
        base: document_base_url(&doc, final_url),
        page: final_url,
    };
    if full {
        return full_body_extraction(doc, &urls, None, ExtractionMode::Full).0;
    }

    // The main attempt consumes the document, so a whole-body fallback parses again.
    let fallback = |metadata| {
        full_body_extraction(
            dom::parse_html(html),
            &urls,
            metadata,
            ExtractionMode::FallbackFull,
        )
    };
    let Some((metadata, main)) = main_extraction(doc, &urls) else {
        return fallback(None).0;
    };
    // Images never count toward usability, so the placeholder Markdown decides it.
    if !policy::has_usable_markdown(&main.content.markdown) {
        return fallback(Some(metadata)).0;
    }
    if main.text_chars < MIN_MAIN_TEXT_CHARS {
        let (full, full_chars) = fallback(Some(metadata.clone()));
        if full.usable && full_chars >= main.text_chars.max(1) * FALLBACK_FULL_TEXT_RATIO {
            return full;
        }
    }
    ExtractedContent {
        mode: ExtractionMode::Main,
        content: main.content,
        metadata,
        warnings: Vec::new(),
        usable: true,
    }
}

/// Take source Markdown served by the site as the content: its leading YAML
/// frontmatter is dropped (the raw artifact keeps it), links and images are resolved
/// against `final_url`, and the title comes from the frontmatter `title` or the first
/// ATX level-one heading. `--full` does not apply to source Markdown.
pub(crate) fn extract_markdown(source: &str, final_url: &Url) -> ExtractedContent {
    let split = markdown::split_frontmatter(source);
    let title = split
        .frontmatter
        .and_then(markdown::frontmatter_title)
        .or_else(|| markdown::first_atx_heading(split.body));
    ExtractedContent {
        mode: ExtractionMode::SourceMarkdown,
        content: ContentMarkdown::from_markdown(split.body, final_url),
        metadata: PageMetadata {
            title,
            ..PageMetadata::default()
        },
        warnings: Vec::new(),
        usable: policy::has_usable_markdown(split.body),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn url(s: &str) -> Url {
        Url::parse(s).unwrap()
    }

    #[test]
    fn full_cleanup_strips_non_content_and_inline_hidden_only() {
        let html = r#"<html><head><title>Full Page</title></head><body>
            <nav>Navigation chrome</nav>
            <h1>Kept heading</h1>
            <p style="color: red">Visible paragraph with <a href="/docs/a?x=1#frag">link</a>.</p>
            <p style="display: none">Inline hidden display</p>
            <p style="display:none!important">Compact hidden display</p>
            <p style="visibility:hidden !important">Inline hidden visibility</p>
            <p style="visibility:hidden!important">Compact hidden visibility</p>
            <p hidden>Attribute hidden</p>
            <div aria-hidden="true">Aria hidden only is kept</div>
            <div class="css-hidden">External CSS hidden is kept</div>
            <script>alert(1)</script>
            <style>.x { color: red }</style>
            <noscript>Noscript content</noscript>
            <template><p>Template content</p></template>
        </body></html>"#;
        let result = extract_content(html, &url("https://example.com/page/"), true);
        assert_eq!(result.mode, ExtractionMode::Full);
        assert!(result.usable);
        assert_eq!(result.metadata.title.as_deref(), Some("Full Page"));
        let cleaned = &result.content.markdown;
        assert!(cleaned.contains("Kept heading"));
        assert!(
            cleaned.contains("Navigation chrome"),
            "full mode keeps body chrome: {cleaned}"
        );
        assert!(cleaned.contains("Aria hidden only is kept"));
        assert!(cleaned.contains("External CSS hidden is kept"));
        assert!(!cleaned.contains("Inline hidden display"));
        assert!(!cleaned.contains("Compact hidden display"));
        assert!(!cleaned.contains("Inline hidden visibility"));
        assert!(!cleaned.contains("Compact hidden visibility"));
        assert!(!cleaned.contains("Attribute hidden"));
        assert!(!cleaned.contains("alert(1)"));
        assert!(!cleaned.contains(".x { color"));
        assert!(!cleaned.contains("Noscript content"));
        assert!(!cleaned.contains("Template content"));
        // Relative links resolved against document base URL.
        assert!(
            cleaned.contains("https://example.com/docs/a?x=1#frag"),
            "{cleaned}"
        );
    }

    #[test]
    fn base_href_is_honored_for_links() {
        let html = r#"<html><head><base href="/base/"><title>Base</title></head>
            <body><article><p>Some readable content with a <a href="sub/page.html">link</a> and it keeps going with words.</p></article></body></html>"#;
        let result = extract_content(html, &url("https://example.com/original/page"), true);
        assert!(
            result
                .content
                .markdown
                .contains("(https://example.com/base/sub/page.html)"),
            "{}",
            result.content.markdown
        );
    }

    #[test]
    fn main_extraction_drops_boilerplate_and_keeps_technical_content() {
        let article = "This is the real article body with several sentences of technical content about compilers and runtimes. ".repeat(12);
        let html = format!(
            r#"<html><head><title>Technical Guide</title><meta property="og:site_name" content="Example Docs"></head>
            <body>
              <header><nav><a href="/home">Home</a> <a href="/about">About</a></nav></header>
              <div class="cookie-banner">We use cookies to improve your experience.</div>
              <main><article>
                <h1>Technical Guide</h1>
                <p>{article}</p>
                <h2>Code</h2>
                <pre><code class="language-rust">fn main() {{ println!("hello"); }}</code></pre>
                <p>More text with a <a href="/docs/next">next guide</a>.</p>
              </article></main>
              <aside class="related"><h3>Related links</h3><ul><li><a href="/x">Other</a></li></ul></aside>
              <footer>Copyright notice and footer navigation</footer>
            </body></html>"#
        );
        let result = extract_content(&html, &url("https://example.com/guides/compiler"), false);
        assert_eq!(
            result.mode,
            ExtractionMode::Main,
            "warnings: {:?}",
            result.warnings
        );
        assert!(result.usable);
        assert!(result.warnings.is_empty());
        let md = &result.content.markdown;
        assert!(md.contains("Code"), "{md}");
        assert!(md.contains("fn main()"), "{md}");
        assert_eq!(result.metadata.title.as_deref(), Some("Technical Guide"));
        assert!(md.contains("https://example.com/docs/next"), "{md}");
        assert!(!md.contains("We use cookies"), "{md}");
        assert!(!md.contains("Related links"), "{md}");
        assert!(!md.contains("Copyright notice"), "{md}");
        assert_eq!(result.metadata.site_name.as_deref(), Some("Example Docs"));
    }

    #[test]
    fn thin_content_falls_back_to_full_body_with_warning() {
        let html = r#"<html><head><title>Thin</title></head><body><footer>Short note that readability discards as boilerplate</footer><div hidden>Hidden boilerplate</div></body></html>"#;
        let result = extract_content(html, &url("https://example.com/thin"), false);
        assert_eq!(result.mode, ExtractionMode::FallbackFull);
        assert!(result.usable);
        assert_eq!(result.warnings.len(), 1);
        assert_eq!(result.warnings[0].code, WarningCode::ExtractionFallback);
        assert!(
            result
                .content
                .markdown
                .contains("Short note that readability discards as boilerplate")
        );
        assert!(!result.content.markdown.contains("Hidden boilerplate"));
        assert_eq!(result.metadata.title.as_deref(), Some("Thin"));
    }

    #[test]
    fn unusable_html_is_reported_unusable_after_fallback() {
        for html in [
            "<html><body></body></html>",
            "<html><body><img src=\"/only.png\" alt=\"Only alt text\"></body></html>",
            "<html><body><img src=\"/only.png\" alt=\"diagram [v2]\"></body></html>",
            "<html><body><script>var app = 1;</script></body></html>",
        ] {
            let result = extract_content(html, &url("https://example.com/empty"), false);
            assert!(!result.usable, "should be unusable: {html}");
        }
    }

    fn cleanup_target_for_id(html: &str, id: &str) -> bool {
        let doc = dom::parse_html(html);
        let node = doc
            .select(&format!("#{id}"))
            .nodes()
            .first()
            .copied()
            .unwrap_or_else(|| panic!("missing element with id {id}"));
        is_main_cleanup_target(&node)
    }

    #[test]
    fn class_language_hints_follow_generic_conventions() {
        for (class, expected) in [
            ("language-rust", Some("rust")),
            ("lang-go", Some("go")),
            ("codeblock codeblock-lang-html", Some("html")),
            ("x_language-toml", Some("toml")),
            ("Editor-Lang-YAML", Some("yaml")),
            ("highlight-python3 notranslate", Some("python3")),
            ("highlight-source-js", Some("js")),
            ("brush: ruby", Some("ruby")),
            ("brush:perl", Some("perl")),
            ("slang-term", None),
            ("language-", None),
            ("codeblock plain", None),
        ] {
            let doc = dom::parse_html(&format!("<code class=\"{class}\"></code>"));
            let node = doc.select("code").nodes().first().copied().expect("code");
            assert_eq!(
                class_attr_language_hint(&node).as_deref(),
                expected,
                "{class}"
            );
        }
    }

    #[test]
    fn readability_class_sanitization_keeps_prefixed_semantic_plural_markers() {
        for kept in [
            "comments",
            "post-comments",
            "article-comments",
            "user-comments-list",
        ] {
            assert!(
                !should_drop_readability_class_token(kept),
                "{kept} should be kept for Readability"
            );
        }
        for dropped in [
            "mycomments",
            "uncommentsbox",
            "overflow-hidden",
            "unrelated",
        ] {
            assert!(
                should_drop_readability_class_token(dropped),
                "{dropped} should be dropped"
            );
        }
    }

    #[test]
    fn main_cleanup_ignores_layout_modifier_sidebar_tokens() {
        for modifier in [
            "with-sidebar",
            "has-sidebar",
            "no-sidebar",
            "without-sidebar",
            "layout-with-sidebar",
            "layout_has_sidebar",
        ] {
            let html = format!(
                r#"<html><body><div id="wrapper" class="reading-layout {modifier}"><article><p>Article body</p></article></div></body></html>"#
            );
            assert!(
                !cleanup_target_for_id(&html, "wrapper"),
                "layout modifier {modifier} should not be a cleanup target"
            );
        }
    }

    #[test]
    fn main_cleanup_protects_layout_wrappers_around_main_content_landmarks() {
        let html = r#"<html><body>
            <div id="sidebar-layout" class="sidebar-layout"><article><p>Real article body</p></article></div>
            <div id="sidebar-main" class="sidebar-layout"><main><p>Real main body</p></main></div>
            <main id="main-sidebar" class="sidebar"><p>Main content with sidebar class</p></main>
            <div id="related-articles" class="related"><article><p>Related card</p></article></div>
            <aside id="aside-sidebar" class="sidebar"><article><p>Sidebar card</p></article></aside>
        </body></html>"#;
        for protected in ["sidebar-layout", "sidebar-main", "main-sidebar"] {
            assert!(
                !cleanup_target_for_id(html, protected),
                "layout wrapper {protected} around main/article content must be kept"
            );
        }
        for removed in ["related-articles", "aside-sidebar"] {
            assert!(
                cleanup_target_for_id(html, removed),
                "boilerplate region {removed} must still be removed"
            );
        }
    }

    #[test]
    fn main_cleanup_still_removes_boilerplate_regions() {
        let cases = [
            (
                "tag-nav",
                r#"<nav id="tag-nav"><a href="/x">Nav link</a></nav>"#,
            ),
            (
                "tag-aside",
                r#"<aside id="tag-aside"><p>Aside text</p></aside>"#,
            ),
            (
                "tag-footer",
                r#"<footer id="tag-footer"><p>Footer text</p></footer>"#,
            ),
            (
                "tag-dialog",
                r#"<dialog id="tag-dialog"><p>Dialog text</p></dialog>"#,
            ),
            (
                "role-nav",
                r#"<div id="role-nav" role="navigation"><a href="/x">Nav link</a></div>"#,
            ),
            (
                "class-sidebar",
                r#"<div id="class-sidebar" class="sidebar"><p>Sidebar text</p></div>"#,
            ),
            (
                "class-sidebar-panel",
                r#"<details id="class-sidebar-panel" class="sidebar-panel"><summary>Sidebar</summary></details>"#,
            ),
            (
                "class-related",
                r#"<div id="class-related" class="related-links"><a href="/x">Related</a></div>"#,
            ),
            (
                "class-cookie",
                r#"<div id="class-cookie" class="cookie-consent">Cookie text</div>"#,
            ),
            (
                "class-advert",
                r#"<div id="class-advert" class="advert-slot">Advert text</div>"#,
            ),
            (
                "main-nav",
                r#"<div id="main-nav"><a href="/x">Nav link</a></div>"#,
            ),
        ];
        let html = format!(
            "<html><body>{}</body></html>",
            cases.iter().map(|(_, h)| *h).collect::<String>()
        );
        for (id, _) in cases {
            assert!(
                cleanup_target_for_id(&html, id),
                "boilerplate region {id} must be removed"
            );
        }
    }
}
