//! Playwright browser adapter and installer (browser feature only).

use std::sync::Arc;
use std::time::{Duration, Instant};

use playwright_rs::{
    Browser, BrowserContext, BrowserType, Error as PlaywrightError, GotoOptions, Playwright,
    WaitUntil,
};
use tokio::sync::Mutex;
use url::Url;

use crate::browser_api::{BrowserBackend, BrowserCaptureData, BrowserError, BrowserFuture};
use crate::config::BrowserEngine;
use crate::error::{InstallError, InstallStage};
use crate::http::{RequestKind, Scheduler};

/// Fixed internal post-load settle bound; on expiry the current DOM is captured.
const SETTLE_BOUND: Duration = Duration::from_millis(2_000);
/// DOM stability polling interval within the settle bound.
const SETTLE_POLL_INTERVAL: Duration = Duration::from_millis(100);

struct BrowserState {
    playwright: Option<Playwright>,
    browser: Option<Browser>,
    launch_error: Option<BrowserError>,
}

/// Lazy, serialized Playwright backend: one driver/browser process reused per run,
/// fresh context per capture.
pub(crate) struct PlaywrightBackend {
    serial: Arc<Mutex<()>>,
    state: Mutex<BrowserState>,
}

impl PlaywrightBackend {
    pub(crate) fn new() -> Self {
        Self {
            serial: Arc::new(Mutex::new(())),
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
            match Playwright::launch().await {
                Ok(playwright) => state.playwright = Some(playwright),
                Err(err) => {
                    let error = BrowserError::CaptureFailed(format!(
                        "failed to start the Playwright driver: {err}"
                    ));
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
        match browser_type.launch().await {
            Ok(browser) => {
                state.browser = Some(browser);
                Ok(())
            }
            Err(err) => {
                let error = classify_launch_error(engine, err);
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
        let _serial = self.serial.clone().lock_owned().await;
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
        let context = browser
            .new_context()
            .await
            .map_err(|err| capture_failed("create context", err))?;
        let result = capture_in_context(&context, url, timeout).await;
        let _ = context.close().await;
        result
    }

    async fn close_inner(&self) {
        let mut state = self.state.lock().await;
        if let Some(browser) = state.browser.take() {
            let _ = browser.close().await;
        }
        if let Some(playwright) = state.playwright.take() {
            let _ = playwright.shutdown().await;
        }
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

fn capture_failed(stage: &str, err: PlaywrightError) -> BrowserError {
    BrowserError::CaptureFailed(format!("{stage}: {err}"))
}

async fn capture_in_context(
    context: &BrowserContext,
    url: &Url,
    timeout: Duration,
) -> Result<BrowserCaptureData, BrowserError> {
    let page = context
        .new_page()
        .await
        .map_err(|err| capture_failed("create page", err))?;
    let goto_result = page
        .goto(
            url.as_str(),
            GotoOptions::new()
                .timeout(timeout)
                .wait_until(WaitUntil::Load),
        )
        .await;
    let response = match goto_result {
        Ok(response) => response,
        Err(err) => return Err(capture_failed("navigation through load failed", err)),
    };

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
    let mut dom = match page.content().await {
        Ok(dom) => dom,
        Err(err) => return Err(capture_failed("serialize rendered DOM", err)),
    };
    loop {
        let now = Instant::now();
        if now >= deadline {
            break;
        }
        let sleep_for = (deadline - now).min(SETTLE_POLL_INTERVAL);
        tokio::time::sleep(sleep_for).await;
        if Instant::now() >= deadline {
            // Capture the current DOM one last time before continuing.
            if let Ok(latest) = page.content().await {
                dom = latest;
            }
            break;
        }
        match page.content().await {
            Ok(next) => {
                if next == dom {
                    break;
                }
                dom = next;
            }
            Err(_) => {
                // A DOM was already available; keep the last captured DOM.
                break;
            }
        }
    }

    let final_url = page.url();
    let http_status = response.as_ref().map(|resp| resp.status());
    let content_type = match response.as_ref() {
        Some(resp) => match resp.headers_array().await {
            Ok(headers) => headers
                .into_iter()
                .find(|header| header.name.eq_ignore_ascii_case("content-type"))
                .map(|header| header.value),
            Err(_) => None,
        },
        None => None,
    };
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
    let name = engine.as_str();
    playwright_rs::install_browsers(Some(&[name]))
        .await
        .map_err(|err| InstallError {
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
        assert!(matches!(
            classify_launch_error(BrowserEngine::Firefox, other),
            BrowserError::CaptureFailed(_)
        ));
    }

    #[test]
    fn backend_is_send_and_sync() {
        fn assert_send_sync<T: Send + Sync>() {}
        assert_send_sync::<PlaywrightBackend>();
    }
}
