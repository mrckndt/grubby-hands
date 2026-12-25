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

struct BrowserState {
    playwright: Option<Playwright>,
    browser: Option<Browser>,
    launch_error: Option<BrowserError>,
}

/// Lazy, serialized Playwright backend: one driver/browser process reused per run,
/// fresh context per capture.
pub(crate) struct PlaywrightBackend {
    serial: Mutex<()>,
    state: Mutex<BrowserState>,
}

impl PlaywrightBackend {
    pub(crate) fn new() -> Self {
        Self {
            serial: Mutex::new(()),
            state: Mutex::new(BrowserState {
                playwright: None,
                browser: None,
                launch_error: None,
            }),
        }
    }

    async fn ensure_browser(&self, engine: BrowserEngine) -> Result<(), BrowserError> {
        let mut state = self.state.lock().await;
        if state.browser.is_some() {
            return Ok(());
        }
        if let Some(err) = &state.launch_error {
            return Err(err.clone());
        }
        if state.playwright.is_none() {
            match within(
                "start the Playwright driver",
                LAUNCH_BOUND,
                Playwright::launch(),
            )
            .await
            {
                Ok(Ok(playwright)) => state.playwright = Some(playwright),
                Ok(Err(err)) => {
                    let error = classify_driver_start_error(err);
                    state.launch_error = Some(error.clone());
                    return Err(error);
                }
                Err(error) => {
                    state.launch_error = Some(error.clone());
                    return Err(error);
                }
            }
        }
        let Some(playwright) = state.playwright.as_ref() else {
            let error = BrowserError::CaptureFailed("Playwright driver is unavailable".to_string());
            state.launch_error = Some(error.clone());
            return Err(error);
        };
        let browser_type = select_browser_type(playwright, engine);
        let launched = within("launch browser engine", LAUNCH_BOUND, browser_type.launch())
            .await
            .and_then(|result| result.map_err(|err| classify_launch_error(engine, err)));
        match launched {
            Ok(browser) => {
                state.browser = Some(browser);
                Ok(())
            }
            Err(error) => {
                state.launch_error = Some(error.clone());
                Err(error)
            }
        }
    }

    async fn capture_inner(
        &self,
        url: &Url,
        engine: BrowserEngine,
        timeout: Duration,
        scheduler: &Arc<Scheduler>,
    ) -> Result<BrowserCaptureData, BrowserError> {
        // Serialize browser captures; one browser process is reused sequentially.
        let _serial = self.serial.lock().await;
        // Launch lazily before acquiring a scheduler permit so launch time does not hold one.
        self.ensure_browser(engine).await?;
        // Hold one global permit and the source host gate from before navigation through DOM capture.
        let _permit = scheduler.acquire(url, RequestKind::Page).await;

        let browser = {
            let state = self.state.lock().await;
            state
                .browser
                .clone()
                .ok_or_else(|| BrowserError::CaptureFailed("browser is not launched".to_string()))?
        };
        let context = within("create context", OPERATION_BOUND, browser.new_context())
            .await?
            .map_err(|err| capture_failed("create context", err))?;
        let result = capture_in_context(&context, url, timeout).await;
        let _ = within("close context", OPERATION_BOUND, context.close()).await;
        result
    }

    async fn close_inner(&self) {
        let mut state = self.state.lock().await;
        if let Some(browser) = state.browser.take() {
            let _ = within("close browser", OPERATION_BOUND, browser.close()).await;
        }
        if let Some(playwright) = state.playwright.take() {
            let _ = within(
                "stop the Playwright driver",
                OPERATION_BOUND,
                playwright.shutdown(),
            )
            .await;
        }
    }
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
}

fn content_type_from_header_map(headers: &HashMap<String, String>) -> Option<String> {
    headers
        .iter()
        .find(|(name, _)| name.eq_ignore_ascii_case("content-type"))
        .map(|(_, value)| value.clone())
}

fn content_type_from_response_initializer(response: &ResponseObject) -> Option<String> {
    let headers = response.initializer().get("headers")?;
    if let Some(entries) = headers.as_array() {
        return entries.iter().find_map(|header| {
            let name = header.get("name")?.as_str()?;
            if name.eq_ignore_ascii_case("content-type") {
                header.get("value")?.as_str().map(str::to_string)
            } else {
                None
            }
        });
    }
    if let Some(map) = headers.as_object() {
        return map.iter().find_map(|(name, value)| {
            if name.eq_ignore_ascii_case("content-type") {
                value.as_str().map(str::to_string)
            } else {
                None
            }
        });
    }
    None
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
    Some(NavigationResponse {
        url: response.url().to_string(),
        status: response.status(),
        content_type: content_type_from_response_initializer(response),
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

async fn capture_in_context(
    context: &BrowserContext,
    url: &Url,
    timeout: Duration,
) -> Result<BrowserCaptureData, BrowserError> {
    let page = within("create page", OPERATION_BOUND, context.new_page())
        .await?
        .map_err(|err| capture_failed("create page", err))?;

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
        Err(err) => return Err(capture_failed("navigation through load failed", err)),
    };
    if let Some(response) = &goto_response {
        let mut guard = lock_navigation_responses(&tracked_responses);
        if guard.is_empty() {
            guard.push(NavigationResponse {
                url: response.url().to_string(),
                status: response.status(),
                content_type: content_type_from_header_map(response.headers()),
            });
        }
    }

    // After load: wait for network idle and DOM stability up to the fixed settle bound.
    let deadline = Instant::now() + SETTLE_BOUND;
    let remaining = deadline.saturating_duration_since(Instant::now());
    if !remaining.is_zero() {
        let _ = tokio::time::timeout(
            remaining,
            page.wait_for_load_state(Some(WaitUntil::NetworkIdle)),
        )
        .await;
    }
    let mut dom = within("serialize rendered DOM", OPERATION_BOUND, page.content())
        .await?
        .map_err(|err| capture_failed("serialize rendered DOM", err))?;
    loop {
        let now = Instant::now();
        if now >= deadline {
            break;
        }
        let sleep_for = (deadline - now).min(SETTLE_POLL_INTERVAL);
        tokio::time::sleep(sleep_for).await;
        if Instant::now() >= deadline {
            // Capture the current DOM one last time before continuing.
            if let Ok(Ok(latest)) =
                within("serialize rendered DOM", OPERATION_BOUND, page.content()).await
            {
                dom = latest;
            }
            break;
        }
        match within("serialize rendered DOM", OPERATION_BOUND, page.content()).await {
            Ok(Ok(next)) => {
                if next == dom {
                    break;
                }
                dom = next;
            }
            Ok(Err(_)) | Err(_) => {
                // A DOM was already available; keep the last captured DOM.
                break;
            }
        }
    }

    let page_url = page.url();
    let responses = lock_navigation_responses(&tracked_responses).clone();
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
    Ok(BrowserCaptureData {
        final_url,
        http_status,
        content_type,
        dom,
    })
}

impl BrowserBackend for PlaywrightBackend {
    fn capture<'a>(
        &'a self,
        url: &'a Url,
        engine: BrowserEngine,
        timeout: Duration,
        scheduler: &'a Arc<Scheduler>,
    ) -> BrowserFuture<'a, Result<BrowserCaptureData, BrowserError>> {
        Box::pin(async move { self.capture_inner(url, engine, timeout, scheduler).await })
    }

    fn close<'a>(&'a self) -> BrowserFuture<'a, ()> {
        Box::pin(async move { self.close_inner().await })
    }
}

impl Default for PlaywrightBackend {
    fn default() -> Self {
        Self::new()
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
            },
            NavigationResponse {
                url: "https://example.com/final".to_string(),
                status: 404,
                content_type: Some("text/html".to_string()),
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
            },
            NavigationResponse {
                url: "https://example.com/page".to_string(),
                status: 503,
                content_type: None,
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

        let backend = Arc::new(PlaywrightBackend::new());

        // Host gate: with two global permits, a same-host acquire still waits for the capture.
        let scheduler = Arc::new(Scheduler::new(2, Duration::ZERO));
        let (url, arrived, server) = fixture_page();
        let capture_backend = Arc::clone(&backend);
        let capture_scheduler = Arc::clone(&scheduler);
        let capture_url = url.clone();
        let capture = tokio::spawn(async move {
            capture_backend
                .capture(
                    &capture_url,
                    BrowserEngine::Chromium,
                    Duration::from_secs(10),
                    &capture_scheduler,
                )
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
                .capture(
                    &capture_url,
                    BrowserEngine::Chromium,
                    Duration::from_secs(10),
                    &capture_scheduler,
                )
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
}
