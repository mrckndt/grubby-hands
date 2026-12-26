//! Run orchestration: per-URL render-mode dispatch, extraction, images, level-by-level
//! Link Following with its deferred bundle commit, and the transient run report.
//! Bundle files are assembled by [`crate::bundle`].

use std::ops::{ControlFlow, Range};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use tokio::task::JoinSet;
use url::Url;

use crate::assets::process_images;
use crate::bundle::metadata::{DiscoveredPage, FetchInfo};
use crate::bundle::report::{CaptureEntry, CaptureReport, RunStart};
use crate::bundle::{
    CapturedPage, RawArtifact, StagedBundle, TargetState, inspect_target,
    lock_destination_blocking, stage_bundle,
};
use crate::config::{CaptureConfig, RenderMode, ValidUrl, validate_config};
use crate::error::{
    CaptureError, EntryError, EntryErrorCode, ErrorDiagnostics, RunErrorCode, Warning, WarningCode,
};
use crate::extract::{ExtractedContent, extract_content, extract_markdown};
use crate::follow::{
    CapturedIndex, Link, ListedPage, Scope, Selection, discovered_list, is_followable, page_links,
};
use crate::http::{HttpClient, PageFormat, PageResponse, Scheduler, decode_html, decode_markdown};
use crate::naming;
use crate::policy;
use crate::robots::RobotsCache;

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

/// One page of a run: Seed URLs first, then Discovered URLs in selection order.
struct RunPage {
    url: ValidUrl,
    bundle_name: String,
    depth: u32,
    /// `source_url` of the entry whose page first linked here; `None` for seeds.
    discovered_from: Option<String>,
    state: PageState,
}

enum PageState {
    /// Not captured yet.
    Pending,
    /// Final: failed, or committed by a run that does not follow links.
    Done(Box<CaptureEntry>),
    /// Usable and staged, waiting for its Discovered List and commit.
    Staged {
        bundle: Box<StagedBundle>,
        links: Vec<Link>,
    },
    /// A Discovered URL whose final URL an earlier page of the run already captured.
    Duplicate,
}

impl RunPage {
    fn new(url: ValidUrl, depth: u32, discovered_from: Option<String>) -> Self {
        let bundle_name = naming::bundle_name_for_url(&url.parsed);
        Self {
            url,
            bundle_name,
            depth,
            discovered_from,
            state: PageState::Pending,
        }
    }

    /// Fail the page at once when its target is foreign: ownership is checked under
    /// the destination lock before any network work for it.
    fn preflight(&mut self, destination: &Path) {
        if inspect_target(destination, &self.bundle_name, &self.url.normalized)
            == TargetState::Foreign
        {
            self.state =
                PageState::Done(Box::new(CaptureEntry::collision(self.url.original.clone())));
        }
    }

    /// The page's finalized report entry, if it has one.
    fn finalized_entry(&self) -> Option<CaptureEntry> {
        let PageState::Done(entry) = &self.state else {
            return None;
        };
        Some(match &self.discovered_from {
            Some(from) => entry.as_ref().clone().discovered(self.depth, from.clone()),
            None => entry.as_ref().clone(),
        })
    }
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

    let seed_count = validated.len();
    let mut follow = Follow::new(config);
    let mut pages: Vec<RunPage> = Vec::with_capacity(seed_count);
    for url in validated {
        follow.selection.mark_seen(&url.normalized);
        follow.scope.add_seed_host(&url.parsed);
        let mut page = RunPage::new(url, 0, None);
        page.preflight(&destination);
        pages.push(page);
    }

    let outcome = follow.run(&context, &mut pages).await;

    #[cfg(feature = "browser")]
    context.browser.close().await;

    if let Err((code, message)) = outcome {
        // Staged bundles of the failed run are dropped here, removing their staging.
        let finalized = pages.iter().filter_map(RunPage::finalized_entry).collect();
        return Err(start.failed(code, message, finalized));
    }
    if follow.enabled() {
        commit_staged(&destination, &mut pages, &follow.index);
    }
    let finalized: Vec<CaptureEntry> = pages.iter().filter_map(RunPage::finalized_entry).collect();
    let expected = pages
        .iter()
        .filter(|page| !matches!(page.state, PageState::Duplicate))
        .count();
    if finalized.len() != expected || expected < seed_count {
        return Err(start.failed(
            RunErrorCode::InternalError,
            "internal error: missing per-URL outcomes",
            finalized,
        ));
    }
    Ok(start.completed(finalized, follow.selection.not_followed()))
}

/// A run-level failure: its code and message.
type RunFailure = (RunErrorCode, String);

/// Link Following state of one run. With depth 0 it captures the seeds and commits
/// each bundle as soon as it is ready, exactly as a run without Link Following.
struct Follow {
    depth: u32,
    scope: Scope,
    selection: Selection,
    robots: RobotsCache,
    index: CapturedIndex,
}

impl Follow {
    fn new(config: &CaptureConfig) -> Self {
        Self {
            depth: config.depth,
            scope: Scope::new(config.scope),
            selection: Selection::new(config.max_pages),
            robots: RobotsCache::default(),
            index: CapturedIndex::default(),
        }
    }

    fn enabled(&self) -> bool {
        self.depth > 0
    }

    /// Capture level by level: every capture at depth k finishes before depth k+1 is
    /// selected, so the selected set never depends on fetch timing.
    async fn run(
        &mut self,
        ctx: &Arc<RunContext>,
        pages: &mut Vec<RunPage>,
    ) -> Result<(), RunFailure> {
        let mut level = 0..pages.len();
        let mut depth = 0;
        loop {
            capture_level(ctx, pages, level.clone(), !self.enabled()).await?;
            if !self.enabled() {
                return Ok(());
            }
            self.settle_level(pages, level.clone());
            if depth >= self.depth {
                return Ok(());
            }
            depth += 1;
            let next = pages.len();
            self.select_level(ctx, pages, level, depth).await?;
            if pages.len() == next {
                return Ok(());
            }
            level = next..pages.len();
        }
    }

    /// Register a finished level's staged pages, discard Discovered URLs whose final
    /// URL an earlier page already captured (their source URL then resolves to that
    /// page), and read each page's links.
    fn settle_level(&mut self, pages: &mut [RunPage], level: Range<usize>) {
        for idx in level {
            let page = &mut pages[idx];
            if page.depth == 0
                && let Some(final_url) = page_final_url(&page.state)
            {
                self.scope.add_seed_host(&final_url);
            }
            let PageState::Staged { bundle, links } = &mut page.state else {
                continue;
            };
            let final_url = bundle.final_url().to_string();
            if page.depth > 0
                && let Some(earlier) = self.index.get(&final_url)
            {
                // Links to the duplicate's own URL list the page that owns its final URL.
                self.index.register(earlier, [page.url.normalized.as_str()]);
                // Dropping the staged bundle removes its staging directory.
                page.state = PageState::Duplicate;
                continue;
            }
            if let Ok(parsed) = Url::parse(&final_url) {
                *links = page_links(bundle.body(), &parsed);
            }
            self.index
                .register(idx, [page.url.normalized.as_str(), final_url.as_str()]);
            self.selection.mark_seen(&final_url);
        }
    }

    /// Select the Discovered URLs of the next level from the links of `level`'s staged
    /// pages, in run order then link order, and append them to `pages`. A robots.txt
    /// fetch task that fails unexpectedly fails the Run, as a capture task does.
    async fn select_level(
        &mut self,
        ctx: &Arc<RunContext>,
        pages: &mut Vec<RunPage>,
        level: Range<usize>,
        depth: u32,
    ) -> Result<(), RunFailure> {
        let mut candidates: Vec<(Link, usize)> = Vec::new();
        for idx in level {
            let page = &pages[idx];
            let PageState::Staged { links, .. } = &page.state else {
                continue;
            };
            // A followed page whose final URL left the scope is captured, not expanded.
            if page.depth > 0
                && !page_final_url(&page.state).is_some_and(|url| self.scope.contains(&url))
            {
                continue;
            }
            candidates.extend(
                links
                    .iter()
                    .filter(|link| is_followable(&link.url) && self.scope.contains(&link.url))
                    .map(|link| (link.clone(), idx)),
            );
        }
        // Learn the robots.txt outcome of every origin the walk may ask about at once,
        // so slow or unreachable origins wait on one another only beyond --concurrency.
        // This may fetch robots.txt from origins the Page Budget never reaches.
        if self.selection.has_budget() {
            let origins = candidates
                .iter()
                .map(|(link, _)| link)
                .filter(|link| self.selection.is_open(&link.normalized));
            self.robots
                .prefetch(&ctx.http, &ctx.scheduler, origins.map(|link| &link.url))
                .await
                .map_err(|join_err| {
                    (
                        RunErrorCode::InternalError,
                        format!("robots.txt fetch task failed unexpectedly: {join_err}"),
                    )
                })?;
        }
        for (link, parent) in candidates {
            if !self.selection.is_open(&link.normalized) {
                continue;
            }
            if !self.selection.has_budget() {
                self.selection.skip_for_budget(&link.normalized);
                continue;
            }
            if !self
                .robots
                .allows(&ctx.http, &ctx.scheduler, &link.url)
                .await
            {
                self.selection.skip_for_robots(&link.normalized);
                continue;
            }
            self.selection.select(&link.normalized);
            let url = ValidUrl {
                original: link.normalized.clone(),
                parsed: link.url,
                normalized: link.normalized,
            };
            let mut page = RunPage::new(url, depth, Some(pages[parent].url.original.clone()));
            page.preflight(&ctx.destination);
            pages.push(page);
        }
        Ok(())
    }
}

/// The final URL a page reached, when known.
fn page_final_url(state: &PageState) -> Option<Url> {
    let final_url = match state {
        PageState::Staged { bundle, .. } => bundle.final_url(),
        PageState::Done(entry) => entry.final_url.as_deref()?,
        PageState::Pending | PageState::Duplicate => return None,
    };
    Url::parse(final_url).ok()
}

/// Capture the pending pages in `level` concurrently. With `commit_now`, each usable
/// bundle is committed as soon as it is ready; otherwise it stays staged.
async fn capture_level(
    ctx: &Arc<RunContext>,
    pages: &mut [RunPage],
    level: Range<usize>,
    commit_now: bool,
) -> Result<(), RunFailure> {
    let mut join_set: JoinSet<(usize, PageState)> = JoinSet::new();
    for idx in level {
        let page = &pages[idx];
        if !matches!(page.state, PageState::Pending) {
            continue;
        }
        let job = Job {
            ctx: Arc::clone(ctx),
            url: page.url.clone(),
            bundle_name: page.bundle_name.clone(),
        };
        join_set.spawn(async move {
            let outcome = job.run().await;
            let state = match outcome {
                JobOutcome::Failed(entry) => PageState::Done(entry),
                JobOutcome::Staged(bundle) if commit_now => {
                    PageState::Done(Box::new(job.commit(bundle, Vec::new())))
                }
                JobOutcome::Staged(bundle) => PageState::Staged {
                    bundle,
                    links: Vec::new(),
                },
            };
            (idx, state)
        });
    }

    let mut states: Vec<Option<PageState>> = (0..pages.len()).map(|_| None).collect();
    let mut failure: Option<RunFailure> = None;
    while let Some(joined) = join_set.join_next().await {
        match joined {
            Ok((idx, state)) => states[idx] = Some(state),
            Err(join_err) => {
                failure = Some((
                    RunErrorCode::InternalError,
                    format!("URL capture task failed unexpectedly: {join_err}"),
                ));
                join_set.abort_all();
                break;
            }
        }
    }
    if failure.is_some() {
        drain_completed_outcomes(&mut join_set, &mut states).await;
    }
    for (page, state) in pages.iter_mut().zip(states) {
        if let Some(state) = state {
            page.state = state;
        }
    }
    failure.map_or(Ok(()), Err)
}

/// Write each staged bundle's Discovered List and commit the bundles in run order.
fn commit_staged(destination: &Path, pages: &mut [RunPage], index: &CapturedIndex) {
    let listed = |target: usize| match &pages[target].state {
        PageState::Staged { bundle, .. } => Some(ListedPage {
            title: bundle.title().map(str::to_string),
            bundle: bundle.bundle_name().to_string(),
        }),
        _ => None,
    };
    let lists: Vec<Option<Vec<DiscoveredPage>>> = pages
        .iter()
        .enumerate()
        .map(|(idx, page)| match &page.state {
            PageState::Staged { links, .. } => Some(discovered_list(idx, links, index, listed)),
            _ => None,
        })
        .collect();
    for (page, list) in pages.iter_mut().zip(lists) {
        let Some(list) = list else {
            continue;
        };
        if let PageState::Staged { bundle, .. } =
            std::mem::replace(&mut page.state, PageState::Pending)
        {
            let entry = commit_bundle(destination, &page.bundle_name, &page.url, bundle, list);
            page.state = PageState::Done(Box::new(entry));
        }
    }
}

/// Commit `bundle` with its Discovered List, mapping a commit failure to a failed
/// entry that reports any prior owned bundle as retained.
fn commit_bundle(
    destination: &Path,
    bundle_name: &str,
    url: &ValidUrl,
    bundle: Box<StagedBundle>,
    discovered: Vec<DiscoveredPage>,
) -> CaptureEntry {
    let final_url = bundle.final_url().to_string();
    bundle
        .commit(discovered)
        .unwrap_or_else(|error| failed_entry(destination, bundle_name, url, Some(final_url), error))
}

/// A failed entry that reports a previous owned bundle as retained.
fn failed_entry(
    destination: &Path,
    bundle_name: &str,
    url: &ValidUrl,
    final_url: Option<String>,
    error: EntryError,
) -> CaptureEntry {
    match inspect_target(destination, bundle_name, &url.normalized) {
        TargetState::Owned { warnings } => CaptureEntry::failed_retained(
            url.original.clone(),
            final_url,
            bundle_name.to_string(),
            warnings,
            error,
        ),
        TargetState::Absent | TargetState::Foreign => {
            CaptureEntry::failed(url.original.clone(), final_url, error)
        }
    }
}

async fn drain_completed_outcomes<T: Send + 'static>(
    join_set: &mut JoinSet<(usize, T)>,
    outcomes: &mut [Option<T>],
) {
    while let Some(joined) = join_set.join_next().await {
        if let Ok((idx, outcome)) = joined {
            outcomes[idx] = Some(outcome);
        }
    }
}

/// How one URL's capture ended: failed, or a usable staged bundle.
enum JobOutcome {
    Failed(Box<CaptureEntry>),
    Staged(Box<StagedBundle>),
}

/// One URL's capture within a run.
struct Job {
    ctx: Arc<RunContext>,
    url: ValidUrl,
    bundle_name: String,
}

impl Job {
    async fn run(&self) -> JobOutcome {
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

    /// A failure that reports a previous owned bundle as retained.
    fn failure(&self, final_url: Option<String>, error: EntryError) -> JobOutcome {
        JobOutcome::Failed(Box::new(failed_entry(
            &self.ctx.destination,
            &self.bundle_name,
            &self.url,
            final_url,
            error,
        )))
    }

    /// Commit a staged bundle of this job with its Discovered List.
    fn commit(&self, bundle: Box<StagedBundle>, discovered: Vec<DiscoveredPage>) -> CaptureEntry {
        commit_bundle(
            &self.ctx.destination,
            &self.bundle_name,
            &self.url,
            bundle,
            discovered,
        )
    }

    /// Fetch the page over HTTP. An HTML page continues decoded, with whether it looks
    /// like a JS shell; a fetch failure or a Markdown page (never rendered) is finished
    /// here.
    async fn fetch_http(&self) -> ControlFlow<JobOutcome, (PageResponse, String, bool)> {
        let (page, format) = match self
            .ctx
            .http
            .fetch_page(&self.ctx.scheduler, &self.url.parsed)
            .await
        {
            Ok(fetched) => fetched,
            Err(failure) => {
                let entry = failure.to_entry_error();
                return ControlFlow::Break(self.failure(failure.final_url, entry));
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
    async fn markdown_page(&self, page: PageResponse) -> JobOutcome {
        let source = decode_markdown(&page.body, page.content_type.as_deref());
        let unusable = EntryError::new(
            EntryErrorCode::NoUsableContent,
            "the served Markdown has no usable content",
        );
        let extracted = extract_markdown(&source, &page.final_url);
        let diagnostics = ErrorDiagnostics::from_response(page.content_type.as_deref(), None);
        match self.require_usable(extracted, &page.final_url, unusable, diagnostics) {
            Ok(extracted) => {
                self.http_bundle(page, RawArtifact::markdown, extracted, Vec::new())
                    .await
            }
            Err(entry) => entry,
        }
    }

    async fn http_only(&self) -> JobOutcome {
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
    async fn auto(&self) -> JobOutcome {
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
    async fn forced(&self) -> JobOutcome {
        match self.capture_browser().await {
            Ok(data) => self.browser_page(data, RenderReason::Forced).await,
            Err(error) => self.failure(None, error),
        }
    }

    /// Bundle a non-shell HTTP page.
    async fn http_page(&self, page: PageResponse, decoded: &str) -> JobOutcome {
        let unusable = EntryError::new(
            EntryErrorCode::NoUsableContent,
            "extraction produced no usable Markdown content",
        );
        self.http_html(page, decoded, unusable, Vec::new()).await
    }

    /// Keep a JS-shell page's HTTP HTML when it still yields usable Markdown, recording
    /// `warning`; otherwise fail with `error`.
    async fn http_fallback(
        &self,
        page: PageResponse,
        decoded: &str,
        error: EntryError,
        warning: Warning,
    ) -> JobOutcome {
        self.http_html(page, decoded, error, vec![warning]).await
    }

    /// Extract and bundle decoded HTTP HTML with `warnings`, or fail with `unusable`.
    async fn http_html(
        &self,
        page: PageResponse,
        decoded: &str,
        unusable: EntryError,
        warnings: Vec<Warning>,
    ) -> JobOutcome {
        let extracted = extract_content(decoded, &page.final_url, self.ctx.full);
        let diagnostics = if extracted.usable {
            ErrorDiagnostics::default()
        } else {
            let (title, _) = policy::inspect_title(decoded);
            ErrorDiagnostics::from_response(page.content_type.as_deref(), title.as_deref())
        };
        match self.require_usable(extracted, &page.final_url, unusable, diagnostics) {
            Ok(extracted) => {
                self.http_bundle(page, RawArtifact::html, extracted, warnings)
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
    ) -> JobOutcome {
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
    ) -> JobOutcome {
        let valid = match policy::validate_browser_data(data) {
            Ok(valid) => valid,
            Err(failure) => {
                let entry = failure.to_entry_error();
                return self.failure(failure.final_url, entry);
            }
        };
        let policy::ValidatedBrowser {
            final_url,
            http_status,
            dom,
            diagnostics,
        } = valid;
        let unusable = EntryError::new(
            EntryErrorCode::NoUsableContent,
            "rendered DOM yielded no usable Markdown content",
        );
        let extracted = match self.require_usable(
            extract_content(&dom, &final_url, self.ctx.full),
            &final_url,
            unusable,
            diagnostics,
        ) {
            Ok(extracted) => extracted,
            Err(entry) => return entry,
        };
        self.bundle(CapturedPage {
            final_url: naming::normalized_url_string(&final_url),
            fetch: FetchInfo::browser(self.ctx.browser.engine(), render_reason),
            http_status,
            raw: RawArtifact::html(dom.into_bytes()),
            extracted,
            warnings: Vec::new(),
        })
        .await
    }

    /// `extracted` when it is usable, or the entry failed at `final_url` with `unusable`.
    fn require_usable(
        &self,
        extracted: ExtractedContent,
        final_url: &Url,
        unusable: EntryError,
        diagnostics: ErrorDiagnostics,
    ) -> Result<ExtractedContent, JobOutcome> {
        if extracted.usable {
            Ok(extracted)
        } else {
            Err(self.failure(
                Some(naming::normalized_url_string(final_url)),
                unusable.describe_diagnostics(diagnostics),
            ))
        }
    }

    /// Resolve images, then stage the bundle.
    async fn bundle(&self, page: CapturedPage) -> JobOutcome {
        let ctx = &self.ctx;
        let images = process_images(&page.extracted.content, &ctx.http, &ctx.scheduler).await;
        let final_url = page.final_url.clone();
        match stage_bundle(&ctx.destination, &self.bundle_name, &self.url, page, images) {
            Ok(staged) => JobOutcome::Staged(Box::new(staged)),
            Err(error) => self.failure(Some(final_url), error),
        }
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

    /// The entry of `outcome`, committing a staged bundle with an empty list.
    fn settle(job: &Job, outcome: JobOutcome) -> CaptureEntry {
        match outcome {
            JobOutcome::Failed(entry) => *entry,
            JobOutcome::Staged(bundle) => job.commit(bundle, Vec::new()),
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
        let entry = settle(&job, job.forced().await);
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
        let entry = settle(&job, job.auto().await);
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
        let entry = settle(&job, job.auto().await);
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
            let entry = settle(&job, job.auto().await);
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
            challenge_header: None,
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
