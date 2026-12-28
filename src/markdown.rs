//! HTML-to-Markdown conversion, source Markdown structure (frontmatter, title, link
//! and image destinations), and safe YAML frontmatter rendering.

use std::collections::BTreeMap;
use std::ops::Range;

use pulldown_cmark::{
    BrokenLink, CowStr, Event, HeadingLevel, LinkType, MetadataBlockKind, Options, Parser, Tag,
    TagEnd,
};

/// The Markdown dialect read from pages and produced by conversion: CommonMark with
/// the GFM tables, strikethrough, task lists and footnotes.
pub(crate) const GFM: Options = Options::ENABLE_TABLES
    .union(Options::ENABLE_STRIKETHROUGH)
    .union(Options::ENABLE_TASKLISTS)
    .union(Options::ENABLE_FOOTNOTES);

/// Convert an HTML fragment to Markdown using htmd's GFM defaults, including
/// bare `<pre>` code blocks without an inner `<code>` element, with compact tables.
pub(crate) fn html_to_markdown(html: &str) -> String {
    let options = htmd::options::Options {
        bare_pre_as_code_block: true,
        pad_table_cells: false,
        ..htmd::options::Options::default()
    };
    let converter = htmd::HtmlToMarkdown::builder().options(options).build();
    match converter.convert(html) {
        Ok(markdown) => compact_tables(markdown.trim()),
        Err(_) => String::new(),
    }
}

/// Compact the tables htmd writes with `pad_table_cells: false`: an empty cell
/// (`|   |`) becomes `| |` and the minimal delimiter row (`| - | - |`) becomes
/// `| --- | --- |`. htmd already writes every other cell as `| text |` and never
/// writes alignments. Tables are found with the parser, so code blocks and container
/// prefixes such as `> ` stay unchanged.
fn compact_tables(markdown: &str) -> String {
    let mut edits: Vec<(Range<usize>, String)> = Vec::new();
    let mut columns = 0;
    for (event, range) in Parser::new_ext(markdown, GFM).into_offset_iter() {
        match event {
            Event::Start(Tag::Table(alignments)) => columns = alignments.len(),
            Event::End(TagEnd::TableCell)
                if !range.is_empty() && markdown[range.clone()].trim_matches(' ').is_empty() =>
            {
                edits.push((range, " ".to_string()));
            }
            Event::End(TagEnd::TableHead) => {
                if let Some(edit) = delimiter_row_edit(markdown, range.end, columns) {
                    edits.push(edit);
                }
            }
            _ => {}
        }
    }
    splice(markdown, edits)
}

/// `source` with each span replaced by its text. Spans come in source order and do
/// not overlap; every byte outside them stays as it was.
pub(crate) fn splice(
    source: &str,
    edits: impl IntoIterator<Item = (Range<usize>, String)>,
) -> String {
    let mut out = String::with_capacity(source.len());
    let mut cursor = 0usize;
    for (span, replacement) in edits {
        out.push_str(&source[cursor..span.start]);
        out.push_str(&replacement);
        cursor = span.end;
    }
    out.push_str(&source[cursor..]);
    out
}

/// The `| --- |` rewrite of the delimiter row on the line starting at `line_start`
/// (right after a table's header row), past any container prefix.
fn delimiter_row_edit(
    markdown: &str,
    line_start: usize,
    columns: usize,
) -> Option<(Range<usize>, String)> {
    if line_start > 0 && !markdown[..line_start].ends_with('\n') {
        return None;
    }
    let rest = &markdown[line_start..];
    let line = &rest[..rest.find('\n').unwrap_or(rest.len())];
    let start = line.find('|')?;
    let row = line[start..].trim_end();
    let begin = line_start + start;
    Some((
        begin..begin + row.len(),
        format!("|{}", " --- |".repeat(columns)),
    ))
}

/// A source Markdown document split at its leading YAML frontmatter block.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct SourceMarkdown<'a> {
    /// YAML text of the leading `---` frontmatter block, without its delimiters.
    pub frontmatter: Option<&'a str>,
    /// Everything after the frontmatter block (the whole source when there is none).
    pub body: &'a str,
}

/// Split a leading YAML frontmatter block off source Markdown.
pub(crate) fn split_frontmatter(source: &str) -> SourceMarkdown<'_> {
    let options = GFM | Options::ENABLE_YAML_STYLE_METADATA_BLOCKS;
    let mut events = Parser::new_ext(source, options).into_offset_iter();
    let mut yaml: Option<Range<usize>> = None;
    let Some((Event::Start(Tag::MetadataBlock(MetadataBlockKind::YamlStyle)), _)) = events.next()
    else {
        return SourceMarkdown {
            frontmatter: None,
            body: source,
        };
    };
    for (event, range) in events {
        match event {
            Event::Text(_) => {
                yaml = Some(yaml.map_or(range.clone(), |seen| seen.start..range.end));
            }
            Event::End(TagEnd::MetadataBlock(_)) => {
                // The block ends at its closing delimiter; its line break goes with it.
                let rest = &source[range.end..];
                return SourceMarkdown {
                    frontmatter: Some(yaml.map_or("", |span| &source[span])),
                    body: rest
                        .strip_prefix("\r\n")
                        .or_else(|| rest.strip_prefix('\n'))
                        .unwrap_or(rest),
                };
            }
            _ => {}
        }
    }
    SourceMarkdown {
        frontmatter: None,
        body: source,
    }
}

/// The `title` of YAML frontmatter when it is a plain, single-quoted or
/// double-quoted scalar on one line; other forms are ignored.
pub(crate) fn frontmatter_title(yaml: &str) -> Option<String> {
    let value = yaml
        .lines()
        .find_map(|line| line.strip_prefix("title:"))?
        .trim();
    let title = if value.starts_with('"') {
        serde_json::from_str::<String>(value).ok()?
    } else if let Some(inner) = value.strip_prefix('\'').and_then(|v| v.strip_suffix('\'')) {
        inner.replace("''", "'")
    } else if value.starts_with(['|', '>', '[', '{', '&', '*', '!']) {
        return None;
    } else {
        value
            .split_once(" #")
            .map_or(value, |(plain, _comment)| plain)
            .trim()
            .to_string()
    };
    let title = title.trim();
    (!title.is_empty()).then(|| title.to_string())
}

/// Text of the first ATX level-one heading (`# Title`), without inline markup.
pub(crate) fn first_atx_heading(markdown: &str) -> Option<String> {
    let mut events = Parser::new_ext(markdown, GFM).into_offset_iter();
    while let Some((event, range)) = events.next() {
        let Event::Start(Tag::Heading {
            level: HeadingLevel::H1,
            ..
        }) = event
        else {
            continue;
        };
        if !markdown[range].trim_start().starts_with('#') {
            continue;
        }
        let mut text = String::new();
        for (event, _) in events.by_ref() {
            match event {
                Event::Text(part) | Event::Code(part) => text.push_str(&part),
                Event::End(TagEnd::Heading(_)) => break,
                _ => {}
            }
        }
        let text = text.trim();
        if !text.is_empty() {
            return Some(text.to_string());
        }
    }
    None
}

/// How many nested JSX/MDX wrapper blocks are expanded inside one another. Leading
/// wrapper lines in a fragment are stripped without recursion; this bounds
/// pathological alternating Markdown/tag chains.
const MAX_JSX_WRAPPER_DEPTH: usize = 64;

/// One region of source Markdown to parse after making JSX/MDX wrapper tags transparent.
struct Segment {
    range: Range<usize>,
    depth: usize,
}

/// A reference definition found in any parsed segment, at its absolute source span.
struct Definition {
    span: Range<usize>,
    dest: String,
}

struct MarkdownStructure {
    segments: Vec<Range<usize>>,
    definitions: BTreeMap<String, Definition>,
}

fn strip_leading_jsx_wrappers(markdown: &str, mut range: Range<usize>) -> Range<usize> {
    while let Some(fragment) = jsx_wrapper_fragment_range(markdown, range.clone()) {
        range = fragment;
    }
    range
}

/// Split source Markdown into non-overlapping parse segments, recovering the Markdown
/// inside JSX/MDX wrappers, and collect reference definitions across all segments.
fn markdown_structure(markdown: &str) -> MarkdownStructure {
    let mut segments = Vec::new();
    let mut definitions: BTreeMap<String, Definition> = BTreeMap::new();
    let mut pending = vec![Segment {
        range: 0..markdown.len(),
        depth: 0,
    }];
    while let Some(segment) = pending.pop() {
        let range = strip_leading_jsx_wrappers(markdown, segment.range);
        if range.is_empty() {
            continue;
        }
        let slice = &markdown[range.clone()];
        let mut events = Parser::new_ext(slice, GFM).into_offset_iter();
        for (event, event_range) in events.by_ref() {
            if segment.depth < MAX_JSX_WRAPPER_DEPTH
                && matches!(event, Event::Start(Tag::HtmlBlock))
                && let Some(fragment) = jsx_wrapper_fragment_range(slice, event_range)
            {
                pending.push(Segment {
                    range: (range.start + fragment.start)..(range.start + fragment.end),
                    depth: segment.depth + 1,
                });
            }
        }
        for (id, definition) in events.reference_definitions().iter() {
            let id = id.to_string();
            let candidate = Definition {
                span: (range.start + definition.span.start)..(range.start + definition.span.end),
                dest: definition.dest.to_string(),
            };
            if definitions
                .get(&id)
                .is_none_or(|existing| candidate.span.start < existing.span.start)
            {
                definitions.insert(id, candidate);
            }
        }
        segments.push(range);
    }
    segments.sort_by_key(|range| range.start);
    MarkdownStructure {
        segments,
        definitions,
    }
}

fn resolve_broken_link<'a>(
    definitions: &BTreeMap<String, Definition>,
    broken: BrokenLink<'_>,
) -> Option<(CowStr<'a>, CowStr<'a>)> {
    definitions
        .get(broken.reference.as_ref())
        .map(|definition| (CowStr::from(definition.dest.clone()), CowStr::from("")))
}

/// Destinations of every link in `markdown`, in document order: inline, reference,
/// collapsed, shortcut, and autolinks, plus Markdown lines inside standalone JSX/MDX
/// wrapper blocks. Image destinations, links in code, raw HTML anchors, and references
/// without a definition are not links here.
pub(crate) fn link_destinations(markdown: &str) -> Vec<String> {
    let structure = markdown_structure(markdown);
    let mut links = Vec::new();
    for range in &structure.segments {
        let slice = &markdown[range.clone()];
        let mut resolve =
            |broken: BrokenLink<'_>| resolve_broken_link(&structure.definitions, broken);
        let parser = Parser::new_with_broken_link_callback(slice, GFM, Some(&mut resolve));
        for (event, event_range) in parser.into_offset_iter() {
            let url = match event {
                Event::Start(Tag::Link {
                    link_type: LinkType::Inline | LinkType::Autolink,
                    dest_url,
                    ..
                }) => dest_url.to_string(),
                Event::Start(Tag::Link {
                    link_type:
                        LinkType::Reference
                        | LinkType::ReferenceUnknown
                        | LinkType::Collapsed
                        | LinkType::CollapsedUnknown
                        | LinkType::Shortcut
                        | LinkType::ShortcutUnknown,
                    dest_url,
                    id,
                    ..
                }) => structure
                    .definitions
                    .get(id.as_ref())
                    .map(|definition| definition.dest.clone())
                    .unwrap_or_else(|| dest_url.to_string()),
                _ => continue,
            };
            links.push((range.start + event_range.start, url));
        }
    }
    links.sort_by_key(|(start, _)| *start);
    links.into_iter().map(|(_, url)| url).collect()
}

/// What a Markdown destination belongs to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum DestinationKind {
    Link,
    Image,
}

/// One link or image destination as written in the source.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Destination {
    /// Byte span of the destination in the source, angle brackets included.
    pub span: Range<usize>,
    /// The destination URL text.
    pub url: String,
    /// Whether the source wrote it as `<...>`.
    pub angle: bool,
    pub kind: DestinationKind,
}

/// The destinations of inline links and images and of the reference definitions
/// that links and images use, in source order. A destination whose source text does
/// not match the parsed URL (entity references) is left out, so rewriting never
/// touches text it cannot place exactly. A definition used by an image is an image
/// destination.
pub(crate) fn destinations(markdown: &str) -> Vec<Destination> {
    let structure = markdown_structure(markdown);
    let mut found: BTreeMap<usize, Destination> = BTreeMap::new();
    for range in &structure.segments {
        collect_destinations(markdown, range, &structure.definitions, &mut found);
    }
    found.into_values().collect()
}

fn insert_destination(found: &mut BTreeMap<usize, Destination>, destination: Destination) {
    let start = destination.span.start;
    let is_image = destination.kind == DestinationKind::Image;
    let entry = found.entry(start).or_insert(destination);
    if is_image {
        entry.kind = DestinationKind::Image;
    }
}

fn collect_destinations(
    markdown: &str,
    segment: &Range<usize>,
    definitions: &BTreeMap<String, Definition>,
    found: &mut BTreeMap<usize, Destination>,
) {
    let slice = &markdown[segment.clone()];
    let mut resolve = |broken: BrokenLink<'_>| resolve_broken_link(definitions, broken);
    let mut events =
        Parser::new_with_broken_link_callback(slice, GFM, Some(&mut resolve)).into_offset_iter();
    let mut open: Vec<OpenLink> = Vec::new();
    let mut references: Vec<(DestinationKind, String)> = Vec::new();
    for (event, event_range) in events.by_ref() {
        let abs_start = segment.start + event_range.start;
        let abs_end = segment.start + event_range.end;
        let opened = match event {
            Event::Start(Tag::Link {
                link_type,
                dest_url,
                id,
                ..
            }) => Some((DestinationKind::Link, link_type, dest_url, id, 1)),
            Event::Start(Tag::Image {
                link_type,
                dest_url,
                id,
                ..
            }) => Some((DestinationKind::Image, link_type, dest_url, id, 2)),
            Event::End(TagEnd::Link | TagEnd::Image) => {
                let Some(link) = open.pop() else {
                    continue;
                };
                if let Some(parent) = open.last_mut() {
                    parent.children_end = parent.children_end.max(link.span.end);
                }
                match link.link_type {
                    LinkType::Inline => {
                        if let Some(destination) = inline_destination(
                            markdown,
                            link.children_end..link.span.end,
                            link.url,
                            link.kind,
                        ) {
                            insert_destination(found, destination);
                        }
                    }
                    LinkType::Reference
                    | LinkType::ReferenceUnknown
                    | LinkType::Collapsed
                    | LinkType::CollapsedUnknown
                    | LinkType::Shortcut
                    | LinkType::ShortcutUnknown => {
                        references.push((link.kind, link.id));
                    }
                    _ => {}
                }
                None
            }
            _ => {
                if let Some(parent) = open.last_mut() {
                    parent.children_end = parent.children_end.max(abs_end);
                }
                None
            }
        };
        if let Some((kind, link_type, url, id, opener_len)) = opened {
            open.push(OpenLink {
                kind,
                link_type,
                url: url.to_string(),
                id: id.to_string(),
                children_end: abs_start + opener_len,
                span: abs_start..abs_end,
            });
        }
    }
    for (kind, id) in references {
        if let Some(definition) = definitions.get(&id)
            && let Some(destination) = definition_destination(
                markdown,
                definition.span.clone(),
                definition.dest.clone(),
                kind,
            )
        {
            insert_destination(found, destination);
        }
    }
}

/// The Markdown fragment inside a standalone JSX/MDX component wrapper line that
/// pulldown-cmark groups into the same HTML block. CommonMark ends an HTML block that
/// starts with a complete tag line only at the next blank line, so Markdown lines
/// immediately after a component tag such as `<Frame>` are swallowed as raw HTML even
/// though MDX parses them as Markdown. Lowercase raw HTML tags are never recovered.
fn jsx_wrapper_fragment_range(markdown: &str, range: Range<usize>) -> Option<Range<usize>> {
    let block = markdown.get(range.clone())?;
    let newline = block.find('\n')?;
    let first_line = block[..newline].trim_end_matches('\r').trim();
    if !is_jsx_component_open_tag(first_line) {
        return None;
    }
    let start = range.start + newline + 1;
    (start < range.end).then_some(start..range.end)
}

/// A line holding only a capitalized JSX/MDX opening tag, such as `<Frame>`.
fn is_jsx_component_open_tag(line: &str) -> bool {
    let Some(rest) = line.strip_prefix('<') else {
        return false;
    };
    if rest.starts_with('/') {
        return false;
    }
    let mut name_chars = rest
        .chars()
        .take_while(|ch| ch.is_ascii_alphanumeric() || matches!(ch, '.' | '_' | '-'));
    let Some(first) = name_chars.next() else {
        return false;
    };
    first.is_ascii_uppercase()
        && name_chars.any(|ch| ch.is_ascii_lowercase())
        && line.ends_with('>')
        && !line.ends_with("/>")
        && line.find('>') == Some(line.len() - 1)
}

/// A link or image whose end event is still to come.
struct OpenLink {
    kind: DestinationKind,
    link_type: LinkType,
    url: String,
    id: String,
    /// Span of the whole construct.
    span: Range<usize>,
    /// End of the last event inside it: its label ends at or after this offset.
    children_end: usize,
}

/// Locate `url` as the destination after `](` in `markdown[search]`.
fn inline_destination(
    markdown: &str,
    search: Range<usize>,
    url: String,
    kind: DestinationKind,
) -> Option<Destination> {
    let opener = search.start + markdown[search.clone()].find("](")? + 2;
    destination_at(markdown, opener..search.end, url, kind)
}

/// Locate `url` as the destination after `]:` in a reference definition.
fn definition_destination(
    markdown: &str,
    span: Range<usize>,
    url: String,
    kind: DestinationKind,
) -> Option<Destination> {
    let colon = span.start + markdown.get(span.clone())?.find("]:")? + 2;
    destination_at(markdown, colon..span.end, url, kind)
}

/// The destination at the start of `markdown[window]` after whitespace, written as
/// `<...>` or bare, when its text with backslash escapes removed is the parser's `url`.
/// Only the extent of the destination token is scanned here; `pulldown-cmark` decides
/// what is a link, and a mismatch (an entity, say) leaves the destination untouched.
fn destination_at(
    markdown: &str,
    window: Range<usize>,
    url: String,
    kind: DestinationKind,
) -> Option<Destination> {
    if url.is_empty() {
        return None;
    }
    let text = markdown.get(window.clone())?;
    let start = window.start + (text.len() - text.trim_start().len());
    let rest = &markdown[start..window.end];
    let (angle, len, written) = if let Some(bracketed) = rest.strip_prefix('<') {
        let end = destination_token_len(bracketed, true);
        bracketed[end..]
            .starts_with('>')
            .then(|| (true, end + 2, &bracketed[..end]))?
    } else {
        let end = destination_token_len(rest, false);
        (false, end, &rest[..end])
    };
    (unescape_punctuation(written) == url).then(|| Destination {
        span: start..start + len,
        url,
        angle,
        kind,
    })
}

/// Byte length of a link destination token: up to an unescaped `>` or line end when
/// `angle`, otherwise up to whitespace, a control character or an unbalanced `)`.
fn destination_token_len(text: &str, angle: bool) -> usize {
    let mut depth = 0usize;
    let mut chars = text.char_indices().peekable();
    while let Some((idx, ch)) = chars.next() {
        match ch {
            '\\' if chars
                .peek()
                .is_some_and(|(_, next)| next.is_ascii_punctuation()) =>
            {
                chars.next();
            }
            '\n' | '\r' => return idx,
            '>' if angle => return idx,
            _ if angle => {}
            c if c.is_whitespace() || c.is_control() => return idx,
            '(' => depth += 1,
            ')' if depth == 0 => return idx,
            ')' => depth -= 1,
            _ => {}
        }
    }
    text.len()
}

/// `text` with CommonMark backslash escapes of ASCII punctuation removed.
fn unescape_punctuation(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut chars = text.chars().peekable();
    while let Some(ch) = chars.next() {
        if ch == '\\'
            && let Some(&next) = chars.peek()
            && next.is_ascii_punctuation()
        {
            out.push(next);
            chars.next();
        } else {
            out.push(ch);
        }
    }
    out
}

/// Frontmatter fields for `index.md`. Every value is a string.
#[derive(Debug, Clone)]
pub(crate) struct Frontmatter<'a> {
    pub title: Option<&'a str>,
    pub source_url: &'a str,
    pub final_url: &'a str,
    pub fetched_at: &'a str,
    pub fetch_mode: &'a str,
    /// The bundle's Discovered List; the `discovered` field is omitted when empty.
    pub discovered: &'a [DiscoveredLink<'a>],
}

/// One `discovered` frontmatter item.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct DiscoveredLink<'a> {
    /// Linked page title; the field is omitted when `None`.
    pub title: Option<&'a str>,
    /// Normalized link target.
    pub url: &'a str,
    /// Linked `index.md`, relative to this bundle directory.
    pub path: String,
}

/// Characters YAML 1.2 does not allow unescaped (DEL, C1 controls) or treats as line
/// breaks (U+2028, U+2029); JSON escaping leaves them raw, so they get `\uXXXX`.
fn needs_yaml_escape(ch: char) -> bool {
    matches!(ch, '\u{7F}'..='\u{9F}' | '\u{2028}' | '\u{2029}')
}

/// Quote a scalar as a YAML double-quoted string (JSON-compatible escaping).
fn yaml_quoted(value: &str) -> String {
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
    if !front.discovered.is_empty() {
        out.push_str("discovered:\n");
        for link in front.discovered {
            let mut prefix = "  - ";
            if let Some(title) = link.title {
                push_yaml_field(&mut out, &format!("{prefix}title"), title);
                prefix = "    ";
            }
            push_yaml_field(&mut out, &format!("{prefix}url"), link.url);
            push_yaml_field(&mut out, "    path", &link.path);
        }
    }
    out.push_str("---\n\n");
    // Leading spaces may be Markdown (an indented code block), so only blank lines
    // are trimmed from the start.
    out.push_str(body.trim_start_matches(['\n', '\r']).trim_end());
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
        assert!(md.contains("| A | B |\n| --- | --- |\n| 1 | 2 |"), "{md}");
        assert!(md.contains("```rust"), "{md}");
        assert!(md.contains("fn main()"), "{md}");
        assert!(md.contains("nested"), "{md}");
        assert!(has_usable_markdown(&md));
    }

    #[test]
    fn tables_are_compacted_with_cell_text_unchanged() {
        // htmd's `pad_table_cells: false` output shape.
        let padded = "Intro\n\n\
| Name | Note |\n\
| - | - |\n\
| `a\\|b` | x \\| y |\n\
|   |   |\n\
\n\
```\n\
|   | table |\n\
| - | - |\n\
```\n\
\n\
> | Quoted | Right |\n\
> | - | - |\n\
> | 1 | 2 |\n\
\n\
- item\n\
\n\
\x20\x20| In list |   |\n\
\x20\x20| - | - |\n\
\x20\x20| v | w |\n";
        let compact = "Intro\n\n\
| Name | Note |\n\
| --- | --- |\n\
| `a\\|b` | x \\| y |\n\
| | |\n\
\n\
```\n\
|   | table |\n\
| - | - |\n\
```\n\
\n\
> | Quoted | Right |\n\
> | --- | --- |\n\
> | 1 | 2 |\n\
\n\
- item\n\
\n\
\x20\x20| In list | |\n\
\x20\x20| --- | --- |\n\
\x20\x20| v | w |\n";
        assert_eq!(compact_tables(padded), compact);
        assert_eq!(compact_tables(compact), compact);
        assert_eq!(compact_tables("no tables here\n"), "no tables here\n");
    }

    #[test]
    fn source_frontmatter_is_split_and_title_read() {
        let split =
            split_frontmatter("---\ntitle: \"A \\\"quoted\\\" title\"\ntags: [a]\n---\n\n# Body\n");
        assert_eq!(
            split.frontmatter,
            Some("title: \"A \\\"quoted\\\" title\"\ntags: [a]\n")
        );
        assert_eq!(split.body, "\n# Body\n");
        assert_eq!(
            frontmatter_title(split.frontmatter.unwrap()).as_deref(),
            Some("A \"quoted\" title")
        );

        let none = split_frontmatter("# Title\n\n---\n\ntext\n");
        assert_eq!(none.frontmatter, None);
        assert_eq!(none.body, "# Title\n\n---\n\ntext\n");

        assert_eq!(
            frontmatter_title("title: Plain words # note").as_deref(),
            Some("Plain words")
        );
        assert_eq!(frontmatter_title("title: 'It''s'").as_deref(), Some("It's"));
        assert_eq!(frontmatter_title("title: >\n  folded"), None);
        assert_eq!(frontmatter_title("  title: nested"), None);
        assert_eq!(frontmatter_title("title: \"\""), None);
    }

    #[test]
    fn first_atx_heading_skips_setext_and_lower_levels() {
        assert_eq!(
            first_atx_heading("Setext\n======\n\n## Two\n\n# The `real` *one* #\n").as_deref(),
            Some("The real one")
        );
        assert_eq!(first_atx_heading("    # code\n\ntext"), None);
    }

    #[test]
    fn destinations_are_located_exactly_or_skipped() {
        let source = "[a](rel/a) [b](<with space.html> \"t\") ![i](img.png)\n\
                      [![inner](in.png)](outer)\n\
                      [esc](a\\(b) [ent](a&amp;b) <https://auto.example/> [ref][r] ![refimg][r]\n\n\
                      [r]: /defined\n";
        let all = destinations(source);
        let found: Vec<(&str, DestinationKind, bool)> = all
            .iter()
            .map(|d| {
                assert_eq!(
                    unescape_punctuation(source[d.span.clone()].trim_matches(['<', '>'])),
                    d.url
                );
                (d.url.as_str(), d.kind, d.angle)
            })
            .collect();
        assert_eq!(
            found,
            vec![
                ("rel/a", DestinationKind::Link, false),
                ("with space.html", DestinationKind::Link, true),
                ("img.png", DestinationKind::Image, false),
                ("in.png", DestinationKind::Image, false),
                ("outer", DestinationKind::Link, false),
                ("a(b", DestinationKind::Link, false),
                ("/defined", DestinationKind::Image, false),
            ]
        );
    }

    #[test]
    fn destinations_recover_markdown_inside_jsx_wrapper_blocks_only() {
        let source = "<Frame>\n  ![Wrapped](img/wrapped.png)\n\n  * caption\n</Frame>\n\n<div>\n  ![Raw](img/raw.png)\n</div>\n\n<DIV>\n  ![Upper](img/upper.png)\n</DIV>\n\nAfter [link](/x).\n";
        let destinations = destinations(source);
        let found: Vec<(&str, DestinationKind, &str)> = destinations
            .iter()
            .map(|destination| {
                (
                    destination.url.as_str(),
                    destination.kind,
                    &source[destination.span.clone()],
                )
            })
            .collect();
        assert_eq!(
            found,
            vec![
                ("img/wrapped.png", DestinationKind::Image, "img/wrapped.png"),
                ("/x", DestinationKind::Link, "/x"),
            ]
        );
    }

    #[test]
    fn reference_definitions_resolve_across_jsx_wrapper_segments() {
        let source = "\
[outer to inner][inside] and [outer to outer][Outside]

<Frame>
[inside]: /inside
  [inner to outer][outside] and ![pic][outside-img]
</Frame>

[outside]: /outside
[outside-img]: /img.png

After [also outer][inside].
";
        assert_eq!(
            link_destinations(source),
            vec!["/inside", "/outside", "/outside", "/inside"]
        );
        let all = destinations(source);
        let found: Vec<(&str, DestinationKind)> = all
            .iter()
            .map(|destination| (destination.url.as_str(), destination.kind))
            .collect();
        assert_eq!(
            found,
            vec![
                ("/inside", DestinationKind::Link),
                ("/outside", DestinationKind::Link),
                ("/img.png", DestinationKind::Image),
            ]
        );
    }

    #[test]
    fn deeply_chained_jsx_wrapper_lines_do_not_recurse() {
        let mut source = "<Ab>\n".repeat(20_000);
        source.push_str("End [link](/deep) and ![img](/deep.png).\n");
        assert_eq!(link_destinations(&source), vec!["/deep"]);
        let all = destinations(&source);
        let found: Vec<(&str, DestinationKind)> = all
            .iter()
            .map(|destination| (destination.url.as_str(), destination.kind))
            .collect();
        assert_eq!(
            found,
            vec![
                ("/deep", DestinationKind::Link),
                ("/deep.png", DestinationKind::Image),
            ]
        );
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
                    discovered: &[],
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
                discovered: &[],
            },
            "Body",
        );
        assert!(!no_title.contains("title:"));
        assert!(no_title.contains("fetch_mode: \"browser\""));
        assert!(!no_title.contains("discovered"));
    }

    #[test]
    fn discovered_list_renders_as_quoted_yaml_maps_after_fetch_mode() {
        let rendered = render_index_markdown(
            &Frontmatter {
                title: Some("Seed"),
                source_url: "https://example.com/",
                final_url: "https://example.com/",
                fetched_at: "2026-12-24T12:00:00Z",
                fetch_mode: "http",
                discovered: &[
                    DiscoveredLink {
                        title: Some("A \"quoted\": title"),
                        url: "https://example.com/a",
                        path: "../example.com-a-12345678/index.md".to_string(),
                    },
                    DiscoveredLink {
                        title: None,
                        url: "https://example.com/b?x=1",
                        path: "../example.com-b-87654321/index.md".to_string(),
                    },
                ],
            },
            "Body",
        );
        let expected = concat!(
            "fetch_mode: \"http\"\n",
            "discovered:\n",
            "  - title: \"A \\\"quoted\\\": title\"\n",
            "    url: \"https://example.com/a\"\n",
            "    path: \"../example.com-a-12345678/index.md\"\n",
            "  - url: \"https://example.com/b?x=1\"\n",
            "    path: \"../example.com-b-87654321/index.md\"\n",
            "---\n\nBody\n",
        );
        assert!(rendered.ends_with(expected), "{rendered}");
    }

    #[test]
    fn link_destinations_lists_links_in_document_order_without_images_or_raw_html() {
        let markdown = "[first](/a) ![img](/i.png) [![wrapped](/w.png)](/b)\n\n\
<https://example.com/auto> and <a href=\"/raw\">raw</a> [ref][r] [missing][nope]\n\n\
`[code](/code)`\n\n\
```\n[fenced](/fenced)\n```\n\n\
<Frame>\n  [wrapped](/inside-frame)\n\n  ![still image](/img.png)\n\n</Frame>\n\n\
<div>\n  [raw](/inside-div)\n</div>\n\n\
[r]: /ref \"Title\"\n";
        assert_eq!(
            link_destinations(markdown),
            vec![
                "/a",
                "/b",
                "https://example.com/auto",
                "/ref",
                "/inside-frame"
            ]
        );
    }
}
