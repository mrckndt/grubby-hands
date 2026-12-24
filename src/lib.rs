//! `grubby-hands` captures explicit public web pages into LLM-ready Markdown bundles.
//!
//! Each requested HTTP(S) URL is fetched over plain HTTP first and, in browser-enabled
//! builds, captured in a real headless browser only when the page looks like a JavaScript
//! shell or rendering is forced. Every captured page becomes a deterministic bundle
//! directory containing `index.md` (the model input), `raw.html`, `metadata.json`, and an
//! `assets/` directory when content images were saved. A destination-level manifest
//! records every URL's outcome and retains the last good bundle when a rerun fails.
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
//! Page content is untrusted network input. Redirect targets, content images, browser
//! navigation destinations, and browser subresources are controlled by fetched pages.
//! v1 does not block private, loopback, link-local, or metadata addresses and browser
//! mode executes page scripts and loads subresources without request filtering. Use
//! this crate only for explicit public/user-chosen pages; deployments handling untrusted
//! URLs or pages must enforce egress restrictions outside the tool (network policy,
//! firewall, or proxy). The tool is not SSRF-safe.

#![forbid(unsafe_code)]
// The public `CaptureError::Run` variant carries the finalized partial report inline as
// required by the library API contract, so its size exceeds clippy's default threshold.
#![allow(clippy::result_large_err)]

mod assets;
#[cfg(feature = "browser")]
mod browser;
#[cfg(feature = "browser")]
mod browser_api;
mod bundle;
mod config;
mod dom;
mod error;
mod extract;
mod http;
mod manifest;
mod markdown;
mod metadata;
mod naming;
mod pipeline;
mod policy;
mod util;

use std::future::Future;

pub use config::{BrowserEngine, CaptureConfig, RenderMode};
pub use error::{
    CaptureError, ConfigError, ConfigErrorCode, EntryError, EntryErrorCode, EntryStatus,
    RunErrorCode, RunErrorInfo, Warning, WarningCode,
};
pub use manifest::{CaptureEntry, CaptureReport};

#[cfg(feature = "browser")]
pub use browser::install_browser;
#[cfg(feature = "browser")]
pub use error::{InstallError, InstallStage};

/// Capture one or more explicit HTTP(S) URLs into bundles in the configured destination.
///
/// Input and configuration are validated before any filesystem or network work. Per-URL
/// failures are returned as entries in `Ok(report)` after the destination manifest is
/// written. Run-level failures return [`CaptureError::Run`] with a partial report when any
/// per-URL outcomes were finalized.
pub async fn capture(
    urls: &[String],
    config: &CaptureConfig,
) -> Result<CaptureReport, CaptureError> {
    pipeline::run_capture(urls, config).await
}

/// Convenience wrapper for a one-entry run. Writes and overwrites the destination manifest
/// exactly like [`capture`].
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
    let urls = urls.to_vec();
    let config = config.clone();
    run_on_helper_thread(async move { capture(&urls, &config).await })
}

/// Blocking convenience wrapper for a one-entry run.
pub fn capture_one_blocking(
    url: &str,
    config: &CaptureConfig,
) -> Result<CaptureReport, CaptureError> {
    let urls = vec![url.to_string()];
    let config = config.clone();
    run_on_helper_thread(async move { capture(&urls, &config).await })
}

fn internal_error(message: impl Into<String>) -> CaptureError {
    CaptureError::Run {
        code: RunErrorCode::InternalError,
        message: message.into(),
        partial_report: None,
    }
}

fn run_on_helper_thread<F>(future: F) -> Result<CaptureReport, CaptureError>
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
                    return Err(internal_error(format!(
                        "failed to build helper Tokio runtime: {err}"
                    )));
                }
            };
            runtime.block_on(future)
        });
    match handle {
        Ok(handle) => match handle.join() {
            Ok(result) => result,
            Err(_) => Err(internal_error("blocking capture helper thread panicked")),
        },
        Err(err) => Err(internal_error(format!(
            "failed to spawn blocking capture helper thread: {err}"
        ))),
    }
}
