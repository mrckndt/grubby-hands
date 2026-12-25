//! HTML-to-Markdown conversion and safe YAML frontmatter rendering.

/// Convert an HTML fragment to Markdown using htmd's GFM defaults, including
/// bare `<pre>` code blocks without an inner `<code>` element.
pub(crate) fn html_to_markdown(html: &str) -> String {
    let options = htmd::options::Options {
        bare_pre_as_code_block: true,
        ..htmd::options::Options::default()
    };
    let converter = htmd::HtmlToMarkdown::builder().options(options).build();
    match converter.convert(html) {
        Ok(markdown) => markdown.trim().to_string(),
        Err(_) => String::new(),
    }
}

/// Frontmatter fields for `index.md`. Every value is a string.
#[derive(Debug, Clone)]
pub(crate) struct Frontmatter<'a> {
    pub title: Option<&'a str>,
    pub source_url: &'a str,
    pub final_url: &'a str,
    pub fetched_at: &'a str,
    pub fetch_mode: &'a str,
}

/// Characters YAML 1.2 does not allow unescaped (DEL, C1 controls) or treats as line
/// breaks (U+2028, U+2029); JSON escaping leaves them raw, so they get `\uXXXX`.
fn needs_yaml_escape(ch: char) -> bool {
    matches!(ch, '\u{7F}'..='\u{9F}' | '\u{2028}' | '\u{2029}')
}

/// Quote a scalar as a YAML double-quoted string (JSON-compatible escaping).
pub(crate) fn yaml_quoted(value: &str) -> String {
    let json = serde_json::to_string(value).unwrap_or_else(|_| "\"\"".to_string());
    if !json.chars().any(needs_yaml_escape) {
        return json;
    }
    let mut out = String::with_capacity(json.len() + 16);
    for ch in json.chars() {
        if needs_yaml_escape(ch) {
            out.push_str(&format!("\\u{:04X}", u32::from(ch)));
        } else {
            out.push(ch);
        }
    }
    out
}

fn push_yaml_field(out: &mut String, key: &str, value: &str) {
    out.push_str(key);
    out.push_str(": ");
    out.push_str(&yaml_quoted(value));
    out.push('\n');
}

/// Render `index.md`: YAML frontmatter followed by the Markdown body.
pub(crate) fn render_index_markdown(front: &Frontmatter<'_>, body: &str) -> String {
    let mut out = String::from("---\n");
    if let Some(title) = front.title {
        push_yaml_field(&mut out, "title", title);
    }
    push_yaml_field(&mut out, "source_url", front.source_url);
    push_yaml_field(&mut out, "final_url", front.final_url);
    push_yaml_field(&mut out, "fetched_at", front.fetched_at);
    push_yaml_field(&mut out, "fetch_mode", front.fetch_mode);
    out.push_str("---\n\n");
    out.push_str(body.trim());
    out.push('\n');
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::policy::has_usable_markdown;

    #[test]
    fn converts_headings_tables_code_links_and_nested_lists() {
        let html = r#"
            <h1>Title</h1>
            <p>Hello <a href="https://example.com/docs?x=1&amp;y=2">link</a> and <code>code</code>.</p>
            <ul><li>one<ul><li>nested</li></ul></li><li>two</li></ul>
            <table><thead><tr><th>A</th><th>B</th></tr></thead><tbody><tr><td>1</td><td>2</td></tr></tbody></table>
            <pre><code class="language-rust">fn main() { println!("hi"); }</code></pre>
        "#;
        let md = html_to_markdown(html);
        assert!(md.starts_with("# Title"), "{md}");
        assert!(
            md.contains("[link](https://example.com/docs?x=1\\&y=2)")
                || md.contains("[link](https://example.com/docs?x=1&y=2)"),
            "{md}"
        );
        assert!(md.contains("| A") && md.contains("| - |"), "{md}");
        assert!(md.contains("```rust"), "{md}");
        assert!(md.contains("fn main()"), "{md}");
        assert!(md.contains("nested"), "{md}");
        assert!(has_usable_markdown(&md));
    }

    #[test]
    fn frontmatter_escapes_tricky_titles_and_round_trips() {
        let titles = [
            "Plain",
            "Colon: title",
            "# heading-looking",
            "Quote \"double\" and 'single'",
            "Line\nbreak\ttab",
            "- leading dash",
            "[bracket]",
            "true",
            "null",
            "Unicode café 日本語 🚀",
            "Backslash \\ path",
            "Controls \u{7F} del \u{80} c1 \u{9F} end \u{2028} ls \u{2029} ps",
            "",
        ];
        for title in titles {
            let rendered = render_index_markdown(
                &Frontmatter {
                    title: Some(title),
                    source_url: "https://example.com/a?b=1#frag",
                    final_url: "https://example.com/a",
                    fetched_at: "2026-12-24T12:00:00Z",
                    fetch_mode: "http",
                },
                "# Body\n\nText",
            );
            assert!(rendered.starts_with("---\n"));
            let rest = &rendered[4..];
            let end = rest.find("\n---\n").unwrap();
            let frontmatter = &rest[..end];
            assert!(
                !frontmatter
                    .chars()
                    .any(|ch| matches!(ch, '\u{7F}'..='\u{9F}' | '\u{2028}' | '\u{2029}')),
                "raw DEL, C1 or line separator in frontmatter: {frontmatter:?}"
            );
            let mut fields = std::collections::HashMap::new();
            for line in frontmatter.lines() {
                let (key, value) = line.split_once(": ").unwrap();
                let parsed: String = serde_json::from_str(value).unwrap();
                fields.insert(key.to_string(), parsed);
            }
            assert_eq!(fields.get("title").map(String::as_str), Some(title));
            assert_eq!(
                fields.get("source_url").unwrap(),
                "https://example.com/a?b=1#frag"
            );
            assert_eq!(fields.get("final_url").unwrap(), "https://example.com/a");
            assert_eq!(fields.get("fetched_at").unwrap(), "2026-12-24T12:00:00Z");
            assert_eq!(fields.get("fetch_mode").unwrap(), "http");
            assert!(rendered.ends_with("# Body\n\nText\n"));
        }

        let no_title = render_index_markdown(
            &Frontmatter {
                title: None,
                source_url: "https://example.com/",
                final_url: "https://example.com/",
                fetched_at: "2026-12-24T12:00:00Z",
                fetch_mode: "browser",
            },
            "Body",
        );
        assert!(!no_title.contains("title:"));
        assert!(no_title.contains("fetch_mode: \"browser\""));
    }
}
