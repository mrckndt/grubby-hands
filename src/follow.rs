//! Link Following policy: which links of a captured page are Discovered URLs, Link
//! Scope, Page Budget and not-followed accounting, and Discovered List assembly. No
//! I/O; the pipeline drives traversal and robots.txt.

use std::collections::{HashMap, HashSet};

use url::Url;

use crate::bundle::metadata::DiscoveredPage;
use crate::bundle::report::LinksNotFollowed;
use crate::config::LinkScope;
use crate::markdown::link_destinations;
use crate::naming;

/// Path extensions of files that are never pages: documents, archives and installers,
/// images, audio and video, and fonts. Links to them are dropped before any request.
const NON_PAGE_EXTENSIONS: &[&str] = &[
    // Documents.
    "pdf", // Archives and installers.
    "zip", "tar", "gz", "tgz", "bz2", "xz", "7z", "rar", "dmg", "exe", "msi", "pkg", "appx",
    "msix", "deb", "rpm", "apk", "appimage", "snap", "flatpak", "iso", // Images.
    "png", "jpg", "jpeg", "gif", "webp", "svg", "avif", "bmp", "ico", "tif", "tiff",
    // Audio and video.
    "mp3", "mp4", "m4a", "wav", "ogg", "webm", "mov", "avi", "mkv", "flac", // Fonts.
    "woff", "woff2", "ttf", "otf",
];

/// A link target in its normalized identity: fragment cleared, WHATWG serialization.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Link {
    pub url: Url,
    pub normalized: String,
}

/// The links of a page's Markdown `body` in first-appearance order: resolved against
/// `final_url`, HTTP(S) without credentials, fragment cleared, deduplicated, and
/// without links back to the page itself.
pub(crate) fn page_links(body: &str, final_url: &Url) -> Vec<Link> {
    let self_identity = naming::normalized_url_string(final_url);
    let mut seen = HashSet::new();
    let mut links = Vec::new();
    for destination in link_destinations(body) {
        let Ok(joined) = final_url.join(destination.trim()) else {
            continue;
        };
        let Ok(mut url) = naming::validate_http_url(joined) else {
            continue;
        };
        url.set_fragment(None);
        let normalized = naming::normalized_url_string(&url);
        if normalized != self_identity && seen.insert(normalized.clone()) {
            links.push(Link { url, normalized });
        }
    }
    links
}

/// Whether a link may be a page: its last path segment has no non-page extension.
pub(crate) fn is_followable(url: &Url) -> bool {
    let segment = url.path().rsplit('/').next().unwrap_or("");
    let extension = segment
        .rsplit_once('.')
        .map(|(_, ext)| ext.to_ascii_lowercase());
    !extension.is_some_and(|ext| NON_PAGE_EXTENSIONS.contains(&ext.as_str()))
}

/// The Link Scope of one run: its kind and the hostnames of its Seed URLs.
#[derive(Debug, Clone)]
pub(crate) struct Scope {
    kind: LinkScope,
    hosts: HashSet<String>,
}

impl Scope {
    pub(crate) fn new(kind: LinkScope) -> Self {
        Self {
            kind,
            hosts: HashSet::new(),
        }
    }

    /// Add a Seed URL's source or final hostname.
    pub(crate) fn add_seed_host(&mut self, url: &Url) {
        if let Some(host) = url.host_str() {
            self.hosts.insert(host.to_ascii_lowercase());
        }
    }

    /// Whether `url` may be followed: any host for `Any`, otherwise a seed hostname
    /// (scheme and port ignored).
    pub(crate) fn contains(&self, url: &Url) -> bool {
        match self.kind {
            LinkScope::Any => true,
            LinkScope::Host => url
                .host_str()
                .is_some_and(|host| self.hosts.contains(&host.to_ascii_lowercase())),
        }
    }
}

/// Page Budget and the identities Link Following has already seen or skipped.
#[derive(Debug, Clone)]
pub(crate) struct Selection {
    remaining: u32,
    seen: HashSet<String>,
    robots: HashSet<String>,
    budget: HashSet<String>,
}

impl Selection {
    pub(crate) fn new(max_pages: u32) -> Self {
        Self {
            remaining: max_pages,
            seen: HashSet::new(),
            robots: HashSet::new(),
            budget: HashSet::new(),
        }
    }

    /// Record an identity as seen (a seed, a selected URL, or a captured final URL).
    pub(crate) fn mark_seen(&mut self, normalized: &str) {
        self.seen.insert(normalized.to_string());
    }

    /// Whether a candidate still needs a decision: not seen, not already skipped.
    pub(crate) fn is_open(&self, normalized: &str) -> bool {
        !(self.seen.contains(normalized)
            || self.robots.contains(normalized)
            || self.budget.contains(normalized))
    }

    pub(crate) fn has_budget(&self) -> bool {
        self.remaining > 0
    }

    /// Count an in-scope candidate robots.txt disallowed.
    pub(crate) fn skip_for_robots(&mut self, normalized: &str) {
        self.robots.insert(normalized.to_string());
    }

    /// Count an in-scope candidate left over after the budget ran out.
    pub(crate) fn skip_for_budget(&mut self, normalized: &str) {
        self.budget.insert(normalized.to_string());
    }

    /// Select a candidate: it consumes one unit of budget and is seen from now on.
    pub(crate) fn select(&mut self, normalized: &str) {
        self.remaining = self.remaining.saturating_sub(1);
        self.mark_seen(normalized);
    }

    pub(crate) fn not_followed(&self) -> LinksNotFollowed {
        LinksNotFollowed {
            robots: self.robots.len() as u32,
            budget: self.budget.len() as u32,
        }
    }
}

/// A page staged by the run, as Discovered Lists name it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ListedPage {
    pub title: Option<String>,
    pub bundle: String,
}

/// Captured pages of one run, looked up by normalized source or final URL. The first
/// page registered for an identity keeps it.
#[derive(Debug, Default)]
pub(crate) struct CapturedIndex {
    by_identity: HashMap<String, usize>,
}

impl CapturedIndex {
    /// The page already registered under `identity`, if any.
    pub(crate) fn get(&self, identity: &str) -> Option<usize> {
        self.by_identity.get(identity).copied()
    }

    /// Register page `index` under each identity not already taken.
    pub(crate) fn register<'a>(
        &mut self,
        index: usize,
        identities: impl IntoIterator<Item = &'a str>,
    ) {
        for identity in identities {
            self.by_identity
                .entry(identity.to_string())
                .or_insert(index);
        }
    }
}

/// The Discovered List of page `own` from its `links`: each distinct captured page
/// other than itself, in first-link order, named by the first link that reaches it.
pub(crate) fn discovered_list(
    own: usize,
    links: &[Link],
    index: &CapturedIndex,
    page: impl Fn(usize) -> Option<ListedPage>,
) -> Vec<DiscoveredPage> {
    let mut listed = HashSet::new();
    let mut list = Vec::new();
    for link in links {
        let Some(target) = index.get(&link.normalized) else {
            continue;
        };
        if target == own || !listed.insert(target) {
            continue;
        }
        if let Some(ListedPage { title, bundle }) = page(target) {
            list.push(DiscoveredPage {
                url: link.normalized.clone(),
                title,
                bundle,
            });
        }
    }
    list
}

#[cfg(test)]
mod tests {
    use super::*;

    fn url(raw: &str) -> Url {
        Url::parse(raw).unwrap()
    }

    #[test]
    fn page_links_resolve_normalize_dedupe_and_drop_unfollowable_schemes() {
        let body = "[a](/a#x) [a again](/a) [self](#top) [self abs](https://example.com/docs/page?q=1) \
                    [rel](next) [mail](mailto:x@example.com) [creds](https://u:p@example.com/s) \
                    [other](HTTPS://Other.example:443/B) ![img](/img.png) [js](javascript:void(0))";
        let links = page_links(body, &url("https://example.com/docs/page?q=1"));
        let normalized: Vec<&str> = links.iter().map(|l| l.normalized.as_str()).collect();
        assert_eq!(
            normalized,
            vec![
                "https://example.com/a",
                "https://example.com/docs/next",
                "https://other.example/B",
            ]
        );
    }

    #[test]
    fn non_page_extensions_are_not_followable() {
        for raw in [
            "https://e.x/doc.PDF",
            "https://e.x/a/archive.tar.gz",
            "https://e.x/photo.jpeg?size=2",
            "https://e.x/clip.mp4",
            "https://e.x/font.woff2",
            "https://e.x/setup.exe",
        ] {
            assert!(!is_followable(&url(raw)), "{raw}");
        }
        for raw in [
            "https://e.x/",
            "https://e.x/docs/page",
            "https://e.x/page.html",
            "https://e.x/notes.md",
            "https://e.x/v1.2/guide",
            "https://e.x/download?file=a.pdf",
        ] {
            assert!(is_followable(&url(raw)), "{raw}");
        }
    }

    #[test]
    fn host_scope_matches_seed_hostnames_ignoring_scheme_and_port() {
        let mut scope = Scope::new(LinkScope::Host);
        scope.add_seed_host(&url("http://x.dev/start"));
        scope.add_seed_host(&url("https://www.x.dev/landing"));
        assert!(scope.contains(&url("https://x.dev:8443/a")));
        assert!(scope.contains(&url("http://www.x.dev/b")));
        assert!(!scope.contains(&url("https://docs.x.dev/c")));
        assert!(!scope.contains(&url("https://other.dev/")));
        let any = Scope::new(LinkScope::Any);
        assert!(any.contains(&url("https://other.dev/")));
    }

    #[test]
    fn selection_counts_budget_and_robots_skips_once_per_identity() {
        let mut selection = Selection::new(2);
        selection.mark_seen("seed");
        assert!(!selection.is_open("seed"));
        selection.select("a");
        selection.skip_for_robots("blocked");
        selection.skip_for_robots("blocked");
        assert!(selection.has_budget());
        selection.select("b");
        assert!(!selection.has_budget());
        selection.skip_for_budget("c");
        selection.skip_for_budget("c");
        selection.skip_for_budget("d");
        for identity in ["a", "b", "blocked", "c"] {
            assert!(!selection.is_open(identity), "{identity}");
        }
        assert!(selection.is_open("e"));
        assert_eq!(
            selection.not_followed(),
            LinksNotFollowed {
                robots: 1,
                budget: 2
            }
        );
    }

    #[test]
    fn discovered_list_names_each_captured_target_once_in_link_order() {
        let mut index = CapturedIndex::default();
        index.register(0, ["https://e.x/", "https://e.x/home"]);
        index.register(1, ["https://e.x/a"]);
        index.register(2, ["https://e.x/b", "https://e.x/b-final"]);
        index.register(3, ["https://e.x/a"]);
        assert_eq!(
            index.get("https://e.x/a"),
            Some(1),
            "first registration wins"
        );

        let links = page_links(
            "[b final](/b-final) [missing](/gone) [a](/a) [b](/b) [home](/home) [self](/self-alias)",
            &url("https://e.x/a"),
        );
        index.register(1, ["https://e.x/self-alias"]);
        let list = discovered_list(1, &links, &index, |target| {
            Some(ListedPage {
                title: (target != 2).then(|| format!("Page {target}")),
                bundle: format!("bundle-{target}"),
            })
        });
        assert_eq!(
            list,
            vec![
                DiscoveredPage {
                    url: "https://e.x/b-final".into(),
                    title: None,
                    bundle: "bundle-2".into(),
                },
                DiscoveredPage {
                    url: "https://e.x/home".into(),
                    title: Some("Page 0".into()),
                    bundle: "bundle-0".into(),
                },
            ]
        );
    }
}
