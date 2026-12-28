//! `grubby-hands` captures explicit public web pages into LLM-ready Markdown bundles.
//!
//! Each requested HTTP(S) URL is fetched over plain HTTP first and, in browser-enabled
//! builds, captured in a real headless browser only when the page looks like a JavaScript
//! shell or rendering is forced. Every captured page becomes a deterministic bundle
//! directory containing `index.md` (the model input), the raw page (`raw.html`, or `raw.md`
//! when the site serves Markdown), `metadata.json` (schema 4), an `assets/` directory when
//! content images were saved, and an `attachments/` directory when linked files were
//! downloaded. Explicit Seed URLs that serve non-HTML responses (for example PDFs or ZIP
//! archives) become file-only bundles containing `index.md`, `metadata.json`, and a
//! streamed `raw.<ext>` artifact. A run returns a transient capture report with every
//! URL's outcome; each bundle's `metadata.json` is the persistent per-URL record. A failed
//! rerun retains the last good bundle.
//!
//! Linked documents are downloaded by default from every committed page's final Markdown:
//! [`CaptureConfig::with_documents`] (`--documents` / `--no-documents`) covers PDF, CSV,
//! EPUB, and TXT; [`CaptureConfig::with_risky_documents`] (`--risky-documents`) adds Office,
//! ODF, and RTF formats; [`CaptureConfig::with_attachments`] (`--attachments`) adds
//! archives, linked image files, audio/video, and fonts. Successful links are rewritten to
//! same-bundle `attachments/...` paths. Saved bytes are validated against their extension
//! by magic, bounded container inspection, text, or SVG root checks; every download,
//! including content images, also applies HTML and executable guards. Excluded executable,
//! installer, and script extensions are never downloaded, and explicit Seed URLs with
//! those extensions fail preflight with `unsupported_media_type`.
//!
//! Link Following is opt-in: [`CaptureConfig::with_depth`] also captures pages linked
//! from the captured Markdown, breadth-first within a [`LinkScope`] and a page budget
//! ([`CaptureConfig::with_max_pages`]), respecting robots.txt for those followed pages.
//! Link Following never selects downloadable attachment-bucket or excluded executable
//! extensions as pages, independent of the file flags. Downloaded linked files are not
//! Discovered URLs: they ignore robots.txt, [`LinkScope`], the Page Budget, and page
//! spacing, and never appear in Capture Entries or Discovered Lists. Every bundle such a
//! run commits lists the captured pages it links to.
//!
//! # Library usage
//!
//! The destination is always explicit in the library API:
//!
//! ```no_run
//! use grubby_hands::{CaptureConfig, capture};
//!
//! # async fn example() -> Result<(), Box<dyn std::error::Error>> {
//! let config = CaptureConfig::new("captures")
//!     .with_render_mode(grubby_hands::RenderMode::Auto)
//!     .with_delay(std::time::Duration::from_millis(500));
//! let report = capture(&["https://example.com/docs/page".to_string()], &config).await?;
//! for entry in &report.entries {
//!     println!("{}: {:?}", entry.source_url, entry.status);
//! }
//! # Ok(())
//! # }
//! ```
//!
//! From synchronous code (or from inside another Tokio runtime), use the blocking facade,
//! which runs on a dedicated helper thread with its own runtime:
//!
//! ```no_run
//! use grubby_hands::{CaptureConfig, capture_one_blocking};
//!
//! # fn example() -> Result<(), Box<dyn std::error::Error>> {
//! let config = CaptureConfig::new("captures");
//! let report = capture_one_blocking("https://example.com/docs/page", &config)?;
//! println!("entries: {}", report.entries.len());
//! # Ok(())
//! # }
//! ```
//!
//! # Feature builds
//!
//! Browser support is the default-on `browser` Cargo feature. Building with
//! `default-features = false` produces an HTTP-only library with no Playwright dependency
//! and no driver download: `RenderMode::Auto` behaves as HTTP-only, `RenderMode::Always`
//! returns [`ConfigErrorCode::UnsupportedRenderMode`] before any work, browser selection
//! is inert, and `install_browser` is not compiled.
//!
//! # Security boundary
//!
//! Page content is untrusted network input. Redirect targets, content images, linked
//! file downloads (on by default for document extensions), non-HTML Seed fetches and
//! browser-Seed HTTP refetches, browser navigation destinations, and browser subresources
//! are controlled by fetched pages. Linked file downloads and HTTP refetches ignore
//! robots.txt, scope, Page Budget, and page spacing, so a captured page can cause
//! unpaced cross-origin or internal-host requests without waiting for `--delay`. The
//! tool does not block private, loopback, link-local, or metadata addresses and browser
//! mode executes page scripts and loads subresources without request filtering.
//! Downloaded bytes are never executed or interpreted beyond bounded type validation.
//! Use this crate only for explicit public/user-chosen pages; deployments handling
//! untrusted URLs or pages must enforce egress restrictions outside the tool (network
//! policy, firewall, or proxy). The tool is not SSRF-safe.

#![forbid(unsafe_code)]
// The public `CaptureError::Run` variant carries the run's report inline as required by
// the library API contract, so its size exceeds clippy's default threshold.
#![allow(clippy::result_large_err)]

mod assets;
mod attachments;
#[cfg(feature = "browser")]
mod browser;
mod bundle;
mod config;
mod dom;
mod error;
mod extract;
mod filetypes;
mod follow;
mod http;
mod markdown;
mod naming;
mod pipeline;
mod policy;
mod robots;
mod util;

use std::future::Future;

use bundle::report::RunStart;

pub use bundle::report::{CaptureEntry, CaptureReport, LinksNotFollowed};
pub use config::{BrowserEngine, CaptureConfig, LinkScope, RenderMode};
pub use error::{
    CaptureError, ChallengeSignal, ConfigError, ConfigErrorCode, EntryError, EntryErrorCode,
    EntryStatus, ErrorDiagnostics, RunErrorCode, RunErrorInfo, Warning, WarningCode,
};

#[cfg(feature = "browser")]
pub use browser::install_browser;
#[cfg(feature = "browser")]
pub use error::{InstallError, InstallStage};

/// Capture one or more explicit HTTP(S) URLs into bundles in the configured destination.
///
/// Input and configuration are validated before any filesystem or network work. Per-URL
/// failures are returned as entries in `Ok(report)`. Run-level failures return
/// [`CaptureError::Run`] carrying the run's report with only the per-URL outcomes
/// finalized before the failure.
pub async fn capture(
    urls: &[String],
    config: &CaptureConfig,
) -> Result<CaptureReport, CaptureError> {
    pipeline::run_capture(urls, config).await
}

/// Convenience wrapper for a one-entry run. Equivalent to calling [`capture`] with a
/// single URL.
pub async fn capture_one(url: &str, config: &CaptureConfig) -> Result<CaptureReport, CaptureError> {
    let urls = [url.to_string()];
    capture(&urls, config).await
}

/// Blocking capture facade.
///
/// Runs the async capture on a dedicated helper thread with its own Tokio runtime and joins
/// it, so it is safe to call from synchronous code and from inside another Tokio runtime.
/// It blocks the calling thread until the run finishes.
pub fn capture_blocking(
    urls: &[String],
    config: &CaptureConfig,
) -> Result<CaptureReport, CaptureError> {
    let start = RunStart::now(&config.destination);
    let urls = urls.to_vec();
    let config = config.clone();
    run_on_helper_thread(start, async move { capture(&urls, &config).await })
}

/// Blocking convenience wrapper for a one-entry run.
pub fn capture_one_blocking(
    url: &str,
    config: &CaptureConfig,
) -> Result<CaptureReport, CaptureError> {
    capture_blocking(&[url.to_string()], config)
}

/// Run `future` on a helper thread; failures of the helper itself are run-level
/// `internal_error`s reported from `start`.
fn run_on_helper_thread<F>(start: RunStart, future: F) -> Result<CaptureReport, CaptureError>
where
    F: Future<Output = Result<CaptureReport, CaptureError>> + Send + 'static,
{
    let handle = std::thread::Builder::new()
        .name("grubby-hands-blocking".to_string())
        .spawn(move || {
            let runtime = match tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
            {
                Ok(runtime) => runtime,
                Err(err) => {
                    return Err(format!("failed to build helper Tokio runtime: {err}"));
                }
            };
            Ok(runtime.block_on(future))
        });
    let failure = match handle {
        Ok(handle) => match handle.join() {
            Ok(Ok(result)) => return result,
            Ok(Err(message)) => message,
            Err(_) => "blocking capture helper thread panicked".to_string(),
        },
        Err(err) => format!("failed to spawn blocking capture helper thread: {err}"),
    };
    Err(start.failed(RunErrorCode::InternalError, failure, Vec::new()))
}
