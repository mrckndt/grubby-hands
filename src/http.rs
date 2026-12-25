//! HTTP client, manual redirects, retries/backoff, streamed size bounds,
//! charset decoding, and the shared request scheduler.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime};

use encoding_rs::Encoding;
use reqwest::header::{CONTENT_ENCODING, HeaderMap};
use reqwest::redirect::Policy;
use tokio::sync::{OwnedMutexGuard, OwnedSemaphorePermit, Semaphore};
use url::Url;

use crate::config::CaptureConfig;
use crate::error::{EntryError, EntryErrorCode};
use crate::naming::{self, UrlReject};
use crate::util::{is_html_media_type, media_type_essence};

/// Maximum decoded HTML body bytes accepted from plain HTTP.
pub(crate) const MAX_HTML_BYTES: usize = 8 * 1024 * 1024;
/// Maximum serialized rendered DOM bytes accepted from a browser capture.
#[cfg(feature = "browser")]
pub(crate) const MAX_DOM_BYTES: usize = 8 * 1024 * 1024;
/// Maximum image bytes (HTTP or decoded `data:`) accepted for an asset.
pub(crate) const MAX_IMAGE_BYTES: usize = 4 * 1024 * 1024;
/// Maximum redirect hops followed per attempt.
pub(crate) const MAX_REDIRECTS: u32 = 10;
/// Maximum `Retry-After` delay honored when a retry would otherwise happen.
pub(crate) const MAX_RETRY_AFTER: Duration = Duration::from_secs(60);

/// Whether an HTTP status is retryable under the retry policy.
pub(crate) fn is_retryable_status(status: u16) -> bool {
    matches!(status, 429 | 502 | 503 | 504)
}

/// A host + port identifier for scheduler gates and cooldowns.
pub(crate) fn host_key(url: &Url) -> String {
    let host = url.host_str().unwrap_or("");
    let port = url.port_or_known_default().unwrap_or(0);
    format!("{host}:{port}")
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum RequestKind {
    Page,
    Asset,
}

impl RequestKind {
    fn is_page(self) -> bool {
        matches!(self, Self::Page)
    }
}

#[derive(Debug, Default)]
struct HostState {
    cooldown_until: Option<Instant>,
    next_page_start: Option<Instant>,
}

struct HostSched {
    gate: Arc<tokio::sync::Mutex<HostState>>,
}

/// A held scheduler slot: one global permit plus the capacity-one host gate.
pub(crate) struct RequestPermit {
    _global: OwnedSemaphorePermit,
    gate: OwnedMutexGuard<HostState>,
    kind: RequestKind,
    delay: Duration,
}

impl RequestPermit {
    /// Set (or extend) the host cooldown before releasing this permit.
    pub(crate) fn set_cooldown(&mut self, delay: Duration) {
        let until = Instant::now() + delay;
        self.gate.cooldown_until = Some(match self.gate.cooldown_until {
            Some(existing) if existing > until => existing,
            _ => until,
        });
    }
}

impl Drop for RequestPermit {
    fn drop(&mut self) {
        if self.kind.is_page() {
            self.gate.next_page_start = Some(Instant::now() + self.delay);
        }
    }
}

/// Shared scheduler with global permits and capacity-one per-host gates.
pub(crate) struct Scheduler {
    global: Arc<Semaphore>,
    hosts: Mutex<HashMap<String, Arc<HostSched>>>,
    delay: Duration,
    concurrency: usize,
}

impl Scheduler {
    pub(crate) fn new(concurrency: usize, delay: Duration) -> Self {
        let concurrency = concurrency.max(1);
        Self {
            global: Arc::new(Semaphore::new(concurrency)),
            hosts: Mutex::new(HashMap::new()),
            delay,
            concurrency,
        }
    }

    /// Effective global permit count configured for this scheduler.
    pub(crate) fn concurrency(&self) -> usize {
        self.concurrency
    }

    fn host_for(&self, key: &str) -> Arc<HostSched> {
        let mut hosts = match self.hosts.lock() {
            Ok(guard) => guard,
            Err(poisoned) => poisoned.into_inner(),
        };
        hosts
            .entry(key.to_string())
            .or_insert_with(|| {
                Arc::new(HostSched {
                    gate: Arc::new(tokio::sync::Mutex::new(HostState::default())),
                })
            })
            .clone()
    }

    /// Acquire the global permit and host gate, waiting for host cooldown and
    /// (for page requests) completion-to-start page spacing without holding permits.
    pub(crate) async fn acquire(self: &Arc<Self>, url: &Url, kind: RequestKind) -> RequestPermit {
        let host = self.host_for(&host_key(url));
        loop {
            let gate = host.gate.clone().lock_owned().await;
            let now = Instant::now();
            let ready_at = {
                let mut at = gate.cooldown_until;
                if kind.is_page()
                    && let Some(page_at) = gate.next_page_start
                {
                    at = Some(match at {
                        Some(existing) => existing.max(page_at),
                        None => page_at,
                    });
                }
                at.filter(|t| *t > now)
            };
            if let Some(at) = ready_at {
                drop(gate);
                tokio::time::sleep_until(tokio::time::Instant::from_std(at)).await;
                continue;
            }
            // The semaphore is never closed; a closed semaphore is impossible here.
            let global = self
                .global
                .clone()
                .acquire_owned()
                .await
                .expect("scheduler semaphore is never closed");
            return RequestPermit {
                _global: global,
                gate,
                kind,
                delay: self.delay,
            };
        }
    }
}

/// Parse a `Retry-After` header value (delta-seconds or HTTP-date) relative to `now`.
pub(crate) fn parse_retry_after_at(value: &str, now: SystemTime) -> Option<Duration> {
    let trimmed = value.trim();
    if trimmed.is_empty() {
        return None;
    }
    if let Ok(secs) = trimmed.parse::<u64>() {
        return Some(Duration::from_secs(secs));
    }
    let date = httpdate::parse_http_date(trimmed).ok()?;
    match date.duration_since(now) {
        Ok(delay) => Some(delay),
        Err(_) => Some(Duration::ZERO),
    }
}

fn parse_retry_after_header(value: &str) -> Option<Duration> {
    parse_retry_after_at(value, SystemTime::now())
}

/// Backoff before the first retry when the server sent no `Retry-After`.
pub(crate) const BACKOFF_BASE: Duration = Duration::from_secs(1);
/// Upper bound for any jittered backoff delay.
pub(crate) const BACKOFF_CAP: Duration = Duration::from_secs(10);
/// Jitter range applied to the exponential backoff, in percent of the base delay.
pub(crate) const BACKOFF_JITTER_PERCENT: std::ops::RangeInclusive<u32> = 80..=120;

/// Exponential backoff with jitter for a zero-based failed attempt index. Pages and
/// assets share this policy.
pub(crate) fn backoff_delay(failed_attempt: u32) -> Duration {
    let exponential = BACKOFF_BASE.saturating_mul(1u32 << failed_attempt.min(8));
    let jitter_pct = fastrand::u32(BACKOFF_JITTER_PERCENT);
    (exponential.min(BACKOFF_CAP).saturating_mul(jitter_pct) / 100).min(BACKOFF_CAP)
}

/// Keep the host cooling down for the server's `Retry-After` (capped) when the run
/// gives up on a retryable response, so later same-host requests do not fire at once.
fn cool_down_after_give_up(permit: &mut RequestPermit, retry_after: Option<Duration>) {
    if let Some(delay) = retry_after {
        permit.set_cooldown(delay.min(MAX_RETRY_AFTER));
    }
}

fn next_retry_delay(attempt: u32, retry_after: Option<Duration>) -> Option<Duration> {
    match retry_after {
        Some(delay) if delay > MAX_RETRY_AFTER => None,
        Some(delay) => Some(delay),
        None => Some(backoff_delay(attempt)),
    }
}

/// A fully fetched HTML page.
#[derive(Debug, Clone)]
pub(crate) struct PageResponse {
    /// Final URL after manual redirects (fragment removed).
    pub final_url: Url,
    /// Final HTTP status.
    pub status: u16,
    /// Raw `Content-Type` header value.
    pub content_type: Option<String>,
    /// Exact decompressed response body bytes.
    pub body: Vec<u8>,
}

/// Failure of a plain HTTP page fetch, with the final URL when one was reached.
#[derive(Debug, Clone)]
pub(crate) struct PageFetchFailure {
    pub error: PageFetchError,
    pub final_url: Option<String>,
}

/// Failure of a plain HTTP page fetch.
#[derive(Debug, Clone)]
pub(crate) enum PageFetchError {
    HttpStatus { status: u16, reason: String },
    RequestFailed(String),
    RetryAfterTooLong { status: u16 },
    TooManyRedirects,
    NonHttpUrl,
    CredentialsInUrl,
    UnsupportedMediaType(String),
    BodyTooLarge,
}

impl PageFetchError {
    pub(crate) fn to_entry_error(&self) -> EntryError {
        match self {
            Self::HttpStatus { status, reason } => EntryError::with_status(
                EntryErrorCode::HttpStatus,
                format!("server returned HTTP {status} {reason}")
                    .trim_end()
                    .to_string(),
                *status,
            ),
            Self::RequestFailed(message) => {
                EntryError::new(EntryErrorCode::HttpRequestFailed, message.clone())
            }
            Self::RetryAfterTooLong { status } => EntryError::with_status(
                EntryErrorCode::RetryAfterTooLong,
                "server requested a Retry-After delay longer than 60 seconds",
                *status,
            ),
            Self::TooManyRedirects => EntryError::new(
                EntryErrorCode::TooManyRedirects,
                "redirect chain exceeded 10 hops",
            ),
            Self::NonHttpUrl => EntryError::new(
                EntryErrorCode::NonHttpUrl,
                "redirect target is not an absolute HTTP(S) URL",
            ),
            Self::CredentialsInUrl => EntryError::new(
                EntryErrorCode::CredentialsInUrl,
                "redirect target contains embedded credentials",
            ),
            Self::UnsupportedMediaType(detail) => EntryError::new(
                EntryErrorCode::UnsupportedMediaType,
                format!("final response is not text/html or application/xhtml+xml ({detail})"),
            ),
            Self::BodyTooLarge => EntryError::new(
                EntryErrorCode::BodyTooLarge,
                "response body exceeds the HTML size bound",
            ),
        }
    }
}

/// Accepted image bytes and resolved metadata.
#[derive(Debug, Clone)]
pub(crate) struct ImageData {
    pub bytes: Vec<u8>,
    pub media_type: String,
    pub extension: String,
}

/// Failure while fetching an HTTP(S) content image.
#[derive(Debug, Clone)]
pub(crate) enum ImageFetchError {
    DownloadFailed(String),
    TooLarge,
}

#[derive(Debug, Clone)]
struct RetryableFailure {
    status: Option<u16>,
    reason: String,
    retry_after: Option<Duration>,
    final_url: Option<String>,
}

impl RetryableFailure {
    fn request_failed(reason: String, final_url: Option<String>) -> Self {
        Self {
            status: None,
            reason,
            retry_after: None,
            final_url,
        }
    }
}

enum Hop {
    Redirect(String),
    Complete {
        status: u16,
        content_type: Option<String>,
        body: Vec<u8>,
    },
    Retryable(RetryableFailure),
    Terminal {
        error: PageFetchError,
        final_url: Option<String>,
    },
}

enum AttemptOutcome {
    Complete(PageResponse),
    Terminal {
        error: PageFetchError,
        final_url: Option<String>,
    },
    Retryable {
        failure: RetryableFailure,
        permit: RequestPermit,
    },
}

enum ImageHop {
    Redirect(String),
    Complete(ImageData),
    Retryable(RetryableFailure),
    Terminal(ImageFetchError),
}

enum ImageAttemptOutcome {
    Complete(ImageData),
    Terminal(ImageFetchError),
    Retryable {
        failure: RetryableFailure,
        permit: RequestPermit,
    },
}

/// Plain HTTP client bound to one run's timeout and user agent.
#[derive(Clone)]
pub(crate) struct HttpClient {
    client: reqwest::Client,
    timeout: Duration,
    retries: u32,
}

impl HttpClient {
    pub(crate) fn new(config: &CaptureConfig) -> Result<Self, String> {
        let client = reqwest::Client::builder()
            .redirect(Policy::none())
            .user_agent(config.user_agent.clone())
            .build()
            .map_err(|err| format!("failed to build HTTP client: {err}"))?;
        Ok(Self {
            client,
            timeout: config.timeout,
            retries: config.retries,
        })
    }

    /// Fetch an HTML page with manual redirects, retries, backoff, and size bounds.
    pub(crate) async fn fetch_page(
        &self,
        scheduler: &Arc<Scheduler>,
        source_url: &Url,
    ) -> Result<PageResponse, PageFetchFailure> {
        let mut attempt: u32 = 0;
        loop {
            match self.fetch_page_attempt(scheduler, source_url).await {
                AttemptOutcome::Complete(page) => return Ok(page),
                AttemptOutcome::Terminal { error, final_url } => {
                    return Err(PageFetchFailure { error, final_url });
                }
                AttemptOutcome::Retryable {
                    failure,
                    mut permit,
                } => {
                    if attempt >= self.retries {
                        let final_url = failure.final_url.clone();
                        cool_down_after_give_up(&mut permit, failure.retry_after);
                        drop(permit);
                        return Err(PageFetchFailure {
                            error: retryable_to_terminal(failure),
                            final_url,
                        });
                    }
                    let Some(delay) = next_retry_delay(attempt, failure.retry_after) else {
                        let final_url = failure.final_url.clone();
                        cool_down_after_give_up(&mut permit, failure.retry_after);
                        drop(permit);
                        return Err(PageFetchFailure {
                            error: PageFetchError::RetryAfterTooLong {
                                status: failure.status.unwrap_or(0),
                            },
                            final_url,
                        });
                    };
                    permit.set_cooldown(delay);
                    drop(permit);
                    // Wait out the retry delay before restarting from the original URL,
                    // which may be a different host than the failed final redirect hop.
                    tokio::time::sleep(delay).await;
                    attempt += 1;
                }
            }
        }
    }

    async fn fetch_page_attempt(
        &self,
        scheduler: &Arc<Scheduler>,
        source_url: &Url,
    ) -> AttemptOutcome {
        let mut current = source_url.clone();
        current.set_fragment(None);
        let mut redirects: u32 = 0;
        loop {
            let permit = scheduler.acquire(&current, RequestKind::Page).await;
            let hop = self.perform_page_hop(&current).await;
            match hop {
                Hop::Complete {
                    status,
                    content_type,
                    body,
                } => {
                    drop(permit);
                    return AttemptOutcome::Complete(PageResponse {
                        final_url: current.clone(),
                        status,
                        content_type,
                        body,
                    });
                }
                Hop::Retryable(failure) => {
                    return AttemptOutcome::Retryable { failure, permit };
                }
                Hop::Terminal { error, final_url } => {
                    drop(permit);
                    return AttemptOutcome::Terminal { error, final_url };
                }
                Hop::Redirect(location) => {
                    drop(permit);
                    let Ok(joined) = current.join(&location) else {
                        return AttemptOutcome::Terminal {
                            error: PageFetchError::NonHttpUrl,
                            final_url: None,
                        };
                    };
                    let validated = match naming::validate_http_url(joined) {
                        Ok(url) => url,
                        Err(UrlReject::NotHttp) => {
                            return AttemptOutcome::Terminal {
                                error: PageFetchError::NonHttpUrl,
                                final_url: None,
                            };
                        }
                        Err(UrlReject::Credentials) => {
                            return AttemptOutcome::Terminal {
                                error: PageFetchError::CredentialsInUrl,
                                final_url: None,
                            };
                        }
                    };
                    redirects += 1;
                    if redirects > MAX_REDIRECTS {
                        return AttemptOutcome::Terminal {
                            error: PageFetchError::TooManyRedirects,
                            final_url: None,
                        };
                    }
                    let mut next = validated;
                    next.set_fragment(None);
                    current = next;
                }
            }
        }
    }

    async fn perform_page_hop(&self, url: &Url) -> Hop {
        let client = &self.client;
        let current_final = naming::normalized_url_string(url);
        let future = async move {
            let resp = client
                .get(url.as_str())
                .send()
                .await
                .map_err(|err| format!("HTTP request failed: {err}"))?;
            let status = resp.status().as_u16();
            let headers = resp.headers().clone();
            if is_redirect_status(status)
                && let Some(location) = header_str(&headers, "location")
            {
                return Ok(Hop::Redirect(location));
            }
            if !(200..=299).contains(&status) {
                let reason = resp.status().canonical_reason().unwrap_or("").to_string();
                if is_retryable_status(status) {
                    let retry_after = header_str(&headers, "retry-after")
                        .and_then(|value| parse_retry_after_header(&value));
                    return Ok(Hop::Retryable(RetryableFailure {
                        status: Some(status),
                        reason,
                        retry_after,
                        final_url: Some(current_final),
                    }));
                }
                return Ok(Hop::Terminal {
                    error: PageFetchError::HttpStatus { status, reason },
                    final_url: Some(current_final),
                });
            }
            let content_type = header_str(&headers, "content-type");
            let essence = content_type
                .as_deref()
                .map(media_type_essence)
                .unwrap_or_default();
            if !is_html_media_type(&essence) {
                let detail = if essence.is_empty() {
                    "missing Content-Type".to_string()
                } else {
                    essence
                };
                return Ok(Hop::Terminal {
                    error: PageFetchError::UnsupportedMediaType(detail),
                    final_url: Some(current_final),
                });
            }
            if !headers.contains_key(CONTENT_ENCODING)
                && let Some(len) = header_str(&headers, "content-length")
                    .and_then(|v| v.trim().parse::<u64>().ok())
                && len > MAX_HTML_BYTES as u64
            {
                return Ok(Hop::Terminal {
                    error: PageFetchError::BodyTooLarge,
                    final_url: Some(current_final),
                });
            }
            let body = match read_body_limited(resp, MAX_HTML_BYTES, "HTTP").await {
                Ok(body) => body,
                Err(BodyReadError::TooLarge) => {
                    return Ok(Hop::Terminal {
                        error: PageFetchError::BodyTooLarge,
                        final_url: Some(current_final),
                    });
                }
                Err(BodyReadError::Failed(message)) => return Err(message),
            };
            Ok(Hop::Complete {
                status,
                content_type,
                body,
            })
        };
        match tokio::time::timeout(self.timeout, future).await {
            Ok(Ok(hop)) => hop,
            Ok(Err(message)) => Hop::Retryable(RetryableFailure::request_failed(message, None)),
            Err(_) => Hop::Retryable(RetryableFailure::request_failed(
                format!("HTTP request timed out after {:?}", self.timeout),
                None,
            )),
        }
    }

    /// Fetch a content image over HTTP(S) through the shared scheduler gates.
    pub(crate) async fn fetch_image(
        &self,
        scheduler: &Arc<Scheduler>,
        source_url: &Url,
    ) -> Result<ImageData, ImageFetchError> {
        let mut attempt: u32 = 0;
        loop {
            match self.fetch_image_attempt(scheduler, source_url).await {
                ImageAttemptOutcome::Complete(data) => return Ok(data),
                ImageAttemptOutcome::Terminal(err) => return Err(err),
                ImageAttemptOutcome::Retryable {
                    failure,
                    mut permit,
                } => {
                    if attempt >= self.retries {
                        cool_down_after_give_up(&mut permit, failure.retry_after);
                        drop(permit);
                        return Err(image_retryable_terminal(failure));
                    }
                    let Some(delay) = next_retry_delay(attempt, failure.retry_after) else {
                        cool_down_after_give_up(&mut permit, failure.retry_after);
                        drop(permit);
                        return Err(ImageFetchError::DownloadFailed(
                            "Retry-After longer than 60 seconds".to_string(),
                        ));
                    };
                    permit.set_cooldown(delay);
                    drop(permit);
                    // Wait out the retry delay before restarting from the original URL,
                    // which may be a different host than the failed final redirect hop.
                    tokio::time::sleep(delay).await;
                    attempt += 1;
                }
            }
        }
    }

    async fn fetch_image_attempt(
        &self,
        scheduler: &Arc<Scheduler>,
        source_url: &Url,
    ) -> ImageAttemptOutcome {
        let mut current = source_url.clone();
        current.set_fragment(None);
        let mut redirects: u32 = 0;
        loop {
            let permit = scheduler.acquire(&current, RequestKind::Asset).await;
            let hop = self.perform_image_hop(&current).await;
            match hop {
                ImageHop::Complete(data) => {
                    drop(permit);
                    return ImageAttemptOutcome::Complete(data);
                }
                ImageHop::Retryable(failure) => {
                    return ImageAttemptOutcome::Retryable { failure, permit };
                }
                ImageHop::Terminal(err) => {
                    drop(permit);
                    return ImageAttemptOutcome::Terminal(err);
                }
                ImageHop::Redirect(location) => {
                    drop(permit);
                    let Ok(joined) = current.join(&location) else {
                        return ImageAttemptOutcome::Terminal(ImageFetchError::DownloadFailed(
                            "image redirect target is not a valid URL".to_string(),
                        ));
                    };
                    let validated = match naming::validate_http_url(joined) {
                        Ok(url) => url,
                        Err(UrlReject::NotHttp) => {
                            return ImageAttemptOutcome::Terminal(ImageFetchError::DownloadFailed(
                                "image redirect target is not HTTP(S)".to_string(),
                            ));
                        }
                        Err(UrlReject::Credentials) => {
                            return ImageAttemptOutcome::Terminal(ImageFetchError::DownloadFailed(
                                "image redirect target contains embedded credentials".to_string(),
                            ));
                        }
                    };
                    redirects += 1;
                    if redirects > MAX_REDIRECTS {
                        return ImageAttemptOutcome::Terminal(ImageFetchError::DownloadFailed(
                            "image redirect chain exceeded 10 hops".to_string(),
                        ));
                    }
                    let mut next = validated;
                    next.set_fragment(None);
                    current = next;
                }
            }
        }
    }

    async fn perform_image_hop(&self, url: &Url) -> ImageHop {
        let client = &self.client;
        let future = async move {
            let resp = client
                .get(url.as_str())
                .send()
                .await
                .map_err(|err| format!("image request failed: {err}"))?;
            let status = resp.status().as_u16();
            let headers = resp.headers().clone();
            if is_redirect_status(status)
                && let Some(location) = header_str(&headers, "location")
            {
                return Ok(ImageHop::Redirect(location));
            }
            if !(200..=299).contains(&status) {
                if is_retryable_status(status) {
                    let retry_after = header_str(&headers, "retry-after")
                        .and_then(|value| parse_retry_after_header(&value));
                    return Ok(ImageHop::Retryable(RetryableFailure {
                        status: Some(status),
                        reason: format!("HTTP {status}"),
                        retry_after,
                        final_url: None,
                    }));
                }
                return Ok(ImageHop::Terminal(ImageFetchError::DownloadFailed(
                    format!("image request returned HTTP {status}"),
                )));
            }
            let content_type = header_str(&headers, "content-type");
            let essence = content_type
                .as_deref()
                .map(media_type_essence)
                .unwrap_or_default();
            let recognized = naming::recognized_image_media_type(&essence);
            let (media_type, extension) = if let Some(media_type) = recognized {
                let ext = naming::image_extension_for_media_type(&media_type)
                    .unwrap_or("img")
                    .to_string();
                (media_type, ext)
            } else if essence.is_empty() || essence == "application/octet-stream" {
                match url_path_image_type(url) {
                    Some((media_type, ext)) => (media_type.to_string(), ext.to_string()),
                    None => {
                        return Ok(ImageHop::Terminal(ImageFetchError::DownloadFailed(
                            format!(
                                "image response has non-image media type or extension ({essence})"
                            ),
                        )));
                    }
                }
            } else {
                return Ok(ImageHop::Terminal(ImageFetchError::DownloadFailed(
                    format!("image response has non-image media type {essence}"),
                )));
            };
            if !headers.contains_key(CONTENT_ENCODING)
                && let Some(len) = header_str(&headers, "content-length")
                    .and_then(|v| v.trim().parse::<u64>().ok())
                && len > MAX_IMAGE_BYTES as u64
            {
                return Ok(ImageHop::Terminal(ImageFetchError::TooLarge));
            }
            let bytes = match read_body_limited(resp, MAX_IMAGE_BYTES, "image").await {
                Ok(bytes) => bytes,
                Err(BodyReadError::TooLarge) => {
                    return Ok(ImageHop::Terminal(ImageFetchError::TooLarge));
                }
                Err(BodyReadError::Failed(message)) => return Err(message),
            };
            Ok(ImageHop::Complete(ImageData {
                bytes,
                media_type,
                extension,
            }))
        };
        match tokio::time::timeout(self.timeout, future).await {
            Ok(Ok(hop)) => hop,
            Ok(Err(message)) => {
                ImageHop::Retryable(RetryableFailure::request_failed(message, None))
            }
            Err(_) => ImageHop::Retryable(RetryableFailure::request_failed(
                format!("image request timed out after {:?}", self.timeout),
                None,
            )),
        }
    }
}

enum BodyReadError {
    TooLarge,
    Failed(String),
}

async fn read_body_limited(
    mut response: reqwest::Response,
    limit: usize,
    label: &str,
) -> Result<Vec<u8>, BodyReadError> {
    let mut body = Vec::new();
    while let Some(chunk) = response
        .chunk()
        .await
        .map_err(|err| BodyReadError::Failed(format!("{label} body read failed: {err}")))?
    {
        if body.len().saturating_add(chunk.len()) > limit {
            return Err(BodyReadError::TooLarge);
        }
        body.extend_from_slice(&chunk);
    }
    Ok(body)
}

fn is_redirect_status(status: u16) -> bool {
    matches!(status, 301 | 302 | 303 | 307 | 308)
}

fn header_str(headers: &HeaderMap, name: &str) -> Option<String> {
    headers
        .get(name)
        .and_then(|value| value.to_str().ok())
        .map(|s| s.trim().to_string())
}

fn url_path_image_type(url: &Url) -> Option<(&'static str, &'static str)> {
    let path = url.path();
    let segment = path.rsplit('/').next().unwrap_or("");
    let (_, ext) = segment.rsplit_once('.')?;
    naming::image_type_for_extension(ext)
}

fn retryable_to_terminal(failure: RetryableFailure) -> PageFetchError {
    match failure.status {
        Some(status) => PageFetchError::HttpStatus {
            status,
            reason: failure.reason,
        },
        None => PageFetchError::RequestFailed(failure.reason),
    }
}

fn image_retryable_terminal(failure: RetryableFailure) -> ImageFetchError {
    ImageFetchError::DownloadFailed(failure.reason)
}

fn decode_with(encoding: &'static Encoding, bytes: &[u8]) -> String {
    let (decoded, _) = encoding.decode_without_bom_handling(bytes);
    decoded.into_owned()
}

/// Decode HTML bytes for extraction using the documented precedence:
/// BOM, HTTP charset, in-document meta charset, statistical detection, UTF-8 fallback.
pub(crate) fn decode_html(bytes: &[u8], content_type: Option<&str>) -> String {
    // 1. Byte-order mark.
    if let Some((encoding, bom_len)) = Encoding::for_bom(bytes) {
        return decode_with(encoding, &bytes[bom_len..]);
    }
    // 2. HTTP Content-Type charset.
    if let Some(label) = content_type.and_then(charset_from_content_type)
        && let Some(encoding) = Encoding::for_label(label.as_bytes())
    {
        return decode_with(encoding, bytes);
    }
    // 3. In-document <meta charset> or <meta http-equiv="content-type">.
    if let Some(label) = charset_from_meta(bytes)
        && let Some(encoding) = Encoding::for_label(label.as_bytes())
    {
        return decode_with(encoding, bytes);
    }
    // 4. Statistical detection / UTF-8 when nothing declared.
    if std::str::from_utf8(bytes).is_ok() {
        return decode_with(encoding_rs::UTF_8, bytes);
    }
    let mut detector = chardetng::EncodingDetector::new(chardetng::Iso2022JpDetection::Deny);
    detector.feed(bytes, true);
    let encoding = detector.guess(None, chardetng::Utf8Detection::Allow);
    decode_with(encoding, bytes)
}

fn charset_from_content_type(value: &str) -> Option<String> {
    for param in value.split(';').skip(1) {
        let param = param.trim();
        let Some((name, val)) = param.split_once('=') else {
            continue;
        };
        if name.trim().eq_ignore_ascii_case("charset") {
            let val = val.trim().trim_matches(|c| c == '"' || c == '\'').trim();
            if !val.is_empty() {
                return Some(val.to_string());
            }
        }
    }
    None
}

fn charset_from_meta(bytes: &[u8]) -> Option<String> {
    let prefix = &bytes[..bytes.len().min(8192)];
    let text = String::from_utf8_lossy(prefix);
    let lower = text.to_ascii_lowercase();
    let mut search_from = 0usize;
    while search_from < lower.len() {
        let next_comment = lower[search_from..]
            .find("<!--")
            .map(|rel| search_from + rel);
        let next_meta = lower[search_from..]
            .find("<meta")
            .map(|rel| search_from + rel);
        if let Some(comment_start) = next_comment
            && next_meta.is_none_or(|meta_start| comment_start < meta_start)
        {
            let after_comment = comment_start + 4;
            match lower[after_comment..].find("-->") {
                Some(end) => {
                    search_from = after_comment + end + 3;
                    continue;
                }
                None => break,
            }
        }
        let Some(start) = next_meta else {
            break;
        };
        let after_name = start + 5;
        if after_name < lower.len() {
            let next = lower[after_name..].chars().next().unwrap_or(' ');
            if !(next.is_ascii_whitespace() || next == '/' || next == '>') {
                search_from = after_name;
                continue;
            }
        }
        let Some(end_rel) = lower[after_name..].find('>') else {
            break;
        };
        let tag_end = after_name + end_rel;
        let tag = &text[after_name..tag_end];
        let attrs = parse_tag_attributes(tag);
        if let Some(charset) = attrs.get("charset")
            && !charset.trim().is_empty()
        {
            return Some(charset.trim().to_string());
        }
        if attrs
            .get("http-equiv")
            .is_some_and(|v| v.trim().eq_ignore_ascii_case("content-type"))
            && let Some(content) = attrs.get("content")
            && let Some(charset) = charset_from_content_type(content)
        {
            return Some(charset);
        }
        search_from = tag_end.saturating_add(1);
    }
    None
}

fn parse_tag_attributes(tag: &str) -> HashMap<String, String> {
    let mut attrs = HashMap::new();
    let bytes = tag.as_bytes();
    let mut i = 0usize;
    while i < bytes.len() {
        while i < bytes.len() && (bytes[i].is_ascii_whitespace() || bytes[i] == b'/') {
            i += 1;
        }
        let name_start = i;
        while i < bytes.len()
            && !bytes[i].is_ascii_whitespace()
            && bytes[i] != b'='
            && bytes[i] != b'/'
            && bytes[i] != b'>'
        {
            i += 1;
        }
        if i == name_start {
            i += 1;
            continue;
        }
        let name = tag[name_start..i].to_ascii_lowercase();
        while i < bytes.len() && bytes[i].is_ascii_whitespace() {
            i += 1;
        }
        if i < bytes.len() && bytes[i] == b'=' {
            i += 1;
            while i < bytes.len() && bytes[i].is_ascii_whitespace() {
                i += 1;
            }
            if i < bytes.len() && (bytes[i] == b'"' || bytes[i] == b'\'') {
                let quote = bytes[i];
                i += 1;
                let value_start = i;
                while i < bytes.len() && bytes[i] != quote {
                    i += 1;
                }
                let value = &tag[value_start..i];
                if i < bytes.len() {
                    i += 1;
                }
                attrs.insert(name, value.to_string());
            } else {
                let value_start = i;
                while i < bytes.len() && !bytes[i].is_ascii_whitespace() && bytes[i] != b'>' {
                    i += 1;
                }
                attrs.insert(name, tag[value_start..i].to_string());
            }
        }
    }
    attrs
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::SystemTime;

    #[test]
    fn retry_after_seconds_and_http_date() {
        let now = SystemTime::UNIX_EPOCH + Duration::from_secs(1_800_000_000);
        assert_eq!(parse_retry_after_at("5", now), Some(Duration::from_secs(5)));
        assert_eq!(
            parse_retry_after_at(" 120 ", now),
            Some(Duration::from_secs(120))
        );
        assert_eq!(parse_retry_after_at("0", now), Some(Duration::ZERO));
        assert_eq!(parse_retry_after_at("not a date", now), None);
        let future = now + Duration::from_secs(90);
        let header = httpdate::fmt_http_date(future);
        let parsed = parse_retry_after_at(&header, now).unwrap();
        assert_eq!(parsed, Duration::from_secs(90));
        let past = httpdate::fmt_http_date(now - Duration::from_secs(10));
        assert_eq!(parse_retry_after_at(&past, now), Some(Duration::ZERO));
    }

    #[test]
    fn backoff_is_exponential_and_jittered() {
        // Policy: 1s base, doubling per failed attempt, +-20% jitter, 10s cap.
        assert_eq!(BACKOFF_BASE, Duration::from_secs(1));
        assert_eq!(BACKOFF_CAP, Duration::from_secs(10));
        for _ in 0..50 {
            let first = backoff_delay(0);
            assert!(
                first >= Duration::from_millis(800) && first <= Duration::from_millis(1_200),
                "{first:?}"
            );
            let third = backoff_delay(2);
            assert!(
                third >= Duration::from_millis(3_200) && third <= Duration::from_millis(4_800),
                "{third:?}"
            );
            let capped = backoff_delay(10);
            assert!(
                capped >= Duration::from_secs(8) && capped <= Duration::from_secs(10),
                "{capped:?}"
            );
            assert!(backoff_delay(u32::MAX) <= Duration::from_secs(10));
        }
    }

    #[test]
    fn retryable_status_table() {
        for status in [429, 502, 503, 504] {
            assert!(is_retryable_status(status));
        }
        for status in [200, 301, 400, 401, 403, 404, 500, 501, 505] {
            assert!(!is_retryable_status(status));
        }
    }

    #[test]
    fn decode_precedence_bom_http_meta_detection() {
        // windows-1252 declared in HTTP.
        let bytes = b"<html><body><p>Caf\xe9</p></body></html>";
        let decoded = decode_html(bytes, Some("text/html; charset=windows-1252"));
        assert!(decoded.contains("Café"));

        // Meta charset only (Shift_JIS: テスト = 83 65 83 58 83 67).
        let mut sjis = b"<html><head><meta charset=\"shift_jis\"></head><body>".to_vec();
        sjis.extend_from_slice(&[0x83, 0x65, 0x83, 0x58, 0x83, 0x67]);
        sjis.extend_from_slice(b"</body></html>");
        let decoded = decode_html(&sjis, Some("text/html"));
        assert!(decoded.contains("テスト"), "{decoded}");

        // http-equiv meta.
        let mut http_equiv = b"<html><head><meta http-equiv=\"Content-Type\" content=\"text/html; charset=windows-1252\"></head><body>".to_vec();
        http_equiv.push(0x93);
        http_equiv.extend_from_slice(b"quoted");
        http_equiv.push(0x94);
        http_equiv.extend_from_slice(b"</body></html>");
        let decoded = decode_html(&http_equiv, None);
        assert!(
            decoded.contains('“') && decoded.contains("quoted"),
            "{decoded}"
        );

        // UTF-16LE BOM overrides conflicting HTTP charset.
        let mut utf16 = vec![0xff, 0xfe];
        for unit in "Hello 世界".encode_utf16() {
            utf16.extend_from_slice(&unit.to_le_bytes());
        }
        let decoded = decode_html(&utf16, Some("text/html; charset=windows-1252"));
        assert_eq!(decoded, "Hello 世界");

        // HTTP charset wins over conflicting meta charset.
        let bytes = b"<meta charset=\"utf-8\"><p>Caf\xe9</p>";
        let decoded = decode_html(bytes, Some("text/html; charset=windows-1252"));
        assert!(decoded.contains("Café"), "{decoded}");

        // Missing charset: UTF-8 / detection.
        let utf8 = "<html><body><p>Café 日本語</p></body></html>".as_bytes();
        assert!(decode_html(utf8, Some("text/html")).contains("Café 日本語"));
        let cp1252 = b"<html><body><p>na\xefve caf\xe9</p></body></html>";
        let decoded = decode_html(cp1252, Some("text/html"));
        assert!(
            decoded.contains("naïve") || decoded.contains("naïve"),
            "{decoded}"
        );
    }

    #[test]
    fn media_types_and_host_keys() {
        assert!(is_html_media_type("text/html"));
        assert!(is_html_media_type("application/xhtml+xml"));
        assert!(!is_html_media_type("text/plain"));
        assert_eq!(
            media_type_essence(" Text/HTML ; charset=UTF-8"),
            "text/html"
        );
        let a = Url::parse("http://example.com/x").unwrap();
        let b = Url::parse("http://example.com:80/y").unwrap();
        let c = Url::parse("http://example.com:8080/z").unwrap();
        assert_eq!(host_key(&a), host_key(&b));
        assert_ne!(host_key(&a), host_key(&c));
    }
}
