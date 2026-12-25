//! Feature-independent capture policy: render-mode matrix, JS-shell detection,
//! and the usable-Markdown predicate.

use crate::config::RenderMode;
use crate::dom::{self, descendants, element_name, get_attr, text_collect};
use markup5ever_rcdom::{Handle, NodeData};

/// Maximum number of non-whitespace readable body characters still considered "low".
const LOW_READABLE_CHARS: usize = 300;
/// Minimum non-whitespace characters inside `<noscript>` to count as confined content.
const NOSCRIPT_MIN_CHARS: usize = 20;
/// Inline script bytes that indicate script-heavy markup together with low readable text.
const SCRIPT_HEAVY_BYTES: usize = 200;

/// How a run should obtain the page.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum RenderPlan {
    /// Fetch over plain HTTP only; never launch a browser.
    HttpOnly,
    /// Fetch over HTTP first and fall back to a browser when a JS shell is detected.
    Auto,
    /// Go straight to the browser without an HTTP pre-fetch.
    Forced,
}

/// Resolve the effective render plan from the requested mode and build capability.
pub(crate) fn resolve_render_plan(
    mode: RenderMode,
    browser_enabled: bool,
) -> Result<RenderPlan, ()> {
    match (mode, browser_enabled) {
        (RenderMode::Always, false) => Err(()),
        (RenderMode::Always, true) => Ok(RenderPlan::Forced),
        (RenderMode::Never, _) => Ok(RenderPlan::HttpOnly),
        (RenderMode::Auto, true) => Ok(RenderPlan::Auto),
        (RenderMode::Auto, false) => Ok(RenderPlan::HttpOnly),
    }
}

fn is_ignored_text_tag(tag: &str) -> bool {
    matches!(tag, "script" | "style" | "noscript" | "template")
}

fn non_ws_chars(text: &str) -> usize {
    text.chars().filter(|c| !c.is_whitespace()).count()
}

fn readable_text_outside_ignored(node: &Handle, out: &mut String) {
    let mut stack = vec![node.clone()];
    while let Some(current) = stack.pop() {
        match &current.data {
            NodeData::Text { contents } => out.push_str(&contents.borrow()),
            NodeData::Element { .. } => {
                if element_name(&current).is_some_and(|tag| is_ignored_text_tag(&tag))
                    || dom::is_hidden_element(&current)
                {
                    continue;
                }
                let children = current.children.borrow();
                for child in children.iter().rev() {
                    stack.push(child.clone());
                }
            }
            _ => {}
        }
    }
}

fn noscript_text_length(root: &Handle) -> usize {
    let mut total = 0;
    // Iterative traversal with explicit noscript depth.
    let mut frames: Vec<(Handle, usize)> = vec![(root.clone(), 0)];
    while let Some((node, depth)) = frames.pop() {
        match &node.data {
            NodeData::Element { .. } => {
                let is_noscript = element_name(&node).is_some_and(|t| t == "noscript");
                let next_depth = if is_noscript { depth + 1 } else { depth };
                let children = node.children.borrow();
                for child in children.iter().rev() {
                    frames.push((child.clone(), next_depth));
                }
            }
            NodeData::Text { contents } => {
                if depth > 0 {
                    total += non_ws_chars(&contents.borrow());
                }
            }
            _ => {
                let children = node.children.borrow();
                for child in children.iter().rev() {
                    frames.push((child.clone(), depth));
                }
            }
        }
    }
    total
}

fn subtree_is_empty_mount(node: &Handle) -> bool {
    let mut frames = vec![node.clone()];
    let mut text_chars = 0usize;
    while let Some(current) = frames.pop() {
        match &current.data {
            NodeData::Text { contents } => {
                // Allow a short loading placeholder inside an application mount, but not content.
                text_chars += non_ws_chars(&contents.borrow());
                if text_chars > 40 {
                    return false;
                }
            }
            NodeData::Element { .. } => {
                if let Some(tag) = element_name(&current) {
                    if matches!(tag.as_str(), "script" | "style" | "template" | "noscript") {
                        continue;
                    }
                    if dom::is_hidden_element(&current) {
                        continue;
                    }
                    if matches!(
                        tag.as_str(),
                        "img"
                            | "picture"
                            | "svg"
                            | "canvas"
                            | "video"
                            | "audio"
                            | "iframe"
                            | "object"
                            | "embed"
                            | "table"
                            | "ul"
                            | "ol"
                            | "pre"
                            | "article"
                            | "section"
                            | "p"
                            | "h1"
                            | "h2"
                            | "h3"
                            | "h4"
                            | "h5"
                            | "h6"
                            | "a"
                            | "button"
                            | "input"
                            | "form"
                    ) && !std::rc::Rc::ptr_eq(&current, node)
                    {
                        return false;
                    }
                }
                let children = current.children.borrow();
                for child in children.iter() {
                    frames.push(child.clone());
                }
            }
            NodeData::Comment { .. } | NodeData::Doctype { .. } => {}
            _ => {}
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

fn has_empty_mount(root: &Handle) -> bool {
    for element in descendants(root) {
        if let Some(id) = get_attr(&element, "id")
            && is_mount_id(&id)
            && subtree_is_empty_mount(&element)
        {
            return true;
        }
    }
    false
}

fn script_stats(root: &Handle) -> (usize, usize) {
    let mut script_count = 0usize;
    let mut inline_bytes = 0usize;
    for element in descendants(root) {
        if element_name(&element).is_some_and(|tag| tag == "script") {
            script_count += 1;
            inline_bytes += text_collect(&element).len();
        }
    }
    (script_count, inline_bytes)
}

fn visible_element_count(body: &Handle) -> usize {
    let mut count = 0usize;
    let mut stack: Vec<Handle> = body.children.borrow().iter().rev().cloned().collect();
    while let Some(node) = stack.pop() {
        if matches!(node.data, NodeData::Element { .. }) {
            let Some(tag) = element_name(&node) else {
                continue;
            };
            if is_ignored_text_tag(&tag)
                || matches!(tag.as_str(), "html" | "head" | "body")
                || dom::is_hidden_element(&node)
            {
                continue;
            }
            count += 1;
        }
        let children = node.children.borrow();
        for child in children.iter().rev() {
            stack.push(child.clone());
        }
    }
    count
}

/// Detect whether an HTML document looks like a JavaScript shell.
///
/// Requires low readable body text combined with at least one shell marker:
/// script-heavy markup, an empty/root-only application mount, or primary content
/// confined to `<noscript>`. Plain empty pages and image-only pages are not shells.
pub(crate) fn detect_js_shell(html: &str) -> bool {
    let dom = dom::parse_document_html(html);
    let Some(body) = dom::find_first(&dom.document, "body") else {
        return false;
    };
    let mut readable = String::new();
    readable_text_outside_ignored(&body, &mut readable);
    if non_ws_chars(&readable) >= LOW_READABLE_CHARS {
        return false;
    }
    let (script_count, inline_bytes) = script_stats(&dom.document);
    let visible_elements = visible_element_count(&body);
    let script_heavy = script_count >= 2
        || inline_bytes >= SCRIPT_HEAVY_BYTES
        || (script_count >= 1 && visible_elements == 0);
    let noscript_chars = noscript_text_length(&body);
    let noscript_confined =
        noscript_chars >= NOSCRIPT_MIN_CHARS && noscript_chars > non_ws_chars(&readable);
    let mount = has_empty_mount(&body);
    script_heavy || noscript_confined || mount
}

fn strip_images_and_markup(line: &str) -> String {
    let mut out = String::with_capacity(line.len());
    let bytes = line.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        // HTML comments
        if line[i..].starts_with("<!--") {
            if let Some(end) = line[i + 4..].find("-->") {
                i += 4 + end + 3;
                continue;
            }
            break;
        }
        // HTML tags
        if bytes[i] == b'<'
            && let Some(end) = line[i + 1..].find('>')
        {
            i += 1 + end + 1;
            continue;
        }
        // Markdown images: ![alt](target) or ![alt][ref]
        if line[i..].starts_with("![")
            && let Some(close) = find_matching_delimiter(&line[i + 1..], '[', ']')
        {
            let after = i + 1 + close + 1;
            if line[after..].starts_with('(') {
                if let Some(end) = find_matching_delimiter(&line[after..], '(', ')') {
                    i = after + end + 1;
                    continue;
                }
            } else if line[after..].starts_with('[')
                && let Some(end) = find_matching_delimiter(&line[after..], '[', ']')
            {
                i = after + end + 1;
                continue;
            }
        }
        // Markdown links: keep only recursively processed visible label text,
        // never the destination URL or reference label.
        if bytes[i] == b'['
            && let Some(close) = find_matching_delimiter(&line[i..], '[', ']')
        {
            let after = i + close + 1;
            let link_end = if line[after..].starts_with('(') {
                find_matching_delimiter(&line[after..], '(', ')').map(|end| after + end + 1)
            } else if line[after..].starts_with('[') {
                find_matching_delimiter(&line[after..], '[', ']').map(|end| after + end + 1)
            } else {
                None
            };
            if let Some(link_end) = link_end {
                let label = &line[i + 1..i + close];
                out.push_str(&strip_images_and_markup(label));
                i = link_end;
                continue;
            }
        }
        let ch = line[i..].chars().next().unwrap_or('\0');
        out.push(ch);
        i += ch.len_utf8();
    }
    out
}

fn find_matching_delimiter(s: &str, open: char, close: char) -> Option<usize> {
    // s starts with `open`; find its matching `close`, honoring nesting and escapes.
    if !s.starts_with(open) {
        return None;
    }
    let mut depth = 0usize;
    let mut escaped = false;
    for (idx, ch) in s.char_indices() {
        if escaped {
            escaped = false;
            continue;
        }
        if ch == '\\' {
            escaped = true;
        } else if ch == open {
            depth += 1;
        } else if ch == close {
            depth = depth.saturating_sub(1);
            if depth == 0 {
                return Some(idx);
            }
        }
    }
    None
}

fn has_meaningful_text(text: &str) -> bool {
    strip_images_and_markup(text)
        .chars()
        .any(|c| c.is_alphanumeric())
}

fn trimmed_start(line: &str) -> &str {
    line.trim_start_matches([' ', '\t'])
}

fn is_blank(line: &str) -> bool {
    line.trim().is_empty()
}

fn is_horizontal_rule(line: &str) -> bool {
    let trimmed: String = line.chars().filter(|c| !matches!(c, ' ' | '\t')).collect();
    if trimmed.len() < 3 {
        return false;
    }
    let Some(first) = trimmed.chars().next() else {
        return false;
    };
    matches!(first, '*' | '-' | '_') && trimmed.chars().all(|c| c == first)
}

fn heading_text(line: &str) -> Option<&str> {
    let t = trimmed_start(line);
    let hashes = t.bytes().take_while(|b| *b == b'#').count();
    if !(1..=6).contains(&hashes) {
        return None;
    }
    let rest = &t[hashes..];
    if rest.is_empty() {
        return Some("");
    }
    if rest.starts_with(' ') || rest.starts_with('\t') {
        return Some(rest.trim());
    }
    None
}

fn list_item_text(line: &str) -> Option<&str> {
    let t = trimmed_start(line);
    if let Some(rest) = t.strip_prefix(['-', '*', '+'])
        && (rest.starts_with(' ') || rest.starts_with('\t'))
    {
        return Some(rest.trim_start());
    }
    let digits = t.bytes().take_while(|b| b.is_ascii_digit()).count();
    if digits > 0 {
        let rest = &t[digits..];
        if let Some(after) = rest.strip_prefix('.').or_else(|| rest.strip_prefix(')'))
            && (after.starts_with(' ') || after.starts_with('\t'))
        {
            return Some(after.trim_start());
        }
    }
    None
}

fn is_table_delimiter(line: &str) -> bool {
    let t = line.trim();
    if !t.contains('-') {
        return false;
    }
    let cells: Vec<&str> = t.trim_matches('|').split('|').map(str::trim).collect();
    !cells.is_empty()
        && cells.iter().all(|cell| {
            let c = cell.trim_matches(':');
            !c.is_empty() && c.chars().all(|ch| ch == '-')
        })
}

fn is_table_row_candidate(line: &str) -> bool {
    line.contains('|')
}

fn table_has_data(line: &str) -> bool {
    line.trim_matches('|').split('|').any(has_meaningful_text)
}

fn is_fence(line: &str) -> Option<char> {
    let t = trimmed_start(line);
    let ch = t.chars().next()?;
    if ch != '`' && ch != '~' {
        return None;
    }
    if t.chars().take_while(|c| *c == ch).count() >= 3 {
        Some(ch)
    } else {
        None
    }
}

fn starts_new_block(line: &str) -> bool {
    is_blank(line)
        || is_horizontal_rule(line)
        || heading_text(line).is_some()
        || list_item_text(line).is_some()
        || trimmed_start(line).starts_with('>')
        || is_fence(line).is_some()
}

/// Whether converted Markdown contains at least one meaningful content block.
///
/// Whitespace, horizontal rules, images alone (even with alt text), and boilerplate
/// markup do not count. Content images are not considered.
pub(crate) fn has_usable_markdown(markdown: &str) -> bool {
    let lines: Vec<&str> = markdown.lines().collect();
    let mut i = 0;
    while i < lines.len() {
        let line = lines[i];
        if is_blank(line) || is_horizontal_rule(line) {
            i += 1;
            continue;
        }
        if let Some(fence_char) = is_fence(line) {
            let opening_len = trimmed_start(line)
                .chars()
                .take_while(|c| *c == fence_char)
                .count();
            i += 1;
            let mut found = false;
            while i < lines.len() {
                let candidate = lines[i];
                let t = trimmed_start(candidate);
                if t.starts_with(fence_char)
                    && t.chars().take_while(|c| *c == fence_char).count() >= opening_len
                    && t.chars()
                        .skip_while(|c| *c == fence_char)
                        .all(|c| c == ' ' || c == '\t')
                {
                    i += 1;
                    break;
                }
                if !candidate.trim().is_empty() {
                    found = true;
                }
                i += 1;
            }
            if found {
                return true;
            }
            continue;
        }
        if let Some(text) = heading_text(line) {
            if has_meaningful_text(text) {
                return true;
            }
            i += 1;
            continue;
        }
        if is_table_row_candidate(line) && i + 1 < lines.len() && is_table_delimiter(lines[i + 1]) {
            if table_has_data(line) {
                return true;
            }
            i += 2;
            while i < lines.len() && !is_blank(lines[i]) && is_table_row_candidate(lines[i]) {
                if table_has_data(lines[i]) {
                    return true;
                }
                i += 1;
            }
            continue;
        }
        if trimmed_start(line).starts_with('>') {
            let mut text = String::new();
            while i < lines.len() && trimmed_start(lines[i]).starts_with('>') {
                let rest = trimmed_start(lines[i]).trim_start_matches('>');
                let rest = rest.strip_prefix(' ').unwrap_or(rest);
                text.push_str(rest);
                text.push(' ');
                i += 1;
            }
            if has_meaningful_text(&text) {
                return true;
            }
            continue;
        }
        if let Some(item) = list_item_text(line) {
            if has_meaningful_text(item) {
                return true;
            }
            // Gather continuation lines of this list item.
            i += 1;
            let mut text = item.to_string();
            while i < lines.len() && !starts_new_block(lines[i]) {
                text.push(' ');
                text.push_str(lines[i]);
                i += 1;
            }
            if has_meaningful_text(&text) {
                return true;
            }
            continue;
        }
        // Paragraph: collect until blank or a new structural block.
        let mut text = String::new();
        while i < lines.len() && !starts_new_block(lines[i]) {
            if text.is_empty() {
                text.push_str(lines[i]);
            } else {
                text.push(' ');
                text.push_str(lines[i]);
            }
            i += 1;
        }
        if has_meaningful_text(&text) {
            return true;
        }
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn render_plan_matrix() {
        use RenderMode::*;
        assert_eq!(resolve_render_plan(Auto, true), Ok(RenderPlan::Auto));
        assert_eq!(resolve_render_plan(Always, true), Ok(RenderPlan::Forced));
        assert_eq!(resolve_render_plan(Never, true), Ok(RenderPlan::HttpOnly));
        assert_eq!(resolve_render_plan(Auto, false), Ok(RenderPlan::HttpOnly));
        assert_eq!(resolve_render_plan(Always, false), Err(()));
        assert_eq!(resolve_render_plan(Never, false), Ok(RenderPlan::HttpOnly));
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
}
