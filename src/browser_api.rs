//! Internal browser adapter abstraction (browser feature only).

use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;
use std::time::Duration;

use url::Url;

use crate::config::BrowserEngine;
use crate::http::Scheduler;

/// Boxed future used by the browser backend trait.
pub(crate) type BrowserFuture<'a, T> = Pin<Box<dyn Future<Output = T> + Send + 'a>>;

/// Raw browser capture data before page-policy validation.
#[derive(Debug, Clone)]
pub(crate) struct BrowserCaptureData {
    pub final_url: String,
    pub http_status: Option<u16>,
    pub content_type: Option<String>,
    pub dom: String,
}

/// Browser adapter failure classes before page-policy validation.
#[derive(Debug, Clone)]
pub(crate) enum BrowserError {
    /// The selected managed browser engine is not installed.
    Missing,
    /// The engine is present (or driver launch failed), but capture failed.
    CaptureFailed(String),
}

/// Internal seam for browser captures so policy can be exercised with a fake.
pub(crate) trait BrowserBackend: Send + Sync {
    fn capture<'a>(
        &'a self,
        url: &'a Url,
        engine: BrowserEngine,
        timeout: Duration,
        scheduler: &'a Arc<Scheduler>,
    ) -> BrowserFuture<'a, Result<BrowserCaptureData, BrowserError>>;

    fn close<'a>(&'a self) -> BrowserFuture<'a, ()>;
}
