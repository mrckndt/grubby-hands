//! Run orchestration: per-URL render-mode dispatch, extraction, images, and the
//! transient run report. Bundle files are assembled by [`crate::bundle`].

use std::ops::ControlFlow;
use std::path::PathBuf;
use std::sync::Arc;

use tokio::task::JoinSet;
use url::Url;

use crate::assets::process_images;
use crate::bundle::metadata::FetchInfo;
use crate::bundle::report::{CaptureEntry, CaptureReport, RunStart};
use crate::bundle::{
    CapturedPage, RawArtifact, TargetState, assemble_bundle, inspect_target,
    lock_destination_blocking,
};
use crate::config::{CaptureConfig, RenderMode, ValidUrl, validate_config};
use crate::error::{CaptureError, EntryError, EntryErrorCode, RunErrorCode, Warning, WarningCode};
use crate::extract::{ExtractedContent, extract_content, extract_markdown};
use crate::http::{HttpClient, PageFormat, PageResponse, Scheduler, decode_html, decode_markdown};
use crate::naming;
use crate::policy;

#[cfg(feature = "browser")]
use crate::browser::{BrowserBackend, BrowserCaptureData, BrowserError, PlaywrightBackend};
#[cfg(feature = "browser")]
use crate::bundle::metadata::RenderReason;
#[cfg(feature = "browser")]
use crate::config::BrowserEngine;

struct RunContext {
    http: HttpClient,
    scheduler: Arc<Scheduler>,
    destination: PathBuf,
    full: bool,
    render_mode: RenderMode,
    #[cfg(feature = "browser")]
    browser: Arc<dyn BrowserBackend>,
}

/// Execute a validated capture run.
pub(crate) async fn run_capture(
    urls: &[String],
    config: &CaptureConfig,
) -> Result<CaptureReport, CaptureError> {
    let validated = validate_config(urls, config).map_err(CaptureError::Config)?;
    let start = RunStart::now(&config.destination);

    let http = match HttpClient::new(config) {
        Ok(http) => http,
        Err(message) => return Err(start.failed(RunErrorCode::InternalError, message, Vec::new())),
    };

    let lock_dest = config.destination.clone();
    let locked = match tokio::task::spawn_blocking(move || lock_destination_blocking(&lock_dest))
        .await
    {
        Ok(Ok(locked)) => locked,
        Ok(Err(failure)) => return Err(start.failed(failure.code, failure.message, Vec::new())),
        Err(join_err) => {
            return Err(start.failed(
                RunErrorCode::InternalError,
                format!("destination lock task failed: {join_err}"),
                Vec::new(),
            ));
        }
    };
    let destination = locked.path.clone();

    let context = Arc::new(RunContext {
        http,
        scheduler: Arc::new(Scheduler::new(config.concurrency, config.delay)),
        destination: destination.clone(),
        full: config.full,
        render_mode: config.render_mode,
        #[cfg(feature = "browser")]
        browser: Arc::new(PlaywrightBackend::new(config.browser, config.timeout)),
    });

    // Preflight ownership checks under the destination lock, before any network work.
    let bundle_names: Vec<String> = validated
        .iter()
        .map(|url| naming::bundle_name_for_url(&url.parsed))
        .collect();
    let mut entries: Vec<Option<CaptureEntry>> = vec![None; validated.len()];
    for (idx, url) in validated.iter().enumerate() {
        if inspect_target(&destination, &bundle_names[idx], &url.normalized) == TargetState::Foreign
        {
            entries[idx] = Some(CaptureEntry::collision(url.original.clone()));
        }
    }

    let mut join_set: JoinSet<(usize, CaptureEntry)> = JoinSet::new();
    for ((idx, url), bundle_name) in validated.iter().enumerate().zip(bundle_names) {
        if entries[idx].is_some() {
            continue;
        }
        let job = Job {
            ctx: Arc::clone(&context),
            url: url.clone(),
            bundle_name,
        };
        join_set.spawn(async move { (idx, job.run().await) });
    }

    let mut run_failure: Option<(RunErrorCode, String)> = None;
    while let Some(joined) = join_set.join_next().await {
        match joined {
            Ok((idx, entry)) => entries[idx] = Some(entry),
            Err(join_err) => {
                run_failure = Some((
                    RunErrorCode::InternalError,
                    format!("URL capture task failed unexpectedly: {join_err}"),
                ));
                join_set.abort_all();
                break;
            }
        }
    }
    if run_failure.is_some() {
        drain_completed_outcomes(&mut join_set, &mut entries).await;
    }

    #[cfg(feature = "browser")]
    context.browser.close().await;

    let finalized: Vec<CaptureEntry> = entries.into_iter().flatten().collect();
    if let Some((code, message)) = run_failure {
        return Err(start.failed(code, message, finalized));
    }
    if finalized.len() != validated.len() {
        return Err(start.failed(
            RunErrorCode::InternalError,
            "internal error: missing per-URL outcomes",
            finalized,
        ));
    }
    Ok(start.completed(finalized))
}

async fn drain_completed_outcomes(
    join_set: &mut JoinSet<(usize, CaptureEntry)>,
    entries: &mut [Option<CaptureEntry>],
) {
    while let Some(joined) = join_set.join_next().await {
        if let Ok((idx, entry)) = joined {
            entries[idx] = Some(entry);
        }
    }
}

/// One URL's capture within a run.
struct Job {
    ctx: Arc<RunContext>,
    url: ValidUrl,
    bundle_name: String,
}

impl Job {
    async fn run(&self) -> CaptureEntry {
        match self.ctx.render_mode {
            RenderMode::Never => self.http_only().await,
            #[cfg(feature = "browser")]
            RenderMode::Auto => self.auto().await,
            #[cfg(feature = "browser")]
            RenderMode::Always => self.forced().await,
            // HTTP-only builds never render; `validate_config` rejects `Always` there.
            #[cfg(not(feature = "browser"))]
            RenderMode::Auto | RenderMode::Always => self.http_only().await,
        }
    }

    /// A failed entry that reports a previous owned bundle as retained.
    fn failure(&self, final_url: Option<String>, error: EntryError) -> CaptureEntry {
        let ctx = &self.ctx;
        match inspect_target(&ctx.destination, &self.bundle_name, &self.url.normalized) {
            TargetState::Owned { warnings } => CaptureEntry::failed_retained(
                self.url.original.clone(),
                final_url,
                self.bundle_name.clone(),
                warnings,
                error,
            ),
            TargetState::Absent | TargetState::Foreign => {
                CaptureEntry::failed(self.url.original.clone(), final_url, error)
            }
        }
    }

    /// Fetch the page over HTTP. An HTML page continues decoded, with whether it looks
    /// like a JS shell; a fetch failure or a Markdown page (never rendered) is finished
    /// here.
    async fn fetch_http(&self) -> ControlFlow<CaptureEntry, (PageResponse, String, bool)> {
        let (page, format) = match self
            .ctx
            .http
            .fetch_page(&self.ctx.scheduler, &self.url.parsed)
            .await
        {
            Ok(fetched) => fetched,
            Err(failure) => {
                return ControlFlow::Break(
                    self.failure(failure.final_url, failure.error.to_entry_error()),
                );
            }
        };
        if format == PageFormat::Markdown {
            return ControlFlow::Break(self.markdown_page(page).await);
        }
        let decoded = decode_html(&page.body, page.content_type.as_deref());
        let shell = policy::detect_js_shell(&decoded);
        ControlFlow::Continue((page, decoded, shell))
    }

    /// Bundle source Markdown served by the site.
    async fn markdown_page(&self, page: PageResponse) -> CaptureEntry {
        let source = decode_markdown(&page.body, page.content_type.as_deref());
        let unusable = EntryError::new(
            EntryErrorCode::NoUsableContent,
            "the served Markdown has no usable content",
        );
        let extracted = extract_markdown(&source, &page.final_url);
        match self.require_usable(extracted, &page.final_url, unusable) {
            Ok(extracted) => {
                self.http_bundle(page, RawArtifact::markdown, extracted, Vec::new())
                    .await
            }
            Err(entry) => entry,
        }
    }

    async fn http_only(&self) -> CaptureEntry {
        let (page, decoded, shell) = match self.fetch_http().await {
            ControlFlow::Continue(fetched) => fetched,
            ControlFlow::Break(entry) => return entry,
        };
        if !shell {
            return self.http_page(page, &decoded).await;
        }
        self.http_fallback(
            page,
            &decoded,
            EntryError::new(
                EntryErrorCode::RenderRequired,
                "page looks like a JavaScript shell, rendering is disabled, and the HTTP HTML did not yield usable Markdown",
            ),
            Warning::new(
                WarningCode::RenderSkipped,
                "page looks like a JavaScript shell, but rendering is disabled; kept Markdown from the HTTP HTML",
            ),
        )
        .await
    }

    #[cfg(feature = "browser")]
    async fn auto(&self) -> CaptureEntry {
        let (page, decoded, shell) = match self.fetch_http().await {
            ControlFlow::Continue(fetched) => fetched,
            ControlFlow::Break(entry) => return entry,
        };
        if !shell {
            return self.http_page(page, &decoded).await;
        }
        match self.capture_browser().await {
            Ok(data) => self.browser_page(data, RenderReason::JsShell).await,
            Err(error) => {
                let warning = Warning::new(
                    WarningCode::RenderFallbackFailed,
                    format!(
                        "automatic browser rendering failed ({}); kept usable Markdown from the HTTP HTML",
                        error.code
                    ),
                );
                self.http_fallback(page, &decoded, error, warning).await
            }
        }
    }

    #[cfg(feature = "browser")]
    async fn forced(&self) -> CaptureEntry {
        match self.capture_browser().await {
            Ok(data) => self.browser_page(data, RenderReason::Forced).await,
            Err(error) => self.failure(None, error),
        }
    }

    /// Bundle a non-shell HTTP page.
    async fn http_page(&self, page: PageResponse, decoded: &str) -> CaptureEntry {
        let unusable = EntryError::new(
            EntryErrorCode::NoUsableContent,
            "extraction produced no usable Markdown content",
        );
        match self.extract(decoded, &page.final_url, unusable) {
            Ok(extracted) => {
                self.http_bundle(page, RawArtifact::html, extracted, Vec::new())
                    .await
            }
            Err(entry) => entry,
        }
    }

    /// Keep a JS-shell page's HTTP HTML when it still yields usable Markdown, recording
    /// `warning`; otherwise fail with `error`.
    async fn http_fallback(
        &self,
        page: PageResponse,
        decoded: &str,
        error: EntryError,
        warning: Warning,
    ) -> CaptureEntry {
        match self.extract(decoded, &page.final_url, error) {
            Ok(extracted) => {
                self.http_bundle(page, RawArtifact::html, extracted, vec![warning])
                    .await
            }
            Err(entry) => entry,
        }
    }

    /// Bundle an HTTP response, saving its body through `raw`.
    async fn http_bundle(
        &self,
        page: PageResponse,
        raw: fn(Vec<u8>) -> RawArtifact,
        extracted: ExtractedContent,
        warnings: Vec<Warning>,
    ) -> CaptureEntry {
        self.bundle(CapturedPage {
            final_url: naming::normalized_url_string(&page.final_url),
            fetch: FetchInfo::http(),
            http_status: Some(page.status),
            raw: raw(page.body),
            extracted,
            warnings,
        })
        .await
    }

    #[cfg(feature = "browser")]
    async fn capture_browser(&self) -> Result<BrowserCaptureData, EntryError> {
        let browser = &self.ctx.browser;
        browser
            .capture(&self.url.parsed, &self.ctx.scheduler)
            .await
            .map_err(|error| browser_error_entry(browser.engine(), &error))
    }

    /// Validate a browser capture like an HTTP response, then bundle its DOM.
    #[cfg(feature = "browser")]
    async fn browser_page(
        &self,
        data: BrowserCaptureData,
        render_reason: RenderReason,
    ) -> CaptureEntry {
        let valid = match policy::validate_browser_data(data) {
            Ok(valid) => valid,
            Err(failure) => return self.failure(failure.final_url, failure.error.to_entry_error()),
        };
        let unusable = EntryError::new(
            EntryErrorCode::NoUsableContent,
            "rendered DOM yielded no usable Markdown content",
        );
        let extracted = match self.extract(&valid.dom, &valid.final_url, unusable) {
            Ok(extracted) => extracted,
            Err(entry) => return entry,
        };
        self.bundle(CapturedPage {
            final_url: naming::normalized_url_string(&valid.final_url),
            fetch: FetchInfo::browser(self.ctx.browser.engine(), render_reason),
            http_status: valid.http_status,
            raw: RawArtifact::html(valid.dom.into_bytes()),
            extracted,
            warnings: Vec::new(),
        })
        .await
    }

    /// Extract usable content from `html`, or fail the entry with `unusable`.
    fn extract(
        &self,
        html: &str,
        final_url: &Url,
        unusable: EntryError,
    ) -> Result<ExtractedContent, CaptureEntry> {
        self.require_usable(
            extract_content(html, final_url, self.ctx.full),
            final_url,
            unusable,
        )
    }

    /// `extracted` when it is usable, or the entry failed at `final_url` with `unusable`.
    fn require_usable(
        &self,
        extracted: ExtractedContent,
        final_url: &Url,
        unusable: EntryError,
    ) -> Result<ExtractedContent, CaptureEntry> {
        if extracted.usable {
            Ok(extracted)
        } else {
            Err(self.failure(Some(naming::normalized_url_string(final_url)), unusable))
        }
    }

    /// Resolve images, then assemble and commit the bundle.
    async fn bundle(&self, page: CapturedPage) -> CaptureEntry {
        let ctx = &self.ctx;
        let images = process_images(&page.extracted.content, &ctx.http, &ctx.scheduler).await;
        let final_url = page.final_url.clone();
        assemble_bundle(&ctx.destination, &self.bundle_name, &self.url, page, images)
            .unwrap_or_else(|error| self.failure(Some(final_url), error))
    }
}

#[cfg(feature = "browser")]
fn browser_error_entry(engine: BrowserEngine, error: &BrowserError) -> EntryError {
    match error {
        BrowserError::Missing => EntryError::new(
            EntryErrorCode::BrowserMissing,
            format!(
                "browser engine '{engine}' is not installed; run `grubby-hands install-browser {engine}`"
            ),
        ),
        BrowserError::CaptureFailed(detail) => EntryError::new(
            EntryErrorCode::BrowserCaptureFailed,
            format!(
                "browser capture failed for engine '{engine}': {detail}; check system prerequisites and rerun `grubby-hands install-browser {engine}` if needed"
            ),
        ),
    }
}

#[cfg(test)]
mod outcome_tests {
    use super::*;
    use crate::bundle::report::CaptureEntry;
    use crate::error::EntryErrorCode;

    #[tokio::test]
    async fn drain_records_completed_entries_after_abort() {
        let mut join_set: JoinSet<(usize, CaptureEntry)> = JoinSet::new();
        let (tx, rx) = tokio::sync::oneshot::channel();
        join_set.spawn(async move {
            let _ = tx.send(());
            (
                1usize,
                CaptureEntry::failed(
                    "https://example.com/done",
                    None,
                    EntryError::new(EntryErrorCode::NoUsableContent, "done"),
                ),
            )
        });
        rx.await.expect("completed task signalled");
        tokio::task::yield_now().await;
        join_set.spawn(async {
            tokio::time::sleep(std::time::Duration::from_secs(60)).await;
            (
                0usize,
                CaptureEntry::failed(
                    "https://example.com/pending",
                    None,
                    EntryError::new(EntryErrorCode::NoUsableContent, "pending"),
                ),
            )
        });
        join_set.abort_all();

        let mut entries: Vec<Option<CaptureEntry>> = vec![None, None];
        drain_completed_outcomes(&mut join_set, &mut entries).await;
        assert!(entries[0].is_none(), "aborted task must not contribute");
        let done = entries[1].as_ref().expect("completed task entry preserved");
        assert_eq!(done.source_url, "https://example.com/done");
        assert_eq!(done.status, crate::error::EntryStatus::Failed);
    }
}

#[cfg(all(test, feature = "browser"))]
mod tests {
    use super::*;
    use crate::browser::BrowserFuture;
    use crate::policy::MAX_DOM_BYTES;
    use std::fs;
    use std::io::{Read, Write};
    use std::time::Duration;

    struct FakeBrowser {
        result: Result<BrowserCaptureData, BrowserError>,
    }

    impl BrowserBackend for FakeBrowser {
        fn engine(&self) -> BrowserEngine {
            BrowserEngine::Chromium
        }

        fn capture<'a>(
            &'a self,
            _url: &'a Url,
            _scheduler: &'a Arc<Scheduler>,
        ) -> BrowserFuture<'a, Result<BrowserCaptureData, BrowserError>> {
            let result = self.result.clone();
            Box::pin(async move { result })
        }

        fn close<'a>(&'a self) -> BrowserFuture<'a, ()> {
            Box::pin(async {})
        }
    }

    fn fake_job(
        destination: PathBuf,
        render_mode: RenderMode,
        result: Result<BrowserCaptureData, BrowserError>,
        url: &str,
        bundle_name: &str,
    ) -> Job {
        let config = CaptureConfig::new(&destination)
            .with_delay(Duration::ZERO)
            .with_retries(0)
            .with_timeout(Duration::from_secs(5));
        let ctx = RunContext {
            http: HttpClient::new(&config).expect("test HTTP client"),
            scheduler: Arc::new(Scheduler::new(1, Duration::ZERO)),
            destination,
            full: false,
            render_mode,
            browser: Arc::new(FakeBrowser { result }),
        };
        Job {
            ctx: Arc::new(ctx),
            url: valid_url(url),
            bundle_name: bundle_name.to_string(),
        }
    }

    fn valid_url(raw: &str) -> ValidUrl {
        let parsed = naming::parse_http_url(raw).expect("valid test URL");
        let normalized = naming::normalized_url_string(&parsed);
        ValidUrl {
            original: raw.to_string(),
            parsed,
            normalized,
        }
    }

    fn serve_html_once(body: String) -> (String, std::thread::JoinHandle<()>) {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("bind fixture");
        let port = listener.local_addr().expect("fixture addr").port();
        let handle = std::thread::spawn(move || {
            if let Ok((mut stream, _)) = listener.accept() {
                let mut request = [0u8; 4096];
                let _ = stream.read(&mut request);
                let response = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: text/html; charset=utf-8\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                    body.len(),
                    body
                );
                let _ = stream.write_all(response.as_bytes());
                let _ = stream.flush();
            }
        });
        (format!("http://127.0.0.1:{port}/page"), handle)
    }

    fn shell_usable_html() -> String {
        "<!DOCTYPE html><html><head><title>Shell</title></head><body>\
         <div id=\"root\"></div><script src=\"/app.js\"></script>\
         <p>Fallback paragraph with short meaningful prose.</p></body></html>"
            .to_string()
    }

    fn shell_unusable_html() -> String {
        "<!DOCTYPE html><html><head><title>Shell</title></head><body>\
         <div id=\"root\"></div><script src=\"/app.js\"></script></body></html>"
            .to_string()
    }

    fn test_destination(label: &str) -> PathBuf {
        PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("target/tmp/unit-pipeline")
            .join(format!("{label}-{}", std::process::id()))
    }

    #[tokio::test]
    async fn fake_browser_launch_failure_reports_browser_capture_failed_without_fallback() {
        let launch_failure = Err(BrowserError::CaptureFailed(
            "failed to launch browser engine 'chromium': missing shared library".to_string(),
        ));

        // Forced mode: launch failure is a failed browser_capture_failed entry.
        let dest = test_destination("forced-launch-failure");
        let job = fake_job(
            dest.clone(),
            RenderMode::Always,
            launch_failure.clone(),
            "https://example.com/page",
            "example.com-page-00000000",
        );
        let entry = job.forced().await;
        assert_eq!(entry.status, crate::error::EntryStatus::Failed);
        assert_eq!(entry.bundle, None);
        let error = entry.error.expect("failed entry error");
        assert_eq!(error.code, EntryErrorCode::BrowserCaptureFailed);
        assert!(error.message.contains("chromium"));
        assert!(error.message.contains("prerequisites"));
        assert!(
            error
                .message
                .contains("grubby-hands install-browser chromium")
        );

        // Auto mode with unusable HTTP fallback: same hard browser_capture_failed error.
        let (url, server) = serve_html_once(shell_unusable_html());
        let dest = test_destination("auto-unusable-launch-failure");
        let job = fake_job(
            dest.clone(),
            RenderMode::Auto,
            launch_failure.clone(),
            &url,
            "127.0.0.1-page-00000000",
        );
        let entry = job.auto().await;
        server.join().expect("fixture thread");
        assert_eq!(entry.status, crate::error::EntryStatus::Failed);
        assert_eq!(entry.bundle, None);
        let error = entry.error.expect("failed entry error");
        assert_eq!(error.code, EntryErrorCode::BrowserCaptureFailed);
        assert!(error.message.contains("chromium"));
        assert!(error.message.contains("prerequisites"));
        assert!(!dest.exists());

        // Auto mode with usable HTTP HTML: launch failure falls back to the HTTP bundle.
        let (url, server) = serve_html_once(shell_usable_html());
        let dest = test_destination("auto-usable-launch-failure");
        let _ = fs::remove_dir_all(&dest);
        fs::create_dir_all(&dest).expect("create test destination");
        let job = fake_job(
            dest.clone(),
            RenderMode::Auto,
            launch_failure,
            &url,
            "127.0.0.1-page-00000000",
        );
        let entry = job.auto().await;
        server.join().expect("fixture thread");
        assert_eq!(entry.status, crate::error::EntryStatus::Partial);
        assert_eq!(entry.error, None);
        assert_eq!(entry.warnings, 1);
        let bundle = dest.join(entry.bundle.as_deref().expect("bundle path"));
        let metadata = read_json(&bundle.join("metadata.json"));
        assert_eq!(metadata["fetch"]["mode"], "http");
        assert_eq!(metadata["warnings"][0]["code"], "render_fallback_failed");
        let _ = fs::remove_dir_all(&dest);
    }

    #[tokio::test]
    async fn fake_browser_validation_hard_failures_do_not_fall_back_to_http_in_auto() {
        let oversized = "x".repeat(MAX_DOM_BYTES + 1);
        let cases = [
            (
                data("data:text/html,hello", Some(200), None, "<p>x</p>"),
                EntryErrorCode::NonHttpUrl,
                None,
            ),
            (
                data(
                    "https://user:pass@example.com/x",
                    Some(200),
                    Some("text/html"),
                    "<p>x</p>",
                ),
                EntryErrorCode::CredentialsInUrl,
                None,
            ),
            (
                data(
                    "https://example.com/big",
                    Some(200),
                    Some("text/html"),
                    &oversized,
                ),
                EntryErrorCode::BodyTooLarge,
                None,
            ),
            (
                data(
                    "https://example.com/missing",
                    Some(404),
                    Some("text/html"),
                    "<p>not found</p>",
                ),
                EntryErrorCode::HttpStatus,
                Some(404),
            ),
            (
                data(
                    "https://example.com/plain",
                    Some(200),
                    Some("text/plain"),
                    "text",
                ),
                EntryErrorCode::UnsupportedMediaType,
                None,
            ),
            (
                data(
                    "https://example.com/empty",
                    Some(200),
                    Some("text/html"),
                    "<html><body></body></html>",
                ),
                EntryErrorCode::NoUsableContent,
                None,
            ),
        ];

        for (idx, (browser_data, expected_code, expected_status)) in cases.into_iter().enumerate() {
            let (url, server) = serve_html_once(shell_usable_html());
            let dest = test_destination(&format!("auto-hard-failure-{idx}"));
            let _ = fs::remove_dir_all(&dest);
            let job = fake_job(
                dest.clone(),
                RenderMode::Auto,
                Ok(browser_data),
                &url,
                "127.0.0.1-page-00000000",
            );
            let entry = job.auto().await;
            server.join().expect("fixture thread");
            assert_eq!(
                entry.status,
                crate::error::EntryStatus::Failed,
                "case {idx}: {entry:?}"
            );
            assert_eq!(entry.bundle, None, "case {idx}");
            assert!(!entry.retained, "case {idx}");
            assert_eq!(entry.warnings, 0, "case {idx}");
            let error = entry.error.expect("failed entry error");
            assert_eq!(error.code, expected_code, "case {idx}");
            assert_eq!(error.http_status, expected_status, "case {idx}");
            assert!(!dest.exists(), "case {idx} must not create a bundle");
        }
    }

    fn read_json(path: &std::path::Path) -> serde_json::Value {
        let text = fs::read_to_string(path).expect("read metadata json");
        serde_json::from_str(&text).expect("parse metadata json")
    }

    fn data(
        final_url: &str,
        status: Option<u16>,
        content_type: Option<&str>,
        dom: &str,
    ) -> BrowserCaptureData {
        BrowserCaptureData {
            final_url: final_url.to_string(),
            http_status: status,
            content_type: content_type.map(str::to_string),
            dom: dom.to_string(),
        }
    }

    #[test]
    fn browser_error_messages_name_engine_and_install_command() {
        let missing = browser_error_entry(BrowserEngine::Firefox, &BrowserError::Missing);
        assert_eq!(missing.code, EntryErrorCode::BrowserMissing);
        assert!(
            missing
                .message
                .contains("grubby-hands install-browser firefox")
        );
        let failed = browser_error_entry(
            BrowserEngine::Chromium,
            &BrowserError::CaptureFailed("navigation timed out".to_string()),
        );
        assert_eq!(failed.code, EntryErrorCode::BrowserCaptureFailed);
        assert!(failed.message.contains("chromium"));
        assert!(
            failed
                .message
                .contains("grubby-hands install-browser chromium")
        );
        assert!(failed.message.contains("prerequisites"));
        assert!(failed.message.contains("navigation timed out"));
    }
}
