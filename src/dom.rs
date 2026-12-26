//! Shared `dom_query` helpers: browser-like parsing, CSS selection, and inline visibility.

use dom_query::{Document, NodeRef, Selection};
use html5ever::tendril::TendrilSink;
use html5ever::tree_builder::TreeBuilderOpts;
use html5ever::{ParseOpts, parse_document};

/// Parse an HTML document as a scripting browser does. `Document::from` parses with
/// scripting disabled, which turns `<noscript>` fallback markup into real elements (and
/// can move head `<noscript>` content into the body); here it stays raw text.
pub(crate) fn parse_html(html: &str) -> Document {
    let opts = ParseOpts {
        tree_builder: TreeBuilderOpts {
            scripting_enabled: true,
            ..TreeBuilderOpts::default()
        },
        ..ParseOpts::default()
    };
    parse_document(Document::default(), opts).one(html)
}

/// Descendant elements of `root` matching a CSS selector, in document order.
///
/// Callers pass constant selectors only; `Selection::select` panics on invalid CSS,
/// which the unit tests exercising every call site would catch.
pub(crate) fn select<'a>(root: NodeRef<'a>, css: &str) -> Vec<NodeRef<'a>> {
    Selection::from(root).select(css).nodes().to_vec()
}

/// `script`, `style`, `noscript` and `template`: elements whose text never renders.
pub(crate) fn is_non_content(node: &NodeRef<'_>) -> bool {
    ["script", "style", "noscript", "template"]
        .iter()
        .any(|tag| node.has_name(tag))
}

fn strip_css_priority(value: &str) -> &str {
    let trimmed = value.trim();
    if let Some(bang) = trimmed.rfind('!')
        && trimmed[bang + 1..].trim().eq_ignore_ascii_case("important")
    {
        return trimmed[..bang].trim_end();
    }
    trimmed
}

/// Whether an inline `style` attribute declares `display: none` or `visibility: hidden`.
fn style_declares_hidden(style: &str) -> bool {
    for declaration in style.split(';') {
        let Some((prop, value)) = declaration.split_once(':') else {
            continue;
        };
        let prop = prop.trim().to_ascii_lowercase();
        let value = strip_css_priority(value).to_ascii_lowercase();
        let first_token = value.split_whitespace().next().unwrap_or("");
        if prop == "display" && first_token == "none" {
            return true;
        }
        if prop == "visibility" && first_token == "hidden" {
            return true;
        }
    }
    false
}

/// Whether an element never renders: non-content or hidden.
pub(crate) fn is_unrendered(node: &NodeRef<'_>) -> bool {
    is_non_content(node) || is_hidden(node)
}

/// Whether an element is hidden by the `hidden` attribute or inline CSS.
pub(crate) fn is_hidden(node: &NodeRef<'_>) -> bool {
    node.has_attr("hidden")
        || node
            .attr("style")
            .is_some_and(|style| style_declares_hidden(&style))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn style_hidden_detection_cases() {
        assert!(style_declares_hidden("display: none"));
        assert!(style_declares_hidden(
            "color:red; DISPLAY : NONE !important"
        ));
        assert!(style_declares_hidden("display:none!important"));
        assert!(style_declares_hidden("visibility:hidden!important"));
        assert!(style_declares_hidden("color:red; DISPLAY:NONE ! important"));
        assert!(style_declares_hidden("visibility:hidden"));
        assert!(!style_declares_hidden(
            "display: block; visibility: visible"
        ));
        assert!(!style_declares_hidden("display: inline"));
        assert!(!style_declares_hidden("display:block!important"));
        assert!(!style_declares_hidden("visibility:visible!important"));
        assert!(!style_declares_hidden(""));
        assert!(!style_declares_hidden("aria-hidden: true"));
    }
}
