//! Playwright browser adapter and installer (browser feature only).

mod api;
mod driver;

use std::collections::HashMap;
use std::sync::{Arc, Mutex as StdMutex};
use std::time::{Duration, Instant};

use playwright_rs::protocol::ResponseObject;
use playwright_rs::server::channel_owner::ChannelOwner as _;
use playwright_rs::{
    Browser, BrowserContext, BrowserType, Error as PlaywrightError, GotoOptions, Playwright,
    Request, WaitUntil,
};
use tokio::sync::Mutex;
use url::Url;

pub(crate) use self::api::{BrowserBackend, BrowserCaptureData, BrowserError, BrowserFuture};
use crate::config::BrowserEngine;
use crate::error::{InstallError, InstallStage};
use crate::http::{RequestKind, Scheduler};
use crate::policy::{self, ChallengeHeader};
use crate::util::{is_html_media_type, media_type_essence};

/// Fixed internal post-load settle bound; on expiry the current DOM is captured.
const SETTLE_BOUND: Duration = Duration::from_millis(2_000);
/// DOM stability polling interval within the settle bound.
const SETTLE_POLL_INTERVAL: Duration = Duration::from_millis(100);
/// Fixed internal bound for starting the driver and launching the browser engine.
const LAUNCH_BOUND: Duration = Duration::from_secs(60);
/// Fixed internal bound for each non-navigation driver call (context/page creation,
/// DOM serialization, context and browser shutdown), so a hung renderer cannot hold
/// the capture lock, scheduler permit, and host gate forever.
const OPERATION_BOUND: Duration = Duration::from_secs(30);

/// Run a driver call under a time bound; expiry is a capture failure for `stage`.
async fn within<F: std::future::Future>(
    stage: &str,
    bound: Duration,
    call: F,
) -> Result<F::Output, BrowserError> {
    tokio::time::timeout(bound, call)
        .await
        .map_err(|_| BrowserError::CaptureFailed(format!("{stage}: timed out after {bound:?}")))
}

/// Run a driver call under the operation bound; expiry or a driver error is a capture
/// failure for `stage`.
async fn operation<T>(
    stage: &str,
    call: impl std::future::Future<Output = Result<T, PlaywrightError>>,
) -> Result<T, BrowserError> {
    within(stage, OPERATION_BOUND, call)
        .await?
        .map_err(|err| capture_failed(stage, err))
}

/// Lifecycle of the run's single driver and browser process.
enum State {
    /// Nothing launched yet (or closed).
    Idle,
    /// Driver and browser are running and reused for each capture (boxed: the
    /// Playwright handles are large and there is one per run).
    Ready(Box<Running>),
    /// Launch failed; later captures report the same error without retrying.
    Failed(BrowserError),
}

struct Running {
    playwright: Playwright,
    browser: Browser,
}

/// Lazy, serialized Playwright backend: one driver/browser process reused per run,
/// fresh context per capture.
pub(crate) struct PlaywrightBackend {
    engine: BrowserEngine,
    timeout: Duration,
    /// Held for a whole capture, which serializes captures on the one browser.
    state: Mutex<State>,
}

impl PlaywrightBackend {
    pub(crate) fn new(engine: BrowserEngine, timeout: Duration) -> Self {
        Self {
            engine,
            timeout,
            state: Mutex::new(State::Idle),
        }
    }

    async fn capture_inner(
        &self,
        url: &Url,
        scheduler: &Arc<Scheduler>,
    ) -> Result<BrowserCaptureData, BrowserError> {
        // Serialize browser captures; one browser process is reused sequentially.
        let mut state = self.state.lock().await;
        // Launch lazily before acquiring a scheduler permit so launch time does not hold one.
        let browser = match &*state {
            State::Ready(running) => running.browser.clone(),
            State::Failed(error) => return Err(error.clone()),
            State::Idle => match launch(self.engine).await {
                Ok((playwright, browser)) => {
                    *state = State::Ready(Box::new(Running {
                        playwright,
                        browser: browser.clone(),
                    }));
                    browser
                }
                Err(error) => {
                    *state = State::Failed(error.clone());
                    return Err(error);
                }
            },
        };
        // Hold one global permit and the source host gate from before navigation through DOM capture.
        let _permit = scheduler.acquire(url, RequestKind::Page).await;
        let context = operation("create context", browser.new_context()).await?;
        let result = capture_in_context(&context, url, self.timeout).await;
        let _ = within("close context", OPERATION_BOUND, context.close()).await;
        result
    }

    async fn close_inner(&self) {
        let mut state = self.state.lock().await;
        if let State::Ready(running) = std::mem::replace(&mut *state, State::Idle) {
            let Running {
                playwright,
                browser,
            } = *running;
            let _ = within("close browser", OPERATION_BOUND, browser.close()).await;
            stop_driver(playwright).await;
        }
    }
}

/// Start the driver and launch `engine`, each under the launch bound.
async fn launch(engine: BrowserEngine) -> Result<(Playwright, Browser), BrowserError> {
    let playwright = within(
        "start the Playwright driver",
        LAUNCH_BOUND,
        Playwright::launch(),
    )
    .await?
    .map_err(classify_driver_start_error)?;
    let browser_type = select_browser_type(&playwright, engine);
    let launched = within("launch browser engine", LAUNCH_BOUND, browser_type.launch())
        .await
        .and_then(|result| result.map_err(|err| classify_launch_error(engine, err)));
    match launched {
        Ok(browser) => Ok((playwright, browser)),
        Err(error) => {
            stop_driver(playwright).await;
            Err(error)
        }
    }
}

async fn stop_driver(playwright: Playwright) {
    let _ = within(
        "stop the Playwright driver",
        OPERATION_BOUND,
        playwright.shutdown(),
    )
    .await;
}

fn lock_navigation_responses(
    responses: &StdMutex<Vec<NavigationResponse>>,
) -> std::sync::MutexGuard<'_, Vec<NavigationResponse>> {
    match responses.lock() {
        Ok(guard) => guard,
        Err(poisoned) => poisoned.into_inner(),
    }
}

fn select_browser_type(playwright: &Playwright, engine: BrowserEngine) -> &BrowserType {
    match engine {
        BrowserEngine::Chromium => playwright.chromium(),
        BrowserEngine::Firefox => playwright.firefox(),
        BrowserEngine::WebKit => playwright.webkit(),
    }
}

fn classify_launch_error(engine: BrowserEngine, err: PlaywrightError) -> BrowserError {
    match err {
        PlaywrightError::BrowserNotInstalled { .. } => BrowserError::Missing,
        other => BrowserError::CaptureFailed(format!(
            "failed to launch browser engine '{engine}': {other}"
        )),
    }
}

/// No driver means nothing managed by `install-browser` is installed yet, which
/// `install-browser` fixes; any other driver start failure is a capture failure.
fn classify_driver_start_error(err: PlaywrightError) -> BrowserError {
    match err {
        PlaywrightError::ServerNotFound => BrowserError::Missing,
        other => {
            BrowserError::CaptureFailed(format!("failed to start the Playwright driver: {other}"))
        }
    }
}

fn capture_failed(stage: &str, err: PlaywrightError) -> BrowserError {
    BrowserError::CaptureFailed(format!("{stage}: {err}"))
}

/// Metadata for one main-frame document response observed during capture.
#[derive(Debug, Clone, PartialEq, Eq)]
struct NavigationResponse {
    url: String,
    status: u16,
    content_type: Option<String>,
    challenge_header: Option<ChallengeHeader>,
}

fn content_type_from_header_map(headers: &HashMap<String, String>) -> Option<String> {
    headers
        .iter()
        .find(|(name, _)| name.eq_ignore_ascii_case("content-type"))
        .map(|(_, value)| value.clone())
}

fn challenge_header_from_header_map(headers: &HashMap<String, String>) -> Option<ChallengeHeader> {
    policy::challenge_header_from_pairs(
        headers
            .iter()
            .map(|(name, value)| (name.as_str(), value.as_str())),
    )
}

fn headers_from_response_initializer(response: &ResponseObject) -> Vec<(String, String)> {
    let Some(headers) = response.initializer().get("headers") else {
        return Vec::new();
    };
    if let Some(entries) = headers.as_array() {
        return entries
            .iter()
            .filter_map(|header| {
                let name = header.get("name")?.as_str()?;
                let value = header.get("value")?.as_str()?;
                Some((name.to_string(), value.to_string()))
            })
            .collect();
    }
    if let Some(map) = headers.as_object() {
        return map
            .iter()
            .filter_map(|(name, value)| Some((name.clone(), value.as_str()?.to_string())))
            .collect();
    }
    Vec::new()
}

fn content_type_from_pairs(headers: &[(String, String)]) -> Option<String> {
    headers
        .iter()
        .find(|(name, _)| name.eq_ignore_ascii_case("content-type"))
        .map(|(_, value)| value.clone())
}

fn challenge_header_from_pairs(headers: &[(String, String)]) -> Option<ChallengeHeader> {
    policy::challenge_header_from_pairs(
        headers
            .iter()
            .map(|(name, value)| (name.as_str(), value.as_str())),
    )
}

fn is_main_frame_navigation_response(response: &ResponseObject) -> bool {
    let Some(request) = response
        .parent()
        .and_then(|parent| parent.as_any().downcast_ref::<Request>().cloned())
    else {
        return false;
    };
    request.is_navigation_request()
        && request
            .frame()
            .is_none_or(|frame| frame.parent_frame().is_none())
}

fn navigation_response_snapshot(response: &ResponseObject) -> Option<NavigationResponse> {
    if !is_main_frame_navigation_response(response) {
        return None;
    }
    let headers = headers_from_response_initializer(response);
    Some(NavigationResponse {
        url: response.url().to_string(),
        status: response.status(),
        content_type: content_type_from_pairs(&headers),
        challenge_header: challenge_header_from_pairs(&headers),
    })
}

fn urls_match_ignoring_fragment(left: &str, right: &str) -> bool {
    let left = left.split_once('#').map_or(left, |(base, _)| base);
    let right = right.split_once('#').map_or(right, |(base, _)| base);
    left == right
}

/// Select the navigation response that produced the page's current document.
fn select_final_navigation_response<'a>(
    responses: &'a [NavigationResponse],
    page_url: &str,
) -> Option<&'a NavigationResponse> {
    responses
        .iter()
        .rev()
        .find(|response| urls_match_ignoring_fragment(&response.url, page_url))
}

/// Resolve the response for the current document. History API URL changes
/// (pushState/replaceState) do not create a new response, so fall back to the latest
/// committed main-frame navigation response when the current URL no longer matches it.
fn select_current_document_response<'a>(
    responses: &'a [NavigationResponse],
    page_url: &str,
) -> Option<&'a NavigationResponse> {
    select_final_navigation_response(responses, page_url).or_else(|| responses.last())
}

/// Navigation disposition used to decide whether a tracked non-HTML response is a
/// file/download navigation rather than a page DOM capture.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum GotoDisposition {
    Succeeded,
    DownloadAborted,
    OtherError,
}

fn is_download_abort_error(err: &PlaywrightError) -> bool {
    let text = err.to_string().to_ascii_lowercase();
    text.contains("err_aborted") || text.contains("download is starting")
}

fn is_non_http_url_string(value: &str) -> bool {
    Url::parse(value)
        .map(|url| !matches!(url.scheme(), "http" | "https"))
        .unwrap_or(false)
}

/// Build non-DOM browser data from the last tracked main-frame response when navigation
/// aborted into a download, or from the current document response when it landed on a
/// non-HTTP viewer URL. Missing or HTML content types never produce non-DOM data (page
/// policy keeps handling them).
fn non_dom_browser_data(
    disposition: GotoDisposition,
    page_url: &str,
    responses: &[NavigationResponse],
) -> Option<BrowserCaptureData> {
    match disposition {
        GotoDisposition::DownloadAborted => {}
        GotoDisposition::Succeeded if is_non_http_url_string(page_url) => {}
        GotoDisposition::Succeeded | GotoDisposition::OtherError => return None,
    }
    let candidate = if disposition == GotoDisposition::DownloadAborted {
        responses.last()?
    } else {
        select_current_document_response(responses, page_url)?
    };
    let essence = candidate
        .content_type
        .as_deref()
        .map(media_type_essence)
        .unwrap_or_default();
    if essence.is_empty() || is_html_media_type(&essence) {
        return None;
    }
    let url = Url::parse(&candidate.url).ok()?;
    if !matches!(url.scheme(), "http" | "https") {
        return None;
    }
    Some(BrowserCaptureData {
        final_url: candidate.url.clone(),
        http_status: Some(candidate.status),
        content_type: candidate.content_type.clone(),
        challenge_header: candidate.challenge_header,
        dom: String::new(),
    })
}

/// Poll DOM serialization until it is stable, a navigation-induced transient error
/// clears, or `deadline` expires. On expiry after an earlier attempt, make one final
/// bounded serialization so DOM changes from the last polling interval are kept.
async fn serialize_settled_dom<F, Fut>(
    deadline: Instant,
    mut serialize: F,
) -> Result<String, BrowserError>
where
    F: FnMut() -> Fut,
    Fut: std::future::Future<Output = Result<String, PlaywrightError>>,
{
    let mut dom: Option<String> = None;
    let mut last_error: Option<BrowserError> = None;
    let mut first_attempt = true;
    // A deadline that already expired makes the first attempt final as well.
    let mut final_capture = deadline.saturating_duration_since(Instant::now()).is_zero();
    loop {
        let remaining = deadline.saturating_duration_since(Instant::now());
        if !first_attempt && remaining.is_zero() {
            // The deadline expired after an earlier poll: make one final bounded
            // serialization so DOM mutations during the last interval are kept.
            final_capture = true;
        }
        // Even if the network-idle wait consumed the whole settle bound, still make
        // one bounded serialization attempt so an available DOM is captured at expiry;
        // the final capture at expiry gets the same operation bound.
        let attempt_bound = if first_attempt || final_capture {
            OPERATION_BOUND
        } else {
            remaining.min(OPERATION_BOUND)
        };
        first_attempt = false;
        match within("serialize rendered DOM", attempt_bound, serialize()).await {
            Ok(Ok(next)) => {
                if dom.as_deref() == Some(next.as_str()) {
                    break;
                }
                dom = Some(next);
            }
            Ok(Err(err)) => {
                last_error = Some(capture_failed("serialize rendered DOM", err));
            }
            Err(err) => last_error = Some(err),
        }
        if final_capture {
            break;
        }
        let remaining = deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            continue;
        }
        tokio::time::sleep(remaining.min(SETTLE_POLL_INTERVAL)).await;
    }
    // Keep the last DOM obtained if a later serialization failed; only fail when no
    // DOM was ever available during the settle bound.
    dom.ok_or_else(|| {
        last_error.unwrap_or_else(|| {
            BrowserError::CaptureFailed(format!(
                "serialize rendered DOM: timed out after {SETTLE_BOUND:?}"
            ))
        })
    })
}

async fn capture_in_context(
    context: &BrowserContext,
    url: &Url,
    timeout: Duration,
) -> Result<BrowserCaptureData, BrowserError> {
    let page = operation("create page", context.new_page()).await?;

    // Track main-frame document responses across the initial navigation and any
    // post-load navigations that complete during the settle period.
    let tracked_responses: Arc<StdMutex<Vec<NavigationResponse>>> =
        Arc::new(StdMutex::new(Vec::new()));
    let handler_responses = Arc::clone(&tracked_responses);
    page.on_response(move |response| {
        if let Some(snapshot) = navigation_response_snapshot(&response) {
            lock_navigation_responses(&handler_responses).push(snapshot);
        }
        async move { Ok::<(), PlaywrightError>(()) }
    })
    .await
    .map_err(|err| capture_failed("subscribe to navigation responses", err))?;

    let goto_result = page
        .goto(
            url.as_str(),
            GotoOptions::new()
                .timeout(timeout)
                .wait_until(WaitUntil::Load),
        )
        .await;
    let goto_response = match goto_result {
        Ok(response) => response,
        Err(err) => {
            let disposition = if is_download_abort_error(&err) {
                GotoDisposition::DownloadAborted
            } else {
                GotoDisposition::OtherError
            };
            let responses = lock_navigation_responses(&tracked_responses).clone();
            if let Some(data) = non_dom_browser_data(disposition, &page.url(), &responses) {
                return Ok(data);
            }
            return Err(capture_failed("navigation through load failed", err));
        }
    };
    if let Some(response) = &goto_response {
        let mut guard = lock_navigation_responses(&tracked_responses);
        if guard.is_empty() {
            let headers = response.headers();
            guard.push(NavigationResponse {
                url: response.url().to_string(),
                status: response.status(),
                content_type: content_type_from_header_map(headers),
                challenge_header: challenge_header_from_header_map(headers),
            });
        }
    }

    // A non-HTTP viewer URL (for example Chromium's PDF viewer) after a tracked non-HTML
    // response yields the tracked response directly without serializing viewer DOM.
    if let Some(data) = non_dom_browser_data(
        GotoDisposition::Succeeded,
        &page.url(),
        &lock_navigation_responses(&tracked_responses),
    ) {
        return Ok(data);
    }

    // After load: wait for network idle and DOM stability up to the fixed settle bound.
    let deadline = Instant::now() + SETTLE_BOUND;
    let _ = tokio::time::timeout(
        deadline.saturating_duration_since(Instant::now()),
        page.wait_for_load_state(Some(WaitUntil::NetworkIdle)),
    )
    .await;
    let dom = serialize_settled_dom(deadline, || page.content()).await?;

    let page_url = page.url();
    let responses = lock_navigation_responses(&tracked_responses).clone();
    if let Some(data) = non_dom_browser_data(GotoDisposition::Succeeded, &page_url, &responses) {
        return Ok(data);
    }
    let final_response = select_current_document_response(&responses, &page_url);
    let final_url = if page_url.is_empty() {
        final_response
            .map(|response| response.url.clone())
            .unwrap_or_default()
    } else {
        page_url
    };
    let http_status = final_response.map(|response| response.status);
    let content_type = final_response.and_then(|response| response.content_type.clone());
    let challenge_header = final_response.and_then(|response| response.challenge_header);
    Ok(BrowserCaptureData {
        final_url,
        http_status,
        content_type,
        challenge_header,
        dom,
    })
}

impl BrowserBackend for PlaywrightBackend {
    fn engine(&self) -> BrowserEngine {
        self.engine
    }

    fn capture<'a>(
        &'a self,
        url: &'a Url,
        scheduler: &'a Arc<Scheduler>,
    ) -> BrowserFuture<'a, Result<BrowserCaptureData, BrowserError>> {
        Box::pin(self.capture_inner(url, scheduler))
    }

    fn close<'a>(&'a self) -> BrowserFuture<'a, ()> {
        Box::pin(async move { self.close_inner().await })
    }
}

/// Install the selected Playwright browser build, then run a headless launch smoke test.
///
/// Installer output streams to the process's stdout/stderr through Playwright.
///
/// ```no_run
/// # async fn example() -> Result<(), grubby_hands::InstallError> {
/// grubby_hands::install_browser(grubby_hands::BrowserEngine::Chromium).await
/// # }
/// ```
pub async fn install_browser(engine: BrowserEngine) -> Result<(), InstallError> {
    let names = [engine.as_str()];
    let installed = match playwright_rs::install_browsers(Some(&names)).await {
        // Release binaries carry no driver; fetch it into the user cache once.
        Err(PlaywrightError::ServerNotFound) => {
            driver::install().await.map_err(|message| InstallError {
                stage: InstallStage::Install,
                message: format!("failed to install the Playwright driver: {message}"),
            })?;
            playwright_rs::install_browsers(Some(&names)).await
        }
        other => other,
    };
    installed.map_err(|err| InstallError {
        stage: InstallStage::Install,
        message: format!("failed to install browser engine '{engine}': {err}"),
    })?;
    let playwright = Playwright::launch().await.map_err(|err| InstallError {
        stage: InstallStage::SmokeTest,
        message: format!(
            "playwright driver failed to start during the headless launch smoke test for '{engine}': {err}"
        ),
    })?;
    let browser_type = select_browser_type(&playwright, engine);
    match browser_type.launch().await {
        Ok(browser) => {
            let _ = browser.close().await;
            let _ = playwright.shutdown().await;
            Ok(())
        }
        Err(err) => {
            let _ = playwright.shutdown().await;
            Err(InstallError {
                stage: InstallStage::SmokeTest,
                message: format!(
                    "browser engine '{engine}' was installed but the headless launch smoke test failed: {err}. \
                     Check system library prerequisites (on Linux, system packages are not installed by this tool)."
                ),
            })
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn launch_error_classification_distinguishes_missing_engine() {
        let missing = PlaywrightError::BrowserNotInstalled {
            browser_name: "chromium".to_string(),
            message: "Executable doesn't exist".to_string(),
            playwright_version: "1.65.2".to_string(),
        };
        assert!(matches!(
            classify_launch_error(BrowserEngine::Chromium, missing),
            BrowserError::Missing
        ));
        let other = PlaywrightError::LaunchFailed("missing shared library".to_string());
        match classify_launch_error(BrowserEngine::Firefox, other) {
            BrowserError::CaptureFailed(message) => {
                assert!(message.contains("failed to launch browser engine"));
                assert!(message.contains("firefox"));
                assert!(message.contains("missing shared library"));
            }
            BrowserError::Missing => {
                panic!("an engine-present launch failure must not be classified as missing")
            }
        }
    }

    #[test]
    fn driver_start_classification_treats_missing_driver_as_missing_engine() {
        assert!(matches!(
            classify_driver_start_error(PlaywrightError::ServerNotFound),
            BrowserError::Missing
        ));
        match classify_driver_start_error(PlaywrightError::LaunchFailed("spawn failed".to_string()))
        {
            BrowserError::CaptureFailed(message) => {
                assert!(message.contains("failed to start the Playwright driver"));
                assert!(message.contains("spawn failed"));
            }
            BrowserError::Missing => {
                panic!("a driver that exists but fails to start is a capture failure")
            }
        }
    }

    #[tokio::test]
    async fn settle_expiry_still_captures_available_dom_after_network_idle_wait() {
        use std::sync::atomic::{AtomicUsize, Ordering};

        let calls = Arc::new(AtomicUsize::new(0));
        let calls_for_serialize = Arc::clone(&calls);
        let dom = serialize_settled_dom(Instant::now(), || {
            let calls = Arc::clone(&calls_for_serialize);
            async move {
                calls.fetch_add(1, Ordering::SeqCst);
                Ok::<String, PlaywrightError>("<html><body>current</body></html>".to_string())
            }
        })
        .await
        .expect("settle expiry must still serialize an available DOM");
        assert_eq!(dom, "<html><body>current</body></html>");
        assert_eq!(calls.load(Ordering::SeqCst), 1);
    }

    #[tokio::test]
    async fn settle_expiry_fails_when_no_dom_can_be_obtained() {
        let result = serialize_settled_dom(Instant::now(), || async {
            Err::<String, PlaywrightError>(PlaywrightError::LaunchFailed(
                "renderer gone".to_string(),
            ))
        })
        .await;
        match result {
            Err(BrowserError::CaptureFailed(message)) => {
                assert!(message.contains("serialize rendered DOM"), "{message}");
                assert!(message.contains("renderer gone"), "{message}");
            }
            other => panic!("expected a capture failure, got {other:?}"),
        }
    }

    #[tokio::test]
    async fn settle_expiry_after_snapshot_captures_late_dom_change() {
        use std::sync::atomic::{AtomicUsize, Ordering};

        let calls = Arc::new(AtomicUsize::new(0));
        let calls_for_serialize = Arc::clone(&calls);
        let deadline = Instant::now() + Duration::from_millis(80);
        let dom = serialize_settled_dom(deadline, || {
            let calls = Arc::clone(&calls_for_serialize);
            async move {
                let call = calls.fetch_add(1, Ordering::SeqCst);
                let snapshot = if call == 0 {
                    "<html><body>earlier</body></html>"
                } else {
                    "<html><body>late</body></html>"
                };
                Ok::<String, PlaywrightError>(snapshot.to_string())
            }
        })
        .await
        .expect("expiry must capture the newer DOM from the final serialization");
        assert_eq!(dom, "<html><body>late</body></html>");
        assert_eq!(
            calls.load(Ordering::SeqCst),
            2,
            "one initial poll plus one final capture at expiry"
        );
    }

    #[tokio::test]
    async fn settle_expiry_final_capture_error_keeps_last_obtained_dom() {
        use std::sync::atomic::{AtomicUsize, Ordering};

        let calls = Arc::new(AtomicUsize::new(0));
        let calls_for_serialize = Arc::clone(&calls);
        let deadline = Instant::now() + Duration::from_millis(80);
        let dom = serialize_settled_dom(deadline, || {
            let calls = Arc::clone(&calls_for_serialize);
            async move {
                if calls.fetch_add(1, Ordering::SeqCst) == 0 {
                    Ok("<html><body>earlier</body></html>".to_string())
                } else {
                    Err(PlaywrightError::LaunchFailed("renderer gone".to_string()))
                }
            }
        })
        .await
        .expect("a failed final capture must keep the last obtained DOM");
        assert_eq!(dom, "<html><body>earlier</body></html>");
        assert_eq!(
            calls.load(Ordering::SeqCst),
            2,
            "one initial poll plus one final capture at expiry"
        );
    }

    #[tokio::test]
    async fn settle_expiry_final_capture_recovers_from_transient_error() {
        use std::sync::atomic::{AtomicUsize, Ordering};

        let calls = Arc::new(AtomicUsize::new(0));
        let calls_for_serialize = Arc::clone(&calls);
        let deadline = Instant::now() + Duration::from_millis(80);
        let dom = serialize_settled_dom(deadline, || {
            let calls = Arc::clone(&calls_for_serialize);
            async move {
                if calls.fetch_add(1, Ordering::SeqCst) == 0 {
                    Err(PlaywrightError::LaunchFailed(
                        "page is navigating".to_string(),
                    ))
                } else {
                    Ok("<html><body>late</body></html>".to_string())
                }
            }
        })
        .await
        .expect("a transient error must clear at the final bounded capture");
        assert_eq!(dom, "<html><body>late</body></html>");
        assert_eq!(
            calls.load(Ordering::SeqCst),
            2,
            "one initial poll plus one final capture at expiry"
        );
    }

    #[tokio::test]
    async fn bounded_driver_calls_fail_instead_of_hanging() {
        let hung = within(
            "serialize rendered DOM",
            Duration::from_millis(20),
            std::future::pending::<()>(),
        )
        .await;
        match hung {
            Err(BrowserError::CaptureFailed(message)) => {
                assert!(message.contains("serialize rendered DOM"), "{message}");
                assert!(message.contains("timed out"), "{message}");
            }
            other => panic!("expected a bounded capture failure, got {other:?}"),
        }
        let ready = within("create page", Duration::from_secs(1), async { 7 }).await;
        assert!(matches!(ready, Ok(7)));
    }

    #[test]
    fn backend_is_send_and_sync() {
        fn assert_send_sync<T: Send + Sync>() {}
        assert_send_sync::<PlaywrightBackend>();
    }

    #[test]
    fn final_navigation_response_selection_matches_current_document() {
        let responses = vec![
            NavigationResponse {
                url: "https://example.com/initial".to_string(),
                status: 200,
                content_type: Some("text/html".to_string()),
                challenge_header: None,
            },
            NavigationResponse {
                url: "https://example.com/final".to_string(),
                status: 404,
                content_type: Some("text/html".to_string()),
                challenge_header: None,
            },
        ];
        let selected =
            select_final_navigation_response(&responses, "https://example.com/final").unwrap();
        assert_eq!(selected.status, 404);
        // Fragments do not change the document response.
        let selected =
            select_final_navigation_response(&responses, "https://example.com/final#section")
                .unwrap();
        assert_eq!(selected.url, "https://example.com/final");
        // A later response for the same document wins.
        let repeated = vec![
            NavigationResponse {
                url: "https://example.com/page".to_string(),
                status: 200,
                content_type: Some("text/html".to_string()),
                challenge_header: None,
            },
            NavigationResponse {
                url: "https://example.com/page".to_string(),
                status: 503,
                content_type: None,
                challenge_header: None,
            },
        ];
        assert_eq!(
            select_final_navigation_response(&repeated, "https://example.com/page")
                .unwrap()
                .status,
            503
        );
        // Non-response navigations (for example about:blank) have no matching response.
        assert!(select_final_navigation_response(&responses, "about:blank").is_none());
        // History API URL changes keep the latest committed document response.
        let pushstate_responses = vec![NavigationResponse {
            url: "https://example.com/app".to_string(),
            status: 200,
            content_type: Some("text/html".to_string()),
            challenge_header: None,
        }];
        let selected = select_current_document_response(
            &pushstate_responses,
            "https://example.com/dashboard/overview",
        )
        .unwrap();
        assert_eq!(selected.status, 200);
        assert_eq!(selected.url, "https://example.com/app");
        assert!(urls_match_ignoring_fragment(
            "http://127.0.0.1/a#one",
            "http://127.0.0.1/a#two"
        ));
        assert!(!urls_match_ignoring_fragment(
            "http://127.0.0.1/a",
            "http://127.0.0.1/b"
        ));
        let headers = HashMap::from([("Content-Type".to_string(), "text/plain".to_string())]);
        assert_eq!(
            content_type_from_header_map(&headers).as_deref(),
            Some("text/plain")
        );
    }

    #[tokio::test]
    #[ignore = "requires installed Playwright chromium; run `grubby-hands install-browser chromium` first"]
    async fn browser_capture_holds_scheduler_permit_and_host_gate() {
        use std::io::{Read as _, Write as _};
        use tokio::sync::oneshot;

        fn fixture_page() -> (Url, oneshot::Receiver<()>, std::thread::JoinHandle<()>) {
            let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("bind fixture");
            let addr = listener.local_addr().expect("fixture addr");
            let (tx, rx) = oneshot::channel();
            let handle = std::thread::spawn(move || {
                if let Ok((mut stream, _)) = listener.accept() {
                    let mut request = [0u8; 4096];
                    let _ = stream.read(&mut request);
                    let _ = tx.send(());
                    let body = "<!DOCTYPE html><html><head><title>Gate</title></head><body>\
                        <main><article><h1>Gate</h1><p>This page keeps mutating so the capture \
                        holds scheduler permits for a deterministic window.</p></article></main>\
                        <script>setInterval(function () { \
                        document.body.setAttribute('data-tick', String(Date.now())); \
                        }, 50);</script></body></html>";
                    let response = format!(
                        "HTTP/1.1 200 OK\r\nContent-Type: text/html; charset=utf-8\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                        body.len(),
                        body
                    );
                    let _ = stream.write_all(response.as_bytes());
                    let _ = stream.flush();
                }
            });
            (
                Url::parse(&format!("http://{addr}/page")).expect("fixture url"),
                rx,
                handle,
            )
        }

        let backend = Arc::new(PlaywrightBackend::new(
            BrowserEngine::Chromium,
            Duration::from_secs(10),
        ));

        // Host gate: with two global permits, a same-host acquire still waits for the capture.
        let scheduler = Arc::new(Scheduler::new(2, Duration::ZERO));
        let (url, arrived, server) = fixture_page();
        let capture_backend = Arc::clone(&backend);
        let capture_scheduler = Arc::clone(&scheduler);
        let capture_url = url.clone();
        let capture = tokio::spawn(async move {
            capture_backend
                .capture(&capture_url, &capture_scheduler)
                .await
                .map(|_| ())
                .map_err(|err| format!("{err:?}"))
        });
        arrived.await.expect("browser request arrived");
        let probe_start = Instant::now();
        let same_host_probe = {
            let scheduler = Arc::clone(&scheduler);
            let url = url.clone();
            tokio::spawn(async move {
                let permit = scheduler.acquire(&url, RequestKind::Page).await;
                drop(permit);
                Instant::now()
            })
        };
        tokio::time::sleep(Duration::from_millis(200)).await;
        assert!(
            !same_host_probe.is_finished(),
            "same-host acquire must wait for the held host gate"
        );
        let capture_result = capture.await.expect("capture task");
        assert!(capture_result.is_ok(), "capture failed: {capture_result:?}");
        let acquired = same_host_probe.await.expect("probe task");
        let elapsed = acquired.duration_since(probe_start);
        assert!(
            elapsed >= Duration::from_millis(1000),
            "host gate released too early: {elapsed:?}"
        );
        server.join().expect("fixture thread");

        // Global permit: with one permit, another host still waits for the capture to finish.
        let scheduler = Arc::new(Scheduler::new(1, Duration::ZERO));
        let (url, arrived, server) = fixture_page();
        let capture_backend = Arc::clone(&backend);
        let capture_scheduler = Arc::clone(&scheduler);
        let capture_url = url.clone();
        let capture = tokio::spawn(async move {
            capture_backend
                .capture(&capture_url, &capture_scheduler)
                .await
                .map(|_| ())
                .map_err(|err| format!("{err:?}"))
        });
        arrived.await.expect("browser request arrived");
        let probe_start = Instant::now();
        let other_host_url = Url::parse("http://example.invalid/other").expect("probe url");
        let other_host_probe = {
            let scheduler = Arc::clone(&scheduler);
            tokio::spawn(async move {
                let permit = scheduler.acquire(&other_host_url, RequestKind::Asset).await;
                drop(permit);
                Instant::now()
            })
        };
        tokio::time::sleep(Duration::from_millis(200)).await;
        assert!(
            !other_host_probe.is_finished(),
            "other-host acquire must wait for the global permit"
        );
        let capture_result = capture.await.expect("capture task");
        assert!(capture_result.is_ok(), "capture failed: {capture_result:?}");
        let acquired = other_host_probe.await.expect("probe task");
        let elapsed = acquired.duration_since(probe_start);
        assert!(
            elapsed >= Duration::from_millis(1000),
            "global permit released too early: {elapsed:?}"
        );
        server.join().expect("fixture thread");
        backend.close().await;
    }

    #[test]
    fn non_dom_browser_data_uses_last_tracked_response_for_download_abort() {
        let responses = vec![
            NavigationResponse {
                url: "https://example.com/start".to_string(),
                status: 302,
                content_type: Some("text/html; charset=utf-8".to_string()),
                challenge_header: None,
            },
            NavigationResponse {
                url: "https://example.com/files/doc.pdf".to_string(),
                status: 200,
                content_type: Some("application/pdf".to_string()),
                challenge_header: None,
            },
        ];
        let data = non_dom_browser_data(
            GotoDisposition::DownloadAborted,
            "https://example.com/start",
            &responses,
        )
        .expect("download abort uses final tracked file response");
        assert_eq!(data.final_url, "https://example.com/files/doc.pdf");
        assert_eq!(data.http_status, Some(200));
        assert!(data.dom.is_empty());
    }

    #[test]
    fn non_dom_browser_data_handles_download_abort_and_viewer_urls_for_c28() {
        let pdf_response = NavigationResponse {
            url: "https://example.com/files/doc.pdf".to_string(),
            status: 200,
            content_type: Some("application/pdf; charset=binary".to_string()),
            challenge_header: None,
        };
        let responses = vec![pdf_response.clone()];

        // goto download-abort error after tracked 200 application/pdf -> non-DOM outcome with HTTP response URL.
        let abort_err = PlaywrightError::ProtocolError(
            "net::ERR_ABORTED at https://example.com/files/doc.pdf".to_string(),
        );
        assert!(is_download_abort_error(&abort_err));
        let by_abort = non_dom_browser_data(
            GotoDisposition::DownloadAborted,
            "https://example.com/files/doc.pdf",
            &responses,
        )
        .expect("abort non-dom data");
        assert_eq!(by_abort.final_url, "https://example.com/files/doc.pdf");
        assert_eq!(by_abort.http_status, Some(200));
        assert!(by_abort.dom.is_empty());

        // Viewer page.url() on chrome-extension:// with tracked 200 application/pdf -> response.url, not extension URL.
        let by_viewer = non_dom_browser_data(
            GotoDisposition::Succeeded,
            "chrome-extension://mhjfbmdgcfjbbpaeojofohoefgiehjai/index.html",
            &responses,
        )
        .expect("viewer non-dom data");
        assert_eq!(by_viewer.final_url, "https://example.com/files/doc.pdf");
        assert!(urls_match_ignoring_fragment(
            &by_viewer.final_url,
            "https://example.com/files/doc.pdf"
        ));

        // Non-abort goto failure -> None (never turn ordinary navigation failure into refetch).
        assert!(
            non_dom_browser_data(
                GotoDisposition::OtherError,
                "https://example.com/files/doc.pdf",
                &responses
            )
            .is_none()
        );
        // Plain HTTP page URL on successful goto -> None.
        assert!(
            non_dom_browser_data(
                GotoDisposition::Succeeded,
                "https://example.com/files/doc.pdf",
                &responses
            )
            .is_none()
        );

        // Tracked non-2xx and challenge header flow through policy BEFORE NonHtmlSeed (fail before refetch).
        let not_found = vec![NavigationResponse {
            status: 404,
            ..pdf_response.clone()
        }];
        let data_404 = non_dom_browser_data(
            GotoDisposition::DownloadAborted,
            "https://example.com/files/doc.pdf",
            &not_found,
        )
        .unwrap();
        let err_404 = policy::validate_browser_data(data_404, true)
            .unwrap_err()
            .to_entry_error();
        assert_eq!(err_404.code, crate::error::EntryErrorCode::HttpStatus);
        assert_eq!(err_404.http_status, Some(404));

        let chal = vec![NavigationResponse {
            challenge_header: Some(ChallengeHeader {
                name: "cf-mitigated",
                value: "challenge",
            }),
            ..pdf_response.clone()
        }];
        let data_chal = non_dom_browser_data(
            GotoDisposition::DownloadAborted,
            "https://example.com/files/doc.pdf",
            &chal,
        )
        .unwrap();
        let err_chal = policy::validate_browser_data(data_chal, true)
            .unwrap_err()
            .to_entry_error();
        assert_eq!(err_chal.code, crate::error::EntryErrorCode::BotChallenge);

        // Tracked missing content type does NOT produce non-DOM data: page policy path keeps working.
        let no_ct = vec![NavigationResponse {
            content_type: None,
            ..pdf_response.clone()
        }];
        assert!(
            non_dom_browser_data(
                GotoDisposition::Succeeded,
                "chrome-extension://abc/viewer.html",
                &no_ct
            )
            .is_none()
        );
        let html_ct = vec![NavigationResponse {
            content_type: Some("text/html".to_string()),
            ..pdf_response
        }];
        assert!(
            non_dom_browser_data(
                GotoDisposition::DownloadAborted,
                "https://example.com/x",
                &html_ct
            )
            .is_none()
        );

        assert!(!is_download_abort_error(&PlaywrightError::LaunchFailed(
            "timeout".to_string()
        )));
    }
}
