//! HTTP client, manual redirects, retries/backoff, streamed size bounds,
//! charset decoding, and the shared request scheduler.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime};

use encoding_rs::Encoding;
use reqwest::header::{ACCEPT, ACCEPT_LANGUAGE, CONTENT_ENCODING, HeaderMap, HeaderValue};
use reqwest::redirect::Policy;
use tokio::sync::{OwnedMutexGuard, OwnedSemaphorePermit, Semaphore};
use url::Url;

use crate::config::CaptureConfig;
use crate::error::{ChallengeSignal, EntryError, EntryErrorCode, ErrorDiagnostics};
use crate::naming::{self, UrlReject};
use crate::policy;
use crate::util::{is_html_media_type, is_markdown_media_type, media_type_essence};

/// Maximum decoded HTML body bytes accepted from plain HTTP.
pub(crate) const MAX_HTML_BYTES: usize = 8 * 1024 * 1024;
/// Maximum image bytes (HTTP or decoded `data:`) accepted for an asset.
pub(crate) const MAX_IMAGE_BYTES: usize = 4 * 1024 * 1024;
/// Maximum robots.txt bytes; RFC 9309 asks parsers to read at least 500 KiB.
pub(crate) const MAX_ROBOTS_BYTES: usize = 512 * 1024;
/// Maximum redirect hops followed per attempt.
pub(crate) const MAX_REDIRECTS: u32 = 10;
/// `Accept` for top-level page requests: Markdown preferred, then the HTML media types.
const PAGE_ACCEPT: &str = "text/markdown, text/html;q=0.9, application/xhtml+xml;q=0.9";
/// `Accept` for content image requests: the image formats capture saves.
const IMAGE_ACCEPT: &str = "image/avif,image/webp,image/png,image/svg+xml,image/*;q=0.8";
/// `Accept` for robots.txt.
const ROBOTS_ACCEPT: &str = "text/plain, */*;q=0.1";
/// `Accept-Language` sent on every request: English preferred, anything accepted.
const ACCEPT_LANGUAGE_VALUE: &str = "en, *;q=0.5";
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

#[derive(Debug, Default)]
struct HostState {
    cooldown_until: Option<Instant>,
    next_page_start: Option<Instant>,
    /// Page spacing raised above the run's delay for this host (robots.txt
    /// `Crawl-delay`).
    page_delay: Option<Duration>,
}

impl HostState {
    /// Completion-to-start page spacing for this host given the run's `delay`.
    fn page_spacing(&self, delay: Duration) -> Duration {
        self.page_delay.map_or(delay, |raised| raised.max(delay))
    }
}

/// Capacity-one per-host gate guarding that host's cooldown and page spacing.
type HostGate = Arc<tokio::sync::Mutex<HostState>>;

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
        if self.kind == RequestKind::Page {
            let spacing = self.gate.page_spacing(self.delay);
            self.gate.next_page_start = Some(Instant::now() + spacing);
        }
    }
}

/// Shared scheduler with global permits and capacity-one per-host gates.
pub(crate) struct Scheduler {
    global: Arc<Semaphore>,
    hosts: Mutex<HashMap<String, HostGate>>,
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

    fn host_gate(&self, key: &str) -> HostGate {
        let mut hosts = match self.hosts.lock() {
            Ok(guard) => guard,
            Err(poisoned) => poisoned.into_inner(),
        };
        hosts.entry(key.to_string()).or_default().clone()
    }

    /// Space every later page request to `url`'s host by at least `delay` (never less
    /// than the run's delay) after the previous page request's completion, including
    /// the pending start already set by the last completed page request.
    pub(crate) async fn raise_page_delay(&self, url: &Url, delay: Duration) {
        let host = self.host_gate(&host_key(url));
        let mut gate = host.lock().await;
        let before = gate.page_spacing(self.delay);
        gate.page_delay = Some(gate.page_delay.map_or(delay, |raised| raised.max(delay)));
        // The pending start is the last completion plus `before`; spacing only grows.
        let extra = gate.page_spacing(self.delay).saturating_sub(before);
        if let Some(start) = gate.next_page_start {
            gate.next_page_start = Some(start + extra);
        }
    }

    /// Acquire the global permit and host gate, waiting for host cooldown and
    /// (for page requests) completion-to-start page spacing without holding permits.
    pub(crate) async fn acquire(self: &Arc<Self>, url: &Url, kind: RequestKind) -> RequestPermit {
        let host = self.host_gate(&host_key(url));
        loop {
            let gate = host.clone().lock_owned().await;
            let now = Instant::now();
            let ready_at = {
                let mut at = gate.cooldown_until;
                if kind == RequestKind::Page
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

/// Backoff before the first retry when the server sent no `Retry-After`.
const BACKOFF_BASE: Duration = Duration::from_secs(1);
/// Upper bound for any jittered backoff delay.
const BACKOFF_CAP: Duration = Duration::from_secs(10);
/// Jitter range applied to the exponential backoff, in percent of the base delay.
const BACKOFF_JITTER_PERCENT: std::ops::RangeInclusive<u32> = 80..=120;

/// Exponential backoff with jitter for a zero-based failed attempt index. Pages and
/// assets share this policy.
pub(crate) fn backoff_delay(failed_attempt: u32) -> Duration {
    let exponential = BACKOFF_BASE.saturating_mul(1u32 << failed_attempt.min(8));
    let jitter_pct = fastrand::u32(BACKOFF_JITTER_PERCENT);
    (exponential.min(BACKOFF_CAP).saturating_mul(jitter_pct) / 100).min(BACKOFF_CAP)
}

fn next_retry_delay(attempt: u32, retry_after: Option<Duration>) -> Option<Duration> {
    match retry_after {
        Some(delay) if delay > MAX_RETRY_AFTER => None,
        Some(delay) => Some(delay),
        None => Some(backoff_delay(attempt)),
    }
}

/// The format of an accepted page response.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum PageFormat {
    /// `text/html` or `application/xhtml+xml`.
    Html,
    /// `text/markdown` or `text/x-markdown`: source Markdown served by the site.
    Markdown,
}

impl PageFormat {
    /// The page format of a media type essence, if capture accepts it.
    fn of(essence: &str) -> Option<Self> {
        if is_html_media_type(essence) {
            Some(Self::Html)
        } else if is_markdown_media_type(essence) {
            Some(Self::Markdown)
        } else {
            None
        }
    }
}

/// A fully fetched HTTP response.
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

/// Failure of a plain HTTP fetch, with the final URL when one was reached.
#[derive(Debug, Clone)]
pub(crate) struct PageFetchFailure {
    pub error: PageFetchError,
    pub final_url: Option<String>,
    /// Bounded response facts inspected before the failure was classified.
    pub diagnostics: ErrorDiagnostics,
}

impl PageFetchFailure {
    /// Convert to a report error, attaching diagnostics and specific message detail.
    pub(crate) fn to_entry_error(&self) -> EntryError {
        let diagnostics = self.diagnostics.clone();
        let mut entry = self.error.to_entry_error();
        if let PageFetchError::RetryAfterTooLong { .. } = self.error
            && let Some(seconds) = diagnostics.retry_after_seconds
        {
            entry.message = format!(
                "server requested a Retry-After delay of {seconds} seconds (longer than {} seconds)",
                MAX_RETRY_AFTER.as_secs()
            );
        }
        entry.describe_diagnostics(diagnostics)
    }
}

/// Failure of a plain HTTP fetch.
#[derive(Debug, Clone)]
pub(crate) enum PageFetchError {
    HttpStatus { status: u16, reason: String },
    RequestFailed(String),
    RetryAfterTooLong { status: u16 },
    BotChallenge { status: u16 },
    TooManyRedirects,
    NonHttpUrl,
    CredentialsInUrl,
    UnsupportedMediaType(String),
    BodyTooLarge,
}

impl From<UrlReject> for PageFetchError {
    fn from(reject: UrlReject) -> Self {
        match reject {
            UrlReject::NotHttp => Self::NonHttpUrl,
            UrlReject::Credentials => Self::CredentialsInUrl,
        }
    }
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
                format!(
                    "server requested a Retry-After delay longer than {} seconds",
                    MAX_RETRY_AFTER.as_secs()
                ),
                *status,
            ),
            Self::BotChallenge { status } => EntryError::with_status(
                EntryErrorCode::BotChallenge,
                "the site requires a human browser check (bot challenge) and refused automated access",
                *status,
            ),
            Self::TooManyRedirects => EntryError::new(
                EntryErrorCode::TooManyRedirects,
                format!("redirect chain exceeded {MAX_REDIRECTS} hops"),
            ),
            Self::NonHttpUrl => EntryError::new(
                EntryErrorCode::NonHttpUrl,
                "redirect target or final URL is not an absolute HTTP(S) URL",
            ),
            Self::CredentialsInUrl => EntryError::new(
                EntryErrorCode::CredentialsInUrl,
                "redirect target or final URL contains embedded credentials",
            ),
            Self::UnsupportedMediaType(detail) => EntryError::new(
                EntryErrorCode::UnsupportedMediaType,
                format!(
                    "final response is not HTML (text/html, application/xhtml+xml) or Markdown (text/markdown) ({detail})"
                ),
            ),
            Self::BodyTooLarge => EntryError::new(
                EntryErrorCode::BodyTooLarge,
                "response body or rendered DOM exceeds the HTML size bound",
            ),
        }
    }
}

/// Accepted image bytes and resolved metadata.
#[derive(Debug, Clone)]
pub(crate) struct ImageData {
    pub bytes: Vec<u8>,
    pub media_type: &'static str,
    pub extension: &'static str,
}

/// Failure while fetching an HTTP(S) content image.
#[derive(Debug, Clone)]
pub(crate) enum ImageFetchError {
    DownloadFailed(String),
    TooLarge,
}

impl From<PageFetchError> for ImageFetchError {
    fn from(error: PageFetchError) -> Self {
        match error {
            PageFetchError::BodyTooLarge => Self::TooLarge,
            PageFetchError::UnsupportedMediaType(detail) => Self::DownloadFailed(format!(
                "image response has non-image media type ({detail})"
            )),
            other => Self::DownloadFailed(other.to_entry_error().message),
        }
    }
}

/// What one fetch accepts: its scheduler kind, its `Accept` header, its body bound, and
/// a media type rule that maps the final URL and media type essence to accepted metadata.
struct FetchRule<A> {
    kind: RequestKind,
    accept: &'static str,
    limit: usize,
    media: fn(&Url, &str) -> Option<A>,
}

type Fetched<A> = Result<(PageResponse, A), PageFetchFailure>;

#[derive(Debug, Clone)]
enum RetryableFailure {
    /// A retryable HTTP status at `final_url`.
    Status {
        status: u16,
        reason: String,
        retry_after: Option<Duration>,
        final_url: String,
        diagnostics: ErrorDiagnostics,
    },
    /// The request itself failed or timed out.
    Request(String),
}

impl RetryableFailure {
    fn retry_after(&self) -> Option<Duration> {
        match self {
            Self::Status { retry_after, .. } => *retry_after,
            Self::Request(_) => None,
        }
    }
}

enum Hop<A> {
    Redirect(String),
    Done(Fetched<A>),
    Retryable(RetryableFailure),
}

enum AttemptOutcome<A> {
    Done(Fetched<A>),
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
        let mut headers = HeaderMap::new();
        headers.insert(
            ACCEPT_LANGUAGE,
            HeaderValue::from_static(ACCEPT_LANGUAGE_VALUE),
        );
        let client = reqwest::Client::builder()
            .redirect(Policy::none())
            .user_agent(config.user_agent.clone())
            .default_headers(headers)
            .build()
            .map_err(|err| format!("failed to build HTTP client: {err}"))?;
        Ok(Self {
            client,
            timeout: config.timeout,
            retries: config.retries,
        })
    }

    /// Fetch an HTML or Markdown page with manual redirects, retries, backoff, and
    /// size bounds.
    pub(crate) async fn fetch_page(
        &self,
        scheduler: &Arc<Scheduler>,
        source_url: &Url,
    ) -> Result<(PageResponse, PageFormat), PageFetchFailure> {
        let rule = FetchRule {
            kind: RequestKind::Page,
            accept: PAGE_ACCEPT,
            limit: MAX_HTML_BYTES,
            media: |_, essence| PageFormat::of(essence),
        };
        self.fetch(scheduler, source_url, &rule).await
    }

    /// Fetch a site's robots.txt as a page request: any media type, under the
    /// robots.txt size bound, with the page redirect and retry policy.
    pub(crate) async fn fetch_robots(
        &self,
        scheduler: &Arc<Scheduler>,
        robots_url: &Url,
    ) -> Result<PageResponse, PageFetchFailure> {
        let rule = FetchRule {
            kind: RequestKind::Page,
            accept: ROBOTS_ACCEPT,
            limit: MAX_ROBOTS_BYTES,
            media: |_, _| Some(()),
        };
        self.fetch(scheduler, robots_url, &rule)
            .await
            .map(|(response, ())| response)
    }

    /// Fetch a content image under the same redirect, retry, timeout and size policy
    /// as pages, through the shared scheduler gates.
    pub(crate) async fn fetch_image(
        &self,
        scheduler: &Arc<Scheduler>,
        source_url: &Url,
    ) -> Result<ImageData, ImageFetchError> {
        let rule = FetchRule {
            kind: RequestKind::Asset,
            accept: IMAGE_ACCEPT,
            limit: MAX_IMAGE_BYTES,
            media: image_type,
        };
        let (response, (media_type, extension)) = self
            .fetch(scheduler, source_url, &rule)
            .await
            .map_err(|failure| ImageFetchError::from(failure.error))?;
        Ok(ImageData {
            bytes: response.body,
            media_type,
            extension,
        })
    }

    /// Retry loop: restart from the original URL after each retryable attempt.
    async fn fetch<A>(
        &self,
        scheduler: &Arc<Scheduler>,
        source_url: &Url,
        rule: &FetchRule<A>,
    ) -> Fetched<A> {
        let mut attempt: u32 = 0;
        loop {
            let (failure, mut permit) = match self.attempt(scheduler, source_url, rule).await {
                AttemptOutcome::Done(result) => return result,
                AttemptOutcome::Retryable { failure, permit } => (failure, permit),
            };
            let retry_after = failure.retry_after();
            if attempt < self.retries
                && let Some(delay) = next_retry_delay(attempt, retry_after)
            {
                permit.set_cooldown(delay);
                drop(permit);
                // Wait out the retry delay before restarting from the original URL,
                // which may be a different host than the failed final redirect hop.
                tokio::time::sleep(delay).await;
                attempt += 1;
                continue;
            }
            // Out of retries, or (only possible with a status) Retry-After too long.
            let (error, final_url, mut diagnostics) = match failure {
                RetryableFailure::Request(reason) => (
                    PageFetchError::RequestFailed(reason),
                    None,
                    ErrorDiagnostics::default(),
                ),
                RetryableFailure::Status {
                    status,
                    reason,
                    final_url,
                    diagnostics,
                    ..
                } if attempt >= self.retries => (
                    PageFetchError::HttpStatus { status, reason },
                    Some(final_url),
                    diagnostics,
                ),
                RetryableFailure::Status {
                    status,
                    final_url,
                    diagnostics,
                    ..
                } => (
                    PageFetchError::RetryAfterTooLong { status },
                    Some(final_url),
                    diagnostics,
                ),
            };
            if matches!(error, PageFetchError::RetryAfterTooLong { .. })
                && let Some(delay) = retry_after
            {
                diagnostics = diagnostics.with_retry_after_seconds(delay.as_secs());
            }
            // Giving up: keep the host cooling down for the server's Retry-After
            // (capped) so later same-host requests do not fire at once.
            if let Some(delay) = retry_after {
                permit.set_cooldown(delay.min(MAX_RETRY_AFTER));
            }
            return Err(PageFetchFailure {
                error,
                final_url,
                diagnostics,
            });
        }
    }

    /// One attempt: follow manual redirects hop by hop, each under its own permit.
    async fn attempt<A>(
        &self,
        scheduler: &Arc<Scheduler>,
        source_url: &Url,
        rule: &FetchRule<A>,
    ) -> AttemptOutcome<A> {
        let terminal = |error| {
            AttemptOutcome::Done(Err(PageFetchFailure {
                error,
                final_url: None,
                diagnostics: ErrorDiagnostics::default(),
            }))
        };
        let mut current = source_url.clone();
        current.set_fragment(None);
        let mut redirects: u32 = 0;
        loop {
            let permit = scheduler.acquire(&current, rule.kind).await;
            let location = match self.hop(&current, rule).await {
                Hop::Redirect(location) => location,
                Hop::Done(result) => return AttemptOutcome::Done(result),
                Hop::Retryable(failure) => return AttemptOutcome::Retryable { failure, permit },
            };
            let Ok(joined) = current.join(&location) else {
                return terminal(PageFetchError::NonHttpUrl);
            };
            current = match naming::validate_http_url(joined) {
                Ok(url) => url,
                Err(reject) => return terminal(reject.into()),
            };
            redirects += 1;
            if redirects > MAX_REDIRECTS {
                return terminal(PageFetchError::TooManyRedirects);
            }
            current.set_fragment(None);
        }
    }

    /// One bounded request to `url`.
    async fn hop<A>(&self, url: &Url, rule: &FetchRule<A>) -> Hop<A> {
        let current_final = naming::normalized_url_string(url);
        let terminal = |error, diagnostics| {
            Ok(Hop::Done(Err(PageFetchFailure {
                error,
                final_url: Some(current_final.clone()),
                diagnostics,
            })))
        };
        let future = async {
            let resp = self
                .client
                .get(url.as_str())
                .header(ACCEPT, rule.accept)
                .send()
                .await
                .map_err(|err| format!("HTTP request failed: {err}"))?;
            let status = resp.status().as_u16();
            let headers = resp.headers().clone();
            let content_type = header_str(&headers, "content-type");
            // A bot challenge is never retried, followed, or rendered, whatever its status.
            if let Some(header) = policy::challenge_header(&headers) {
                let diagnostics = ErrorDiagnostics::from_response(content_type.as_deref(), None)
                    .with_challenge_signal(ChallengeSignal::Header {
                        name: header.name.to_string(),
                        value: header.value.to_string(),
                    });
                return terminal(PageFetchError::BotChallenge { status }, diagnostics);
            }
            let essence = content_type
                .as_deref()
                .map(media_type_essence)
                .unwrap_or_default();
            if is_redirect_status(status)
                && let Some(location) = header_str(&headers, "location")
            {
                return Ok(Hop::Redirect(location));
            }
            if !(200..=299).contains(&status) {
                let reason = resp.status().canonical_reason().unwrap_or("").to_string();
                let mut diagnostics =
                    ErrorDiagnostics::from_response(content_type.as_deref(), None);
                let mut challenge_title = false;
                if is_html_media_type(&essence)
                    && let Ok(read) = read_body_prefix(resp, MAX_HTML_BYTES).await
                {
                    let decoded = decode_html(&read.bytes, content_type.as_deref());
                    let (title, matches_title) = policy::inspect_title(&decoded);
                    diagnostics =
                        ErrorDiagnostics::from_response(content_type.as_deref(), title.as_deref());
                    challenge_title = matches_title && policy::is_challenge_status(status);
                }
                if challenge_title {
                    let diagnostics = diagnostics.with_challenge_signal(ChallengeSignal::Title);
                    return terminal(PageFetchError::BotChallenge { status }, diagnostics);
                }
                if is_retryable_status(status) {
                    let retry_after = header_str(&headers, "retry-after")
                        .and_then(|value| parse_retry_after_at(&value, SystemTime::now()));
                    return Ok(Hop::Retryable(RetryableFailure::Status {
                        status,
                        reason,
                        retry_after,
                        final_url: current_final.clone(),
                        diagnostics,
                    }));
                }
                return terminal(PageFetchError::HttpStatus { status, reason }, diagnostics);
            }
            let diagnostics = ErrorDiagnostics::from_response(content_type.as_deref(), None);
            let Some(accepted) = (rule.media)(url, &essence) else {
                let detail = if essence.is_empty() {
                    "missing Content-Type".to_string()
                } else {
                    essence
                };
                return terminal(PageFetchError::UnsupportedMediaType(detail), diagnostics);
            };
            if !headers.contains_key(CONTENT_ENCODING)
                && let Some(len) = header_str(&headers, "content-length")
                    .and_then(|v| v.trim().parse::<u64>().ok())
                && len > rule.limit as u64
            {
                return terminal(PageFetchError::BodyTooLarge, diagnostics);
            }
            let body = match read_body_limited(resp, rule.limit).await {
                Ok(body) => body,
                Err(BodyReadError::TooLarge) => {
                    return terminal(PageFetchError::BodyTooLarge, diagnostics);
                }
                Err(BodyReadError::Failed(message)) => return Err(message),
            };
            let response = PageResponse {
                final_url: url.clone(),
                status,
                content_type,
                body,
            };
            Ok(Hop::Done(Ok((response, accepted))))
        };
        match tokio::time::timeout(self.timeout, future).await {
            Ok(Ok(hop)) => hop,
            Ok(Err(message)) => Hop::Retryable(RetryableFailure::Request(message)),
            Err(_) => Hop::Retryable(RetryableFailure::Request(format!(
                "HTTP request timed out after {:?}",
                self.timeout
            ))),
        }
    }
}

/// Image media type rule: a recognized image media type, or an image file extension
/// when the server sent no specific type.
fn image_type(url: &Url, essence: &str) -> Option<(&'static str, &'static str)> {
    if let Some(image_type) = naming::recognized_image_media_type(essence) {
        return Some(image_type);
    }
    if !(essence.is_empty() || essence == "application/octet-stream") {
        return None;
    }
    let segment = url.path().rsplit('/').next().unwrap_or("");
    let (_, ext) = segment.rsplit_once('.')?;
    naming::image_type_for_extension(ext)
}

enum BodyReadError {
    TooLarge,
    Failed(String),
}

/// A response body read capped at a byte limit, retaining the bounded prefix when
/// the stream continues past the limit.
struct BoundedBody {
    bytes: Vec<u8>,
    exceeded: bool,
}

async fn read_body_prefix(
    mut response: reqwest::Response,
    limit: usize,
) -> Result<BoundedBody, BodyReadError> {
    let mut body = Vec::new();
    while let Some(chunk) = response
        .chunk()
        .await
        .map_err(|err| BodyReadError::Failed(format!("HTTP body read failed: {err}")))?
    {
        if body.len().saturating_add(chunk.len()) > limit {
            let keep = limit.saturating_sub(body.len());
            body.extend_from_slice(&chunk[..keep]);
            return Ok(BoundedBody {
                bytes: body,
                exceeded: true,
            });
        }
        body.extend_from_slice(&chunk);
    }
    Ok(BoundedBody {
        bytes: body,
        exceeded: false,
    })
}

async fn read_body_limited(
    response: reqwest::Response,
    limit: usize,
) -> Result<Vec<u8>, BodyReadError> {
    let read = read_body_prefix(response, limit).await?;
    if read.exceeded {
        Err(BodyReadError::TooLarge)
    } else {
        Ok(read.bytes)
    }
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

fn decode_with(encoding: &'static Encoding, bytes: &[u8]) -> String {
    let (decoded, _) = encoding.decode_without_bom_handling(bytes);
    decoded.into_owned()
}

/// Decode source Markdown bytes: BOM, else the HTTP charset parameter, else UTF-8.
pub(crate) fn decode_markdown(bytes: &[u8], content_type: Option<&str>) -> String {
    let declared = content_type
        .and_then(charset_from_content_type)
        .and_then(|label| Encoding::for_label(label.as_bytes()))
        .unwrap_or(encoding_rs::UTF_8);
    let (decoded, _, _) = declared.decode(bytes);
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

    #[tokio::test]
    async fn raised_page_delay_spaces_the_next_page_from_the_last_completion() {
        let scheduler = Arc::new(Scheduler::new(1, Duration::from_millis(10)));
        let url = Url::parse("http://example.com/robots.txt").unwrap();
        drop(scheduler.acquire(&url, RequestKind::Page).await);
        let completed = Instant::now();
        scheduler
            .raise_page_delay(&url, Duration::from_millis(300))
            .await;
        drop(scheduler.acquire(&url, RequestKind::Page).await);
        let spacing = completed.elapsed();
        assert!(
            spacing >= Duration::from_millis(290),
            "next page started {spacing:?} after the last completion"
        );
        // An asset request is not spaced.
        let started = Instant::now();
        drop(scheduler.acquire(&url, RequestKind::Asset).await);
        assert!(started.elapsed() < Duration::from_millis(200));

        // A lower raise keeps the larger delay. The pending start was set before the
        // raise, so complete one more page request and measure the spacing after it.
        scheduler
            .raise_page_delay(&url, Duration::from_millis(50))
            .await;
        drop(scheduler.acquire(&url, RequestKind::Page).await);
        let completed = Instant::now();
        drop(scheduler.acquire(&url, RequestKind::Page).await);
        let spacing = completed.elapsed();
        assert!(
            spacing >= Duration::from_millis(290),
            "a lower raise shortened page spacing to {spacing:?}"
        );
    }
}
