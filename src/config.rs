//! Capture configuration: destination, render mode, engine, and tunable knobs.

use std::path::PathBuf;
use std::time::Duration;

use crate::error::{ConfigError, ConfigErrorCode};
use crate::naming;

/// Maximum accepted delay/timeout duration, well inside `Instant` and Tokio timer bounds.
const MAX_CONFIG_DURATION: Duration = Duration::from_secs(365 * 24 * 60 * 60);

/// How the page may be fetched or rendered.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum RenderMode {
    /// Fetch over HTTP first; in browser-enabled builds fall back to a browser on a JS shell.
    #[default]
    Auto,
    /// Go straight to the browser without an HTTP pre-fetch (`--render`).
    Always,
    /// Never launch the browser (`--no-render`).
    Never,
}

/// Browser engine used for browser captures and installation.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum BrowserEngine {
    /// Chromium (default).
    #[default]
    Chromium,
    /// Firefox.
    Firefox,
    /// WebKit.
    WebKit,
}

impl BrowserEngine {
    /// Lowercase engine name used by Playwright and metadata.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Chromium => "chromium",
            Self::Firefox => "firefox",
            Self::WebKit => "webkit",
        }
    }
}

impl std::fmt::Display for BrowserEngine {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.as_str())
    }
}

/// Which Discovered URLs Link Following may capture (`--scope`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum LinkScope {
    /// Links to a hostname of any Seed URL, before or after redirects, with any scheme
    /// or port (default).
    #[default]
    Host,
    /// Links to any host.
    Any,
}

/// Capture options for one run. The destination is required; other options default to CLI defaults.
#[derive(Debug, Clone)]
pub struct CaptureConfig {
    pub(crate) destination: PathBuf,
    pub(crate) full: bool,
    pub(crate) render_mode: RenderMode,
    pub(crate) browser: BrowserEngine,
    pub(crate) delay: Duration,
    pub(crate) concurrency: usize,
    pub(crate) timeout: Duration,
    pub(crate) retries: u32,
    pub(crate) user_agent: String,
    pub(crate) depth: u32,
    pub(crate) max_pages: u32,
    pub(crate) scope: LinkScope,
    pub(crate) documents: bool,
    pub(crate) risky_documents: bool,
    pub(crate) attachments: bool,
}

impl CaptureConfig {
    /// Default minimum completion-to-start spacing between page requests to one host
    /// (`--delay`).
    pub const DEFAULT_DELAY: Duration = Duration::from_secs(1);
    /// Default global scheduler permit count across hosts (`--concurrency`).
    pub const DEFAULT_CONCURRENCY: usize = 4;
    /// Default HTTP request-attempt and browser navigation/load timeout (`--timeout`).
    pub const DEFAULT_TIMEOUT: Duration = Duration::from_secs(30);
    /// Default HTTP retries after the initial attempt (`--retries`).
    pub const DEFAULT_RETRIES: u32 = 2;
    /// Default HTTP user agent, `grubby-hands/<version>` (`--user-agent`).
    pub const DEFAULT_USER_AGENT: &'static str =
        concat!("grubby-hands/", env!("CARGO_PKG_VERSION"));
    /// Default Link Depth: 0 follows no links (`--depth`).
    pub const DEFAULT_DEPTH: u32 = 0;
    /// Default Page Budget for Discovered URLs (`--max-pages`).
    pub const DEFAULT_MAX_PAGES: u32 = 15;
    /// Default Link Scope (`--scope`).
    pub const DEFAULT_SCOPE: LinkScope = LinkScope::Host;
    /// Default linked document downloads (`--documents` / `--no-documents`): on.
    pub const DEFAULT_DOCUMENTS: bool = true;
    /// Default risky document downloads (`--risky-documents`): off.
    pub const DEFAULT_RISKY_DOCUMENTS: bool = false;
    /// Default archive/media attachment downloads (`--attachments`): off.
    pub const DEFAULT_ATTACHMENTS: bool = false;

    /// Creates a configuration with an explicit destination directory.
    ///
    /// The library never defaults the destination to the process working directory.
    pub fn new(destination: impl Into<PathBuf>) -> Self {
        Self {
            destination: destination.into(),
            full: false,
            render_mode: RenderMode::Auto,
            browser: BrowserEngine::Chromium,
            delay: Self::DEFAULT_DELAY,
            concurrency: Self::DEFAULT_CONCURRENCY,
            timeout: Self::DEFAULT_TIMEOUT,
            retries: Self::DEFAULT_RETRIES,
            user_agent: Self::DEFAULT_USER_AGENT.to_string(),
            depth: Self::DEFAULT_DEPTH,
            max_pages: Self::DEFAULT_MAX_PAGES,
            scope: Self::DEFAULT_SCOPE,
            documents: Self::DEFAULT_DOCUMENTS,
            risky_documents: Self::DEFAULT_RISKY_DOCUMENTS,
            attachments: Self::DEFAULT_ATTACHMENTS,
        }
    }

    /// Use whole-body Markdown instead of readable main-content extraction (`--full`).
    pub fn with_full(mut self, full: bool) -> Self {
        self.full = full;
        self
    }

    /// Select the render mode (`--render` / `--no-render`).
    pub fn with_render_mode(mut self, mode: RenderMode) -> Self {
        self.render_mode = mode;
        self
    }

    /// Select the browser engine.
    pub fn with_browser(mut self, browser: BrowserEngine) -> Self {
        self.browser = browser;
        self
    }

    /// Set minimum completion-to-start spacing between page requests to one host.
    pub fn with_delay(mut self, delay: Duration) -> Self {
        self.delay = delay;
        self
    }

    /// Set the global scheduler permit count across hosts.
    pub fn with_concurrency(mut self, concurrency: usize) -> Self {
        self.concurrency = concurrency;
        self
    }

    /// Set the HTTP request-attempt and browser navigation/load timeout.
    pub fn with_timeout(mut self, timeout: Duration) -> Self {
        self.timeout = timeout;
        self
    }

    /// Set the number of HTTP retries after the initial attempt.
    pub fn with_retries(mut self, retries: u32) -> Self {
        self.retries = retries;
        self
    }

    /// Override the HTTP user agent.
    pub fn with_user_agent(mut self, user_agent: impl Into<String>) -> Self {
        self.user_agent = user_agent.into();
        self
    }

    /// Follow links up to `depth` links away from the Seed URLs; 0 follows none.
    pub fn with_depth(mut self, depth: u32) -> Self {
        self.depth = depth;
        self
    }

    /// Set the Page Budget: the most Discovered URLs one run attempts. Must be at least 1;
    /// inert at depth 0.
    pub fn with_max_pages(mut self, max_pages: u32) -> Self {
        self.max_pages = max_pages;
        self
    }

    /// Set the Link Scope; inert at depth 0.
    pub fn with_scope(mut self, scope: LinkScope) -> Self {
        self.scope = scope;
        self
    }

    /// Download linked documents (`pdf`, `csv`, `epub`, `txt`) on pages (`--documents`).
    pub fn with_documents(mut self, documents: bool) -> Self {
        self.documents = documents;
        self
    }

    /// Download linked risky office documents (`--risky-documents`).
    pub fn with_risky_documents(mut self, risky_documents: bool) -> Self {
        self.risky_documents = risky_documents;
        self
    }

    /// Download linked archive, image, media, and font files (`--attachments`).
    pub fn with_attachments(mut self, attachments: bool) -> Self {
        self.attachments = attachments;
        self
    }
}

/// A validated input URL paired with its caller-supplied string and normalized identity.
#[derive(Debug, Clone)]
pub(crate) struct ValidUrl {
    /// Caller-supplied URL string, echoed as `source_url`.
    pub original: String,
    /// Parsed and normalized URL (WHATWG serialization, fragment removed).
    pub parsed: url::Url,
    /// Normalized identity string.
    pub normalized: String,
}

fn invalid(message: impl Into<String>) -> ConfigError {
    ConfigError::new(ConfigErrorCode::InvalidInput, message)
}

/// Validate configuration and inputs before any filesystem or network work, returning
/// the deduplicated URLs in first-occurrence order.
pub(crate) fn validate_config(
    urls: &[String],
    config: &CaptureConfig,
) -> Result<Vec<ValidUrl>, ConfigError> {
    if config.render_mode == RenderMode::Always && !cfg!(feature = "browser") {
        return Err(ConfigError::new(
            ConfigErrorCode::UnsupportedRenderMode,
            "forced browser rendering is unavailable in this HTTP-only build",
        ));
    }
    if urls.is_empty() {
        return Err(invalid("at least one URL is required"));
    }
    if config.max_pages == 0 {
        return Err(invalid("max pages must be at least 1"));
    }
    if config.concurrency == 0 {
        return Err(invalid("concurrency must be at least 1"));
    }
    if config.concurrency > tokio::sync::Semaphore::MAX_PERMITS {
        return Err(invalid(format!(
            "concurrency must be at most {}",
            tokio::sync::Semaphore::MAX_PERMITS
        )));
    }
    if config.timeout.is_zero() {
        return Err(invalid("timeout must be greater than zero"));
    }
    if config.delay > MAX_CONFIG_DURATION {
        return Err(invalid("delay must not exceed 365 days"));
    }
    if config.timeout > MAX_CONFIG_DURATION {
        return Err(invalid("timeout must not exceed 365 days"));
    }
    if config.user_agent.is_empty() {
        return Err(invalid("user agent must not be empty"));
    }
    if let Err(err) = reqwest::header::HeaderValue::from_str(&config.user_agent) {
        return Err(invalid(format!(
            "user agent must be a valid HTTP header value: {err}"
        )));
    }
    let mut validated = Vec::with_capacity(urls.len());
    let mut seen = std::collections::HashSet::new();
    for raw in urls {
        // Never echo caller-supplied URLs: they may contain embedded credentials.
        let parsed = naming::parse_http_url(raw)
            .map_err(|reason| invalid(format!("invalid URL: {reason}")))?;
        let normalized = naming::normalized_url_string(&parsed);
        if !seen.insert(normalized.clone()) {
            continue;
        }
        validated.push(ValidUrl {
            original: raw.clone(),
            parsed,
            normalized,
        });
    }
    Ok(validated)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn defaults_match_cli() {
        let cfg = CaptureConfig::new("dest");
        assert_eq!(cfg.destination, PathBuf::from("dest"));
        assert!(!cfg.full);
        assert_eq!(cfg.render_mode, RenderMode::Auto);
        assert_eq!(cfg.browser, BrowserEngine::Chromium);
        assert_eq!(cfg.delay, Duration::from_secs(1));
        assert_eq!(cfg.concurrency, 4);
        assert_eq!(cfg.timeout, Duration::from_secs(30));
        assert_eq!(cfg.retries, 2);
        assert_eq!(
            cfg.user_agent,
            format!("grubby-hands/{}", env!("CARGO_PKG_VERSION"))
        );
        assert!(cfg.documents);
        assert!(!cfg.risky_documents);
        assert!(!cfg.attachments);
        let (d, r, a) = (
            CaptureConfig::DEFAULT_DOCUMENTS,
            CaptureConfig::DEFAULT_RISKY_DOCUMENTS,
            CaptureConfig::DEFAULT_ATTACHMENTS,
        );
        assert!(d);
        assert!(!r);
        assert!(!a);

        let docs_off = CaptureConfig::new("dest").with_documents(false);
        assert!(!docs_off.documents);
        assert!(!docs_off.risky_documents);
        assert!(!docs_off.attachments);
        let risky_only = CaptureConfig::new("dest")
            .with_documents(false)
            .with_risky_documents(true);
        assert!(!risky_only.documents);
        assert!(risky_only.risky_documents);
        assert!(!risky_only.attachments);
        let attach_only = CaptureConfig::new("dest").with_attachments(true);
        assert!(attach_only.documents);
        assert!(!attach_only.risky_documents);
        assert!(attach_only.attachments);
    }

    #[test]
    fn builders_override_all_knobs() {
        let cfg = CaptureConfig::new("dest")
            .with_full(true)
            .with_render_mode(RenderMode::Never)
            .with_browser(BrowserEngine::WebKit)
            .with_delay(Duration::from_millis(5))
            .with_concurrency(2)
            .with_timeout(Duration::from_millis(100))
            .with_retries(7)
            .with_user_agent("custom-agent");
        assert!(cfg.full);
        assert_eq!(cfg.render_mode, RenderMode::Never);
        assert_eq!(cfg.browser, BrowserEngine::WebKit);
        assert_eq!(cfg.delay, Duration::from_millis(5));
        assert_eq!(cfg.concurrency, 2);
        assert_eq!(cfg.timeout, Duration::from_millis(100));
        assert_eq!(cfg.retries, 7);
        assert_eq!(cfg.user_agent, "custom-agent");
    }

    #[test]
    fn rejects_empty_urls_and_invalid_options() {
        let cfg = CaptureConfig::new("dest");
        assert_eq!(
            validate_config(&[], &cfg).unwrap_err().code,
            ConfigErrorCode::InvalidInput
        );
        let bad_concurrency = cfg.clone().with_concurrency(0);
        assert_eq!(
            validate_config(&["https://example.com".into()], &bad_concurrency)
                .unwrap_err()
                .code,
            ConfigErrorCode::InvalidInput
        );
        let bad_timeout = cfg.clone().with_timeout(Duration::ZERO);
        assert_eq!(
            validate_config(&["https://example.com".into()], &bad_timeout)
                .unwrap_err()
                .code,
            ConfigErrorCode::InvalidInput
        );
        let too_many_permits = cfg
            .clone()
            .with_concurrency(tokio::sync::Semaphore::MAX_PERMITS + 1);
        assert_eq!(
            validate_config(&["https://example.com".into()], &too_many_permits)
                .unwrap_err()
                .code,
            ConfigErrorCode::InvalidInput
        );
        let max_ok = cfg
            .clone()
            .with_concurrency(tokio::sync::Semaphore::MAX_PERMITS);
        assert!(validate_config(&["https://example.com".into()], &max_ok).is_ok());
        let huge_delay = cfg.clone().with_delay(Duration::MAX);
        assert_eq!(
            validate_config(&["https://example.com".into()], &huge_delay)
                .unwrap_err()
                .code,
            ConfigErrorCode::InvalidInput
        );
        let huge_timeout = cfg.clone().with_timeout(Duration::MAX);
        assert_eq!(
            validate_config(&["https://example.com".into()], &huge_timeout)
                .unwrap_err()
                .code,
            ConfigErrorCode::InvalidInput
        );
        for bad_agent in ["bad\nagent", "bad\ragent", "bad\u{7f}agent", "", "агент"] {
            let invalid_agent = cfg.clone().with_user_agent(bad_agent);
            let err = validate_config(&["https://example.com".into()], &invalid_agent).unwrap_err();
            assert_eq!(
                err.code,
                ConfigErrorCode::InvalidInput,
                "agent {bad_agent:?}"
            );
            assert!(
                err.message.to_ascii_lowercase().contains("user agent"),
                "agent {bad_agent:?}: {}",
                err.message
            );
        }
        let valid_agent = cfg
            .clone()
            .with_user_agent("Custom Agent/1.0 (+contact@example.test)");
        assert!(validate_config(&["https://example.com".into()], &valid_agent).is_ok());
        let max_duration = cfg
            .clone()
            .with_delay(MAX_CONFIG_DURATION)
            .with_timeout(MAX_CONFIG_DURATION);
        assert!(validate_config(&["https://example.com".into()], &max_duration).is_ok());
    }

    #[test]
    fn deduplicates_by_normalized_url_preserving_first_position() {
        let cfg = CaptureConfig::new("dest");
        let urls = vec![
            "HTTPS://Example.com:443/a/./b#one".to_string(),
            "https://example.com/a/b#two".to_string(),
            "https://example.com/a/b?x=1".to_string(),
            "https://example.com/other".to_string(),
            "https://example.com/a/b".to_string(),
        ];
        let validated = validate_config(&urls, &cfg).unwrap();
        assert_eq!(validated.len(), 3);
        assert_eq!(validated[0].original, "HTTPS://Example.com:443/a/./b#one");
        assert_eq!(validated[0].normalized, "https://example.com/a/b");
        assert_eq!(validated[1].normalized, "https://example.com/a/b?x=1");
        assert_eq!(validated[2].normalized, "https://example.com/other");
    }

    #[test]
    fn rejects_malformed_non_http_and_credentialed_urls() {
        let cfg = CaptureConfig::new("dest");
        for bad in [
            "",
            "not a url",
            "/relative",
            "ftp://example.com/file",
            "file:///etc/passwd",
            "https://user:pass@example.com/",
            "https://user@example.com/",
        ] {
            let err = validate_config(&[bad.to_string()], &cfg).unwrap_err();
            assert_eq!(err.code, ConfigErrorCode::InvalidInput, "for {bad:?}");
        }
        let err = validate_config(&["https://user:pass@example.com/".into()], &cfg).unwrap_err();
        assert!(
            !err.message.contains("pass"),
            "credential-bearing URL echoed in config error: {}",
            err.message
        );
        assert!(validate_config(&["http://example.com".into()], &cfg).is_ok());
        assert!(validate_config(&["https://example.com:8443/x".into()], &cfg).is_ok());
    }

    #[cfg(not(feature = "browser"))]
    #[test]
    fn forced_render_is_unsupported_without_browser_feature() {
        let cfg = CaptureConfig::new("dest").with_render_mode(RenderMode::Always);
        let err = validate_config(&["https://example.com".into()], &cfg).unwrap_err();
        assert_eq!(err.code, ConfigErrorCode::UnsupportedRenderMode);
    }
}
