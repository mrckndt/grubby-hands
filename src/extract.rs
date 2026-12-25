//! Readability-style extraction, full-body cleanup, extraction fallback, and metadata discovery.

use dom_smoothie::{Article, Config, Metadata, Readability};
use markup5ever_rcdom::Handle;
use url::Url;

use crate::dom::{self, descendants, detach, get_attr, is_element, serialize_children, set_attr};
use crate::error::{Warning, WarningCode};
use crate::markdown;
use crate::policy;

/// Which extraction pipeline produced the cleaned content.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ExtractionMode {
    Main,
    Full,
    FallbackFull,
}

impl ExtractionMode {
    pub(crate) fn as_str(self) -> &'static str {
        match self {
            Self::Main => "main",
            Self::Full => "full",
            Self::FallbackFull => "fallback_full",
        }
    }
}

/// Discovered page metadata.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct PageMetadata {
    pub title: Option<String>,
    pub byline: Option<String>,
    pub site_name: Option<String>,
    pub published_at: Option<String>,
}

/// Result of extraction: cleaned HTML ready for image normalization plus metadata.
#[derive(Debug, Clone)]
pub(crate) struct ExtractedContent {
    pub mode: ExtractionMode,
    pub cleaned_html: String,
    pub base_url: Url,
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

fn metadata_from_article(article: &Article) -> PageMetadata {
    PageMetadata {
        title: non_empty(&article.title),
        byline: non_empty_opt(article.byline.clone()),
        site_name: non_empty_opt(article.site_name.clone()),
        published_at: non_empty_opt(article.published_time.clone()),
    }
}

/// Lightweight metadata discovery used if Readability cannot process the document.
fn fallback_metadata(html: &str) -> PageMetadata {
    let dom = dom::parse_document_html(html);
    let mut title = None;
    let mut og_title = None;
    let mut byline = None;
    let mut site_name = None;
    let mut published_at = None;
    let mut stack = vec![dom.document.clone()];
    while let Some(node) = stack.pop() {
        if let Some(tag) = dom::element_name(&node) {
            match tag.as_str() {
                "title" if title.is_none() => {
                    title = non_empty(&dom::text_collect(&node));
                }
                "meta" => {
                    let key = get_attr(&node, "property")
                        .or_else(|| get_attr(&node, "name"))
                        .unwrap_or_default()
                        .trim()
                        .to_ascii_lowercase();
                    let content = get_attr(&node, "content").unwrap_or_default();
                    match key.as_str() {
                        "og:title" | "twitter:title" if og_title.is_none() => {
                            og_title = non_empty(&content);
                        }
                        "author" | "article:author" if byline.is_none() => {
                            byline = non_empty(&content);
                        }
                        "og:site_name" | "application-name" if site_name.is_none() => {
                            site_name = non_empty(&content);
                        }
                        "article:published_time"
                        | "date"
                        | "datepublished"
                        | "pubdate"
                        | "publishdate"
                            if published_at.is_none() =>
                        {
                            published_at = non_empty(&content);
                        }
                        _ => {}
                    }
                }
                _ => {}
            }
        }
        let children = node.children.borrow();
        for child in children.iter().rev() {
            stack.push(child.clone());
        }
    }
    PageMetadata {
        title: og_title.or(title),
        byline,
        site_name,
        published_at,
    }
}

fn metadata_only(html: &str, final_url: &Url) -> PageMetadata {
    match Readability::new(html, Some(final_url.as_str()), None) {
        Ok(readability) => {
            let json_ld = readability.parse_json_ld();
            let meta = readability.get_article_metadata(json_ld);
            metadata_from_meta(meta)
        }
        Err(_) => fallback_metadata(html),
    }
}

/// Resolve the document base URL from the first `<base href>` (resolved against the
/// final URL). As in browsers only the first `<base>` with an `href` counts; when it is
/// empty, unparseable, or not HTTP(S), the final URL is the base.
fn document_base_url(html: &str, final_url: &Url) -> Url {
    let dom = dom::parse_document_html(html);
    let first_href = descendants(&dom.document)
        .into_iter()
        .filter(|node| is_element(node, "base"))
        .find_map(|node| get_attr(&node, "href"));
    first_href
        .map(|href| href.trim().to_string())
        .filter(|href| !href.is_empty())
        .and_then(|href| final_url.join(&href).ok())
        .filter(|base| matches!(base.scheme(), "http" | "https"))
        .unwrap_or_else(|| final_url.clone())
}

fn is_heading_tag(tag: &str) -> bool {
    matches!(tag, "h1" | "h2" | "h3" | "h4" | "h5" | "h6")
}

fn is_non_content_tag(tag: &str) -> bool {
    matches!(tag, "script" | "style" | "noscript" | "template")
}

fn is_full_cleanup_target(node: &Handle) -> bool {
    let Some(tag) = dom::element_name(node) else {
        return false;
    };
    if is_non_content_tag(&tag) {
        return true;
    }
    dom::is_hidden_element(node)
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

fn contains_main_landmark(node: &Handle) -> bool {
    dom::find_first(node, "main").is_some()
}

fn contains_descendant_article(node: &Handle) -> bool {
    descendants(node)
        .iter()
        .any(|descendant| is_element(descendant, "article"))
}

fn is_main_cleanup_target(node: &Handle) -> bool {
    let Some(tag) = dom::element_name(node) else {
        return false;
    };
    if is_non_content_tag(&tag) || matches!(tag.as_str(), "nav" | "aside" | "footer" | "dialog") {
        return true;
    }
    if is_heading_tag(&tag) {
        return false;
    }
    if let Some(role) = get_attr(node, "role")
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
    let class_tokens: Vec<String> = get_attr(node, "class")
        .map(|class| {
            class
                .split_whitespace()
                .map(|token| token.to_ascii_lowercase())
                .collect()
        })
        .unwrap_or_default();
    let id = get_attr(node, "id").map(|id| id.trim().to_ascii_lowercase());
    let matched = matched_boilerplate_markers(&class_tokens, id.as_deref());
    if matched.is_empty() {
        return false;
    }
    if contains_main_landmark(node) {
        return false;
    }
    if contains_descendant_article(node) && matched.iter().all(|marker| *marker == "sidebar") {
        return false;
    }
    true
}

fn is_empty_anchor(node: &Handle) -> bool {
    is_element(node, "a")
        && descendants(node).is_empty()
        && dom::text_collect(node).trim().is_empty()
}

/// Whether `href` points at a fragment of the captured page itself.
fn is_same_page_fragment(href: &str, base_url: &Url, page_url: &Url) -> bool {
    let trimmed = href.trim();
    if trimmed.starts_with('#') {
        return true;
    }
    let Ok(mut resolved) = base_url.join(trimmed) else {
        return false;
    };
    if resolved.fragment().is_none() {
        return false;
    }
    resolved.set_fragment(None);
    let mut page = page_url.clone();
    page.set_fragment(None);
    resolved == page
}

fn is_same_page_anchor(node: &Handle, base_url: &Url, page_url: &Url) -> bool {
    is_element(node, "a")
        && get_attr(node, "href")
            .is_some_and(|href| is_same_page_fragment(&href, base_url, page_url))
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
fn is_decorative_fragment_anchor(node: &Handle, base_url: &Url, page_url: &Url) -> bool {
    is_same_page_anchor(node, base_url, page_url)
        && dom::text_collect(node).chars().all(is_permalink_glyph)
        && !descendants(node)
            .iter()
            .any(|child| is_element(child, "img"))
}

fn is_ignorable_child(node: &Handle) -> bool {
    match &node.data {
        markup5ever_rcdom::NodeData::Text { contents } => contents.borrow().trim().is_empty(),
        markup5ever_rcdom::NodeData::Comment { .. } => true,
        _ => false,
    }
}

fn heading_elements(root: &Handle) -> Vec<Handle> {
    descendants(root)
        .into_iter()
        .filter(|node| dom::element_name(node).is_some_and(|tag| is_heading_tag(&tag)))
        .collect()
}

/// Headings whose only content is a link to their own fragment, such as
/// `<h2><a href="#sign-in">Sign in</a></h2>`, become plain heading text.
fn unwrap_heading_self_links(root: &Handle, base_url: &Url, page_url: &Url) {
    for heading in heading_elements(root) {
        let content: Vec<Handle> = heading
            .children
            .borrow()
            .iter()
            .filter(|child| !is_ignorable_child(child))
            .cloned()
            .collect();
        if let [only] = content.as_slice()
            && is_same_page_anchor(only, base_url, page_url)
        {
            dom::unwrap(only);
        }
    }
}

fn normalize_heading_buttons(root: &Handle) {
    for heading in heading_elements(root) {
        let buttons: Vec<Handle> = descendants(&heading)
            .into_iter()
            .filter(|node| is_element(node, "button"))
            .collect();
        for button in buttons {
            dom::unwrap(&button);
        }
    }
}

fn resolve_anchors(root: &Handle, base_url: &Url) {
    for element in descendants(root) {
        if (is_element(&element, "a") || is_element(&element, "area"))
            && let Some(href) = get_attr(&element, "href")
        {
            let trimmed = href.trim();
            if trimmed.is_empty() {
                continue;
            }
            if let Ok(joined) = base_url.join(trimmed) {
                set_attr(&element, "href", joined.as_str());
            }
        }
    }
}

/// Negative class/id substrings used by Readability's class-weight heuristic.
/// Duplicated narrowly to neutralize CSS utility tokens before parsing.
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
/// such as Tailwind's `overflow-hidden` containing `hidden` or `unrelated`
/// containing `related`.
fn should_drop_readability_class_token(token: &str) -> bool {
    let lower = token.to_ascii_lowercase();
    if !token_has_readability_negative_marker(&lower) {
        return false;
    }
    if token_is_css_utility(&lower) {
        return true;
    }
    let mut saw_marker = false;
    for marker in READABILITY_NEGATIVE_MARKERS {
        let mut offset = 0;
        while let Some(found) = lower[offset..].find(marker) {
            saw_marker = true;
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
    saw_marker
}

fn sanitize_readability_classes(root: &Handle) {
    for element in descendants(root) {
        let Some(class) = get_attr(&element, "class") else {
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
            dom::remove_attr(&element, "class");
        } else {
            set_attr(&element, "class", &kept.join(" "));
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

fn class_language_hint(node: &Handle) -> Option<String> {
    let class = get_attr(node, "class")?;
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

fn data_language_hint(node: &Handle) -> Option<String> {
    for name in ["data-lang", "data-language"] {
        if let Some(value) = get_attr(node, name) {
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

fn class_attr_language_hint(class_attr: &str) -> Option<String> {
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
        for prefix in [
            "mw-highlight-lang-",
            "highlight-lang-",
            "language-",
            "lang-",
            "highlight-",
        ] {
            if let Some(rest) = lower.strip_prefix(prefix) {
                let rest = if prefix == "highlight-" {
                    rest.strip_prefix("source-").unwrap_or(rest)
                } else {
                    rest
                };
                if let Some(lang) = valid_language_hint(rest) {
                    return Some(lang);
                }
            }
        }
    }
    None
}

/// How many ancestors of a `pre` are searched for highlighter class hints.
const LANGUAGE_HINT_ANCESTOR_LEVELS: usize = 2;

fn detect_language_hint(pre: &Handle) -> Option<String> {
    if let Some(lang) = data_language_hint(pre) {
        return Some(lang);
    }
    if let Some(class) = get_attr(pre, "class")
        && let Some(lang) = class_attr_language_hint(&class)
    {
        return Some(lang);
    }
    for child in pre.children.borrow().iter() {
        if is_element(child, "code") {
            if let Some(lang) = data_language_hint(child) {
                return Some(lang);
            }
            if let Some(class) = get_attr(child, "class")
                && let Some(lang) = class_attr_language_hint(&class)
            {
                return Some(lang);
            }
        }
    }
    // Wrappers carry highlighter classes (`highlight-python3 > highlight > pre`), but
    // `data-lang` far up the tree is usually an i18n marker, so data attributes are only
    // read from the direct parent and classes from at most two ancestor levels.
    let mut ancestor = dom::parent_of(pre);
    for level in 0..LANGUAGE_HINT_ANCESTOR_LEVELS {
        let Some(node) = ancestor else {
            break;
        };
        if is_element(&node, "body") || is_element(&node, "html") {
            break;
        }
        if level == 0
            && let Some(lang) = data_language_hint(&node)
        {
            return Some(lang);
        }
        if let Some(class) = get_attr(&node, "class")
            && let Some(lang) = class_attr_language_hint(&class)
        {
            return Some(lang);
        }
        ancestor = dom::parent_of(&node);
    }
    None
}

fn annotate_code_languages(root: &Handle) {
    let pres: Vec<Handle> = descendants(root)
        .into_iter()
        .filter(|node| is_element(node, "pre"))
        .collect();
    for pre in pres {
        if class_language_hint(&pre).is_some() {
            continue;
        }
        let code_has_language = pre
            .children
            .borrow()
            .iter()
            .any(|child| is_element(child, "code") && class_language_hint(child).is_some());
        if code_has_language {
            continue;
        }
        let Some(lang) = detect_language_hint(&pre) else {
            continue;
        };
        let class = match get_attr(&pre, "class") {
            Some(existing) if !existing.trim().is_empty() => {
                format!("{} language-{lang}", existing.trim())
            }
            _ => format!("language-{lang}"),
        };
        set_attr(&pre, "class", &class);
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

fn restore_code_placeholders(root: &Handle) {
    let pres: Vec<Handle> = descendants(root)
        .into_iter()
        .filter(|node| is_element(node, "pre"))
        .collect();
    for pre in pres {
        let vars: Vec<Handle> = descendants(&pre)
            .into_iter()
            .filter(|node| is_element(node, "var"))
            .collect();
        for var in vars {
            let text = dom::text_collect(&var);
            if !is_placeholder_var_text(&text) {
                continue;
            }
            let replacement = format!("<{}>", text.trim());
            let _ = dom::replace_with_text(&var, &replacement);
        }
    }
}

fn table_row_cells(row: &Handle) -> Vec<Handle> {
    row.children
        .borrow()
        .iter()
        .filter(|child| is_element(child, "td") || is_element(child, "th"))
        .cloned()
        .collect()
}

fn table_rows(table: &Handle) -> Vec<(Handle, bool)> {
    let mut rows = Vec::new();
    for child in table.children.borrow().iter() {
        if is_element(child, "tr") {
            rows.push((child.clone(), false));
        } else if is_element(child, "thead") {
            for row in child.children.borrow().iter() {
                if is_element(row, "tr") {
                    rows.push((row.clone(), true));
                }
            }
        } else if is_element(child, "tbody") || is_element(child, "tfoot") {
            for row in child.children.borrow().iter() {
                if is_element(row, "tr") {
                    rows.push((row.clone(), false));
                }
            }
        }
    }
    rows
}

fn normalize_tables(root: &Handle) {
    let tables: Vec<Handle> = descendants(root)
        .into_iter()
        .filter(|node| is_element(node, "table"))
        .collect();
    for table in tables {
        let has_thead = table
            .children
            .borrow()
            .iter()
            .any(|child| is_element(child, "thead"));
        let rows = table_rows(&table);
        if rows.is_empty() {
            continue;
        }
        let preserve_first_header = if has_thead {
            false
        } else {
            let first_cells = table_row_cells(&rows[0].0);
            !first_cells.is_empty() && first_cells.iter().all(|cell| is_element(cell, "th"))
        };
        for (idx, (row, in_thead)) in rows.iter().enumerate() {
            for cell in table_row_cells(row) {
                if *in_thead {
                    if is_element(&cell, "td") {
                        let _ = dom::rename_element(&cell, "th");
                    }
                } else if !(idx == 0 && preserve_first_header) && is_element(&cell, "th") {
                    let _ = dom::rename_element(&cell, "td");
                }
            }
        }
        if !has_thead && !preserve_first_header {
            let columns = rows
                .iter()
                .map(|(row, _)| table_row_cells(row).len())
                .max()
                .unwrap_or(0);
            if columns == 0 {
                continue;
            }
            let thead = dom::create_element("thead");
            let header_row = dom::create_element("tr");
            for _ in 0..columns {
                let cell = dom::create_element("th");
                dom::append_child(&header_row, cell);
            }
            dom::append_child(&thead, header_row);
            let insert_at = table
                .children
                .borrow()
                .iter()
                .enumerate()
                .filter(|(_, child)| is_element(child, "caption") || is_element(child, "colgroup"))
                .map(|(idx, _)| idx + 1)
                .max()
                .unwrap_or(0);
            dom::insert_child(&table, insert_at, thead);
        }
    }
}

fn clean_body(
    body: &Handle,
    base_url: &Url,
    page_url: &Url,
    should_remove: impl Fn(&Handle) -> bool,
) {
    let targets: Vec<Handle> = descendants(body)
        .into_iter()
        .filter(|node| {
            should_remove(node)
                || is_empty_anchor(node)
                || is_decorative_fragment_anchor(node, base_url, page_url)
        })
        .collect();
    for target in targets {
        detach(&target);
    }
    normalize_heading_buttons(body);
    unwrap_heading_self_links(body, base_url, page_url);
    annotate_code_languages(body);
    resolve_anchors(body, base_url);
}

/// Remove UI boilerplate from the original document body while keeping the head
/// (title/meta/base) intact for Readability metadata and base-URL handling.
fn preclean_main_document(html: &str, base_url: &Url, page_url: &Url) -> String {
    let dom = dom::parse_document_html(html);
    let body = dom::body_handle(&dom);
    clean_body(&body, base_url, page_url, is_main_cleanup_target);
    sanitize_readability_classes(&body);
    serialize_children(&dom.document)
}

fn clean_html(html: &str, base_url: &Url, page_url: &Url, full: bool) -> String {
    let dom = if full {
        dom::parse_document_html(html)
    } else {
        dom::parse_fragment_html(html)
    };
    let body = dom::body_handle(&dom);
    clean_body(&body, base_url, page_url, |node| {
        if full {
            is_full_cleanup_target(node)
        } else {
            is_main_cleanup_target(node)
        }
    });
    restore_code_placeholders(&body);
    normalize_tables(&body);
    serialize_children(&body)
}

/// Main-content text below this many non-whitespace characters counts as "too little"
/// when the whole body holds much more (see [`FALLBACK_FULL_TEXT_RATIO`]).
const MIN_MAIN_TEXT_CHARS: usize = 200;

/// The whole body must hold at least this many times the main-content text before a
/// too-short main extraction is replaced by whole-body conversion.
const FALLBACK_FULL_TEXT_RATIO: usize = 5;

/// Visible text size of cleaned HTML, counted in non-whitespace characters.
fn text_chars(cleaned_html: &str) -> usize {
    let dom = dom::parse_fragment_html(cleaned_html);
    dom::text_collect(&dom::body_handle(&dom))
        .chars()
        .filter(|ch| !ch.is_whitespace())
        .count()
}

fn extraction_fallback_warning() -> Warning {
    Warning::new(
        WarningCode::ExtractionFallback,
        "readability extraction failed or yielded too little usable content; converted the whole body",
    )
}

fn full_body_extraction(
    html: &str,
    base_url: &Url,
    page_url: &Url,
    metadata: PageMetadata,
    mode: ExtractionMode,
) -> ExtractedContent {
    let cleaned_html = clean_html(html, base_url, page_url, true);
    let markdown = markdown::html_to_markdown(&cleaned_html);
    let usable = policy::has_usable_markdown(&markdown);
    let warnings = match mode {
        ExtractionMode::FallbackFull => vec![extraction_fallback_warning()],
        ExtractionMode::Main | ExtractionMode::Full => Vec::new(),
    };
    ExtractedContent {
        mode,
        cleaned_html,
        base_url: base_url.clone(),
        metadata,
        warnings,
        usable,
    }
}

/// Extract main content (or whole body) from decoded HTML.
pub(crate) fn extract_content(html: &str, final_url: &Url, full: bool) -> ExtractedContent {
    let base_url = document_base_url(html, final_url);

    if full {
        return full_body_extraction(
            html,
            &base_url,
            final_url,
            metadata_only(html, final_url),
            ExtractionMode::Full,
        );
    }

    let readability_config = Config {
        keep_classes: true,
        ..Config::default()
    };
    let precleaned = preclean_main_document(html, &base_url, final_url);
    let readability = Readability::new(
        precleaned.as_str(),
        Some(final_url.as_str()),
        Some(readability_config),
    );
    let main_attempt: Option<(PageMetadata, String)> = match readability {
        Ok(mut readability) => match readability.parse() {
            Ok(article) => {
                let metadata = metadata_from_article(&article);
                let content = article.content.to_string();
                let cleaned = clean_html(&content, &base_url, final_url, false);
                Some((metadata, cleaned))
            }
            Err(_) => None,
        },
        Err(_) => None,
    };

    let Some((metadata, cleaned)) = main_attempt else {
        return full_body_extraction(
            html,
            &base_url,
            final_url,
            metadata_only(html, final_url),
            ExtractionMode::FallbackFull,
        );
    };
    let markdown = markdown::html_to_markdown(&cleaned);
    if !policy::has_usable_markdown(&markdown) {
        return full_body_extraction(
            html,
            &base_url,
            final_url,
            metadata,
            ExtractionMode::FallbackFull,
        );
    }
    let main_chars = text_chars(&cleaned);
    if main_chars < MIN_MAIN_TEXT_CHARS {
        let fallback = full_body_extraction(
            html,
            &base_url,
            final_url,
            metadata.clone(),
            ExtractionMode::FallbackFull,
        );
        if fallback.usable
            && text_chars(&fallback.cleaned_html) >= main_chars.max(1) * FALLBACK_FULL_TEXT_RATIO
        {
            return fallback;
        }
    }
    ExtractedContent {
        mode: ExtractionMode::Main,
        cleaned_html: cleaned,
        base_url,
        metadata,
        warnings: Vec::new(),
        usable: true,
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
        let cleaned = &result.cleaned_html;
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
        assert_eq!(result.base_url.as_str(), "https://example.com/base/");
        assert!(
            result
                .cleaned_html
                .contains("https://example.com/base/sub/page.html"),
            "{}",
            result.cleaned_html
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
        let md = markdown::html_to_markdown(&result.cleaned_html);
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
                .cleaned_html
                .contains("Short note that readability discards as boilerplate")
        );
        assert!(!result.cleaned_html.contains("Hidden boilerplate"));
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
        let dom = dom::parse_document_html(html);
        let node = descendants(&dom.document)
            .into_iter()
            .find(|node| get_attr(node, "id").as_deref() == Some(id))
            .unwrap_or_else(|| panic!("missing element with id {id}"));
        is_main_cleanup_target(&node)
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

    #[test]
    fn style_hidden_detection_cases() {
        assert!(dom::style_declares_hidden("display: none"));
        assert!(dom::style_declares_hidden(
            "color:red; DISPLAY : NONE !important"
        ));
        assert!(dom::style_declares_hidden("display:none!important"));
        assert!(dom::style_declares_hidden("visibility:hidden!important"));
        assert!(dom::style_declares_hidden(
            "color:red; DISPLAY:NONE ! important"
        ));
        assert!(dom::style_declares_hidden("visibility:hidden"));
        assert!(!dom::style_declares_hidden(
            "display: block; visibility: visible"
        ));
        assert!(!dom::style_declares_hidden("display: inline"));
        assert!(!dom::style_declares_hidden("display:block!important"));
        assert!(!dom::style_declares_hidden("visibility:visible!important"));
        assert!(!dom::style_declares_hidden(""));
        assert!(!dom::style_declares_hidden("aria-hidden: true"));
    }
}
