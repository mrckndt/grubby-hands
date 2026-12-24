//! Run orchestration: per-URL policy dispatch, extraction, images, bundle assembly,
//! retention, and manifest writing.

use std::path::PathBuf;
use std::sync::Arc;
#[cfg(feature = "browser")]
use std::time::Duration;

use tokio::task::JoinSet;
#[cfg(feature = "browser")]
use url::Url;

use crate::assets::process_images;
use crate::bundle::{
    TargetState, create_staging, inspect_target, lock_destination_blocking, replace_staged_bundle,
    write_staging_bundle,
};
#[cfg(feature = "browser")]
use crate::config::BrowserEngine;
use crate::config::{CaptureConfig, ValidUrl, validate_config};
use crate::error::{
    CaptureError, EntryError, EntryErrorCode, EntryStatus, RunErrorCode, Warning, WarningCode,
};
use crate::extract::{ExtractedContent, extract_content};
#[cfg(feature = "browser")]
use crate::http::MAX_DOM_BYTES;
use crate::http::{HttpClient, PageResponse, Scheduler, decode_html};
use crate::manifest::{CaptureEntry, CaptureReport, partial_report, write_manifest_atomic};
use crate::markdown::{Frontmatter, render_index_markdown};
use crate::metadata::{BundleMetadata, ExtractionInfo, FetchInfo};
use crate::naming;
use crate::policy::{self, RenderPlan};
use crate::util::now_rfc3339;
#[cfg(feature = "browser")]
use crate::util::{is_html_media_type, media_type_essence};

#[cfg(feature = "browser")]
use crate::browser::PlaywrightBackend;
#[cfg(feature = "browser")]
use crate::browser_api::{BrowserBackend, BrowserCaptureData, BrowserError};

struct RunContext {
    http: HttpClient,
    scheduler: Arc<Scheduler>,
    destination: PathBuf,
    full: bool,
    plan: RenderPlan,
    #[cfg(feature = "browser")]
    engine: BrowserEngine,
    #[cfg(feature = "browser")]
    timeout: Duration,
    #[cfg(feature = "browser")]
    browser: Arc<dyn BrowserBackend>,
}

fn run_err(
    code: RunErrorCode,
    message: impl Into<String>,
    partial_report: Option<CaptureReport>,
) -> CaptureError {
    CaptureError::Run {
        code,
        message: message.into(),
        partial_report,
    }
}

/// Execute a validated capture run.
pub(crate) async fn run_capture(
    urls: &[String],
    config: &CaptureConfig,
) -> Result<CaptureReport, CaptureError> {
    let validated = validate_config(urls, config).map_err(CaptureError::Config)?;
    let plan = policy::resolve_render_plan(config.render_mode, cfg!(feature = "browser")).map_err(
        |()| {
            CaptureError::Config(crate::error::ConfigError::new(
                crate::error::ConfigErrorCode::UnsupportedRenderMode,
                "forced browser rendering is unavailable in this HTTP-only build",
            ))
        },
    )?;
    let started_at = now_rfc3339();

    let http = HttpClient::new(config)
        .map_err(|message| run_err(RunErrorCode::InternalError, message, None))?;

    let lock_dest = config.destination.clone();
    let locked =
        match tokio::task::spawn_blocking(move || lock_destination_blocking(&lock_dest)).await {
            Ok(Ok(locked)) => locked,
            Ok(Err(failure)) => return Err(run_err(failure.code, failure.message, None)),
            Err(join_err) => {
                return Err(run_err(
                    RunErrorCode::InternalError,
                    format!("destination lock task failed: {join_err}"),
                    None,
                ));
            }
        };
    let destination = locked.path.clone();
    let display = locked.display.clone();

    #[cfg(feature = "browser")]
    let browser: Arc<dyn BrowserBackend> = Arc::new(PlaywrightBackend::new());

    let context = Arc::new(RunContext {
        http,
        scheduler: Arc::new(Scheduler::new(config.concurrency, config.delay)),
        destination: destination.clone(),
        full: config.full,
        plan,
        #[cfg(feature = "browser")]
        engine: config.browser,
        #[cfg(feature = "browser")]
        timeout: config.timeout,
        #[cfg(feature = "browser")]
        browser,
    });

    // Preflight ownership checks under the destination lock, before any network work.
    let bundle_names: Vec<String> = validated
        .urls
        .iter()
        .map(|url| naming::bundle_name_for_url(&url.parsed))
        .collect();
    let mut entries: Vec<Option<CaptureEntry>> = vec![None; validated.urls.len()];
    for (idx, url) in validated.urls.iter().enumerate() {
        let bundle_name = &bundle_names[idx];
        if inspect_target(&destination, bundle_name, &url.normalized) == TargetState::Foreign {
            entries[idx] = Some(CaptureEntry::collision(url.original.clone()));
        }
    }

    let mut join_set: JoinSet<(usize, CaptureEntry)> = JoinSet::new();
    for (idx, url) in validated.urls.iter().enumerate() {
        if entries[idx].is_some() {
            continue;
        }
        let ctx = Arc::clone(&context);
        let url = url.clone();
        let bundle_name = bundle_names[idx].clone();
        join_set.spawn(async move {
            let entry = process_url(&ctx, &url, &bundle_name).await;
            (idx, entry)
        });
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
        while join_set.join_next().await.is_some() {}
    }

    #[cfg(feature = "browser")]
    context.browser.close().await;

    if let Some((code, message)) = run_failure {
        let finalized: Vec<CaptureEntry> = entries.into_iter().flatten().collect();
        let partial = if finalized.is_empty() {
            None
        } else {
            Some(partial_report(
                &display,
                &started_at,
                &now_rfc3339(),
                code,
                &message,
                finalized,
            ))
        };
        return Err(run_err(code, message, partial));
    }

    let finalized: Vec<CaptureEntry> = entries.into_iter().flatten().collect();
    if finalized.len() != validated.urls.len() {
        let message = "internal error: missing per-URL outcomes".to_string();
        let partial = if finalized.is_empty() {
            None
        } else {
            Some(partial_report(
                &display,
                &started_at,
                &now_rfc3339(),
                RunErrorCode::InternalError,
                &message,
                finalized,
            ))
        };
        return Err(run_err(RunErrorCode::InternalError, message, partial));
    }

    let finished_at = now_rfc3339();
    let report = CaptureReport::new(
        display.clone(),
        started_at.clone(),
        finished_at,
        None,
        finalized,
    );

    let write_dest = destination.clone();
    let report_for_write = report.clone();
    let write_result =
        tokio::task::spawn_blocking(move || write_manifest_atomic(&write_dest, &report_for_write))
            .await;
    match write_result {
        Ok(Ok(())) => Ok(report),
        Ok(Err(message)) => {
            let entry_list = report.entries.clone();
            let partial = partial_report(
                &display,
                &started_at,
                &now_rfc3339(),
                RunErrorCode::ManifestWriteFailed,
                &message,
                entry_list,
            );
            Err(run_err(
                RunErrorCode::ManifestWriteFailed,
                message,
                Some(partial),
            ))
        }
        Err(join_err) => {
            let message = format!("manifest write task failed: {join_err}");
            let entry_list = report.entries.clone();
            let partial = partial_report(
                &display,
                &started_at,
                &now_rfc3339(),
                RunErrorCode::InternalError,
                &message,
                entry_list,
            );
            Err(run_err(RunErrorCode::InternalError, message, Some(partial)))
        }
    }
}

async fn process_url(ctx: &RunContext, url: &ValidUrl, bundle_name: &str) -> CaptureEntry {
    match ctx.plan {
        RenderPlan::HttpOnly => process_http_only(ctx, url, bundle_name).await,
        #[cfg(feature = "browser")]
        RenderPlan::Auto => process_auto(ctx, url, bundle_name).await,
        #[cfg(feature = "browser")]
        RenderPlan::Forced => process_forced(ctx, url, bundle_name).await,
        #[cfg(not(feature = "browser"))]
        RenderPlan::Auto | RenderPlan::Forced => process_http_only(ctx, url, bundle_name).await,
    }
}

fn final_failure_entry(
    ctx: &RunContext,
    url: &ValidUrl,
    bundle_name: &str,
    final_url: Option<String>,
    error: EntryError,
) -> CaptureEntry {
    match inspect_target(&ctx.destination, bundle_name, &url.normalized) {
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

async fn fetch_http(
    ctx: &RunContext,
    url: &ValidUrl,
    bundle_name: &str,
) -> Result<PageResponse, CaptureEntry> {
    match ctx.http.fetch_page(&ctx.scheduler, &url.parsed).await {
        Ok(page) => Ok(page),
        Err(failure) => Err(final_failure_entry(
            ctx,
            url,
            bundle_name,
            failure.final_url,
            failure.error.to_entry_error(),
        )),
    }
}

struct BundleSpec<'a> {
    source: &'a ValidUrl,
    bundle_name: &'a str,
    final_url: String,
    fetch: FetchInfo,
    http_status: Option<u16>,
    raw_html: Vec<u8>,
    extracted: ExtractedContent,
    extra_warnings: Vec<Warning>,
}

async fn build_bundle(ctx: &RunContext, spec: BundleSpec<'_>) -> CaptureEntry {
    let BundleSpec {
        source,
        bundle_name,
        final_url,
        fetch,
        http_status,
        raw_html,
        extracted,
        extra_warnings,
    } = spec;

    let images = process_images(
        &extracted.cleaned_html,
        &extracted.base_url,
        &ctx.http,
        &ctx.scheduler,
    )
    .await;

    let mut warnings = extracted.warnings.clone();
    warnings.extend(extra_warnings);
    warnings.extend(images.warnings);
    let status = if warnings.iter().any(|warning| warning.code.makes_partial()) {
        EntryStatus::Partial
    } else {
        EntryStatus::Complete
    };
    let fetched_at = now_rfc3339();
    let index_md = render_index_markdown(
        &Frontmatter {
            title: extracted.metadata.title.as_deref(),
            source_url: &source.original,
            final_url: &final_url,
            fetched_at: &fetched_at,
            fetch_mode: &fetch.mode,
        },
        &images.markdown,
    );
    let extraction_info = ExtractionInfo {
        mode: extracted.mode.as_str().to_string(),
        title: extracted.metadata.title.clone(),
        byline: extracted.metadata.byline.clone(),
        site_name: extracted.metadata.site_name.clone(),
        published_at: extracted.metadata.published_at.clone(),
    };
    let metadata = BundleMetadata::new(
        status,
        source.original.clone(),
        final_url.clone(),
        http_status,
        fetched_at,
        fetch,
        extraction_info,
        images.assets,
        warnings,
    );
    let metadata_json = match serde_json::to_string_pretty(&metadata) {
        Ok(mut text) => {
            text.push('\n');
            text
        }
        Err(err) => {
            return final_failure_entry(
                ctx,
                source,
                bundle_name,
                Some(final_url),
                EntryError::new(
                    EntryErrorCode::BundleAssemblyFailed,
                    format!("failed to serialize bundle metadata: {err}"),
                ),
            );
        }
    };

    let staging = match create_staging(&ctx.destination, bundle_name) {
        Ok(path) => path,
        Err(message) => {
            return final_failure_entry(
                ctx,
                source,
                bundle_name,
                Some(final_url),
                EntryError::new(EntryErrorCode::BundleAssemblyFailed, message),
            );
        }
    };
    if let Err(message) = write_staging_bundle(
        &staging,
        &index_md,
        &raw_html,
        &metadata_json,
        &images.files,
    ) {
        let _ = std::fs::remove_dir_all(&staging);
        return final_failure_entry(
            ctx,
            source,
            bundle_name,
            Some(final_url),
            EntryError::new(EntryErrorCode::BundleAssemblyFailed, message),
        );
    }

    match replace_staged_bundle(&ctx.destination, bundle_name, &staging, &source.normalized) {
        crate::bundle::ReplaceOutcome::Committed => CaptureEntry::bundled(
            source.original.clone(),
            final_url,
            status,
            bundle_name.to_string(),
            metadata.warnings.len() as u32,
        ),
        crate::bundle::ReplaceOutcome::Collision => CaptureEntry::failed(
            source.original.clone(),
            Some(final_url),
            EntryError::new(
                EntryErrorCode::Collision,
                "target bundle path became foreign before replacement",
            ),
        ),
        crate::bundle::ReplaceOutcome::Failed(message) => final_failure_entry(
            ctx,
            source,
            bundle_name,
            Some(final_url),
            EntryError::new(EntryErrorCode::BundleAssemblyFailed, message),
        ),
    }
}

fn http_fetch_info() -> FetchInfo {
    FetchInfo {
        mode: "http".to_string(),
        browser: None,
        render_reason: None,
    }
}

async fn build_http_bundle_with_extracted(
    ctx: &RunContext,
    url: &ValidUrl,
    bundle_name: &str,
    page: PageResponse,
    extracted: ExtractedContent,
    extra_warnings: Vec<Warning>,
) -> CaptureEntry {
    let final_url = naming::normalized_final_url(&page.final_url);
    build_bundle(
        ctx,
        BundleSpec {
            source: url,
            bundle_name,
            final_url,
            fetch: http_fetch_info(),
            http_status: Some(page.status),
            raw_html: page.body,
            extracted,
            extra_warnings,
        },
    )
    .await
}

async fn process_http_only(ctx: &RunContext, url: &ValidUrl, bundle_name: &str) -> CaptureEntry {
    let page = match fetch_http(ctx, url, bundle_name).await {
        Ok(page) => page,
        Err(entry) => return entry,
    };
    let final_url = naming::normalized_final_url(&page.final_url);
    let decoded = decode_html(&page.body, page.content_type.as_deref());
    let shell = policy::detect_js_shell(&decoded);
    let extracted = extract_content(&decoded, &page.final_url, ctx.full);
    if shell {
        if !extracted.usable {
            return final_failure_entry(
                ctx,
                url,
                bundle_name,
                Some(final_url),
                EntryError::new(
                    EntryErrorCode::RenderRequired,
                    "page looks like a JavaScript shell, rendering is disabled, and the HTTP HTML did not yield usable Markdown",
                ),
            );
        }
        return build_http_bundle_with_extracted(
            ctx,
            url,
            bundle_name,
            page,
            extracted,
            vec![Warning::new(
                WarningCode::RenderSkipped,
                "page looks like a JavaScript shell, but rendering is disabled; kept Markdown from the HTTP HTML",
            )],
        )
        .await;
    }
    if !extracted.usable {
        return final_failure_entry(
            ctx,
            url,
            bundle_name,
            Some(final_url),
            EntryError::new(
                EntryErrorCode::NoUsableContent,
                "extraction produced no usable Markdown content",
            ),
        );
    }
    build_http_bundle_with_extracted(ctx, url, bundle_name, page, extracted, Vec::new()).await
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

#[cfg(feature = "browser")]
#[derive(Debug)]
struct ValidatedBrowser {
    final_url: String,
    final_url_url: Url,
    http_status: Option<u16>,
    dom: String,
}

#[cfg(feature = "browser")]
fn validate_browser_data(
    data: BrowserCaptureData,
) -> Result<ValidatedBrowser, (Option<String>, EntryError)> {
    let parsed = match Url::parse(&data.final_url) {
        Ok(url) => url,
        Err(_) => {
            return Err((
                None,
                EntryError::new(
                    EntryErrorCode::NonHttpUrl,
                    "browser final URL is not a valid absolute URL",
                ),
            ));
        }
    };
    let validated = match naming::validate_final_url(parsed) {
        Ok(url) => url,
        Err(naming::UrlReject::NotHttp) => {
            return Err((
                None,
                EntryError::new(
                    EntryErrorCode::NonHttpUrl,
                    "browser final URL is outside HTTP(S)",
                ),
            ));
        }
        Err(naming::UrlReject::Credentials) => {
            return Err((
                None,
                EntryError::new(
                    EntryErrorCode::CredentialsInUrl,
                    "browser final URL contains embedded credentials",
                ),
            ));
        }
    };
    let mut final_url_url = validated;
    final_url_url.set_fragment(None);
    let final_url = naming::normalized_url_string(&final_url_url);

    if let Some(status) = data.http_status
        && !(200..=299).contains(&status)
    {
        return Err((
            Some(final_url),
            EntryError::with_status(
                EntryErrorCode::HttpStatus,
                format!("browser navigation returned HTTP {status}"),
                status,
            ),
        ));
    }
    if let Some(content_type) = &data.content_type {
        let essence = media_type_essence(content_type);
        if !essence.is_empty() && !is_html_media_type(&essence) {
            return Err((
                Some(final_url),
                EntryError::new(
                    EntryErrorCode::UnsupportedMediaType,
                    format!("browser main response has unsupported media type {essence}"),
                ),
            ));
        }
    }
    if data.dom.len() > MAX_DOM_BYTES {
        return Err((
            Some(final_url),
            EntryError::new(
                EntryErrorCode::BodyTooLarge,
                "serialized rendered DOM exceeds the HTML size bound",
            ),
        ));
    }
    Ok(ValidatedBrowser {
        final_url,
        final_url_url,
        http_status: data.http_status,
        dom: data.dom,
    })
}

#[cfg(feature = "browser")]
async fn finish_browser_entry(
    ctx: &RunContext,
    url: &ValidUrl,
    bundle_name: &str,
    valid: ValidatedBrowser,
    render_reason: &str,
) -> CaptureEntry {
    let extracted = extract_content(&valid.dom, &valid.final_url_url, ctx.full);
    if !extracted.usable {
        return final_failure_entry(
            ctx,
            url,
            bundle_name,
            Some(valid.final_url),
            EntryError::new(
                EntryErrorCode::NoUsableContent,
                "rendered DOM yielded no usable Markdown content",
            ),
        );
    }
    let fetch = FetchInfo {
        mode: "browser".to_string(),
        browser: Some(ctx.engine.as_str().to_string()),
        render_reason: Some(render_reason.to_string()),
    };
    build_bundle(
        ctx,
        BundleSpec {
            source: url,
            bundle_name,
            final_url: valid.final_url,
            fetch,
            http_status: valid.http_status,
            raw_html: valid.dom.into_bytes(),
            extracted,
            extra_warnings: Vec::new(),
        },
    )
    .await
}

#[cfg(feature = "browser")]
async fn process_auto(ctx: &RunContext, url: &ValidUrl, bundle_name: &str) -> CaptureEntry {
    let page = match fetch_http(ctx, url, bundle_name).await {
        Ok(page) => page,
        Err(entry) => return entry,
    };
    let decoded = decode_html(&page.body, page.content_type.as_deref());
    let shell = policy::detect_js_shell(&decoded);
    if !shell {
        let final_url = naming::normalized_final_url(&page.final_url);
        let extracted = extract_content(&decoded, &page.final_url, ctx.full);
        if !extracted.usable {
            return final_failure_entry(
                ctx,
                url,
                bundle_name,
                Some(final_url),
                EntryError::new(
                    EntryErrorCode::NoUsableContent,
                    "extraction produced no usable Markdown content",
                ),
            );
        }
        return build_http_bundle_with_extracted(
            ctx,
            url,
            bundle_name,
            page,
            extracted,
            Vec::new(),
        )
        .await;
    }

    match ctx
        .browser
        .capture(&url.parsed, ctx.engine, ctx.timeout, &ctx.scheduler)
        .await
    {
        Ok(data) => match validate_browser_data(data) {
            Ok(valid) => finish_browser_entry(ctx, url, bundle_name, valid, "js_shell").await,
            Err((final_url, error)) => final_failure_entry(ctx, url, bundle_name, final_url, error),
        },
        Err(browser_error) => {
            let error = browser_error_entry(ctx.engine, &browser_error);
            let http_final_url = naming::normalized_final_url(&page.final_url);
            let extracted = extract_content(&decoded, &page.final_url, ctx.full);
            if extracted.usable {
                let warning = Warning::new(
                    WarningCode::RenderFallbackFailed,
                    format!(
                        "automatic browser rendering failed ({}); kept usable Markdown from the HTTP HTML",
                        error.code
                    ),
                );
                build_http_bundle_with_extracted(
                    ctx,
                    url,
                    bundle_name,
                    page,
                    extracted,
                    vec![warning],
                )
                .await
            } else {
                final_failure_entry(ctx, url, bundle_name, Some(http_final_url), error)
            }
        }
    }
}

#[cfg(feature = "browser")]
async fn process_forced(ctx: &RunContext, url: &ValidUrl, bundle_name: &str) -> CaptureEntry {
    match ctx
        .browser
        .capture(&url.parsed, ctx.engine, ctx.timeout, &ctx.scheduler)
        .await
    {
        Ok(data) => match validate_browser_data(data) {
            Ok(valid) => finish_browser_entry(ctx, url, bundle_name, valid, "forced").await,
            Err((final_url, error)) => final_failure_entry(ctx, url, bundle_name, final_url, error),
        },
        Err(browser_error) => final_failure_entry(
            ctx,
            url,
            bundle_name,
            None,
            browser_error_entry(ctx.engine, &browser_error),
        ),
    }
}

#[cfg(all(test, feature = "browser"))]
mod tests {
    use super::*;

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
    fn browser_outcome_validation_matrix() {
        // Valid HTTP(S) HTML capture.
        let valid = validate_browser_data(data(
            "https://example.com/page#frag",
            Some(200),
            Some("text/html; charset=utf-8"),
            "<html></html>",
        ))
        .unwrap();
        assert_eq!(valid.final_url, "https://example.com/page");
        assert_eq!(valid.http_status, Some(200));

        // Missing media type and XHTML are allowed.
        assert!(
            validate_browser_data(data("https://example.com/", Some(200), None, "<p>x</p>"))
                .is_ok()
        );
        assert!(
            validate_browser_data(data(
                "https://example.com/",
                Some(200),
                Some("application/xhtml+xml"),
                "<p>x</p>"
            ))
            .is_ok()
        );
        // Unavailable status is allowed (null http_status).
        assert!(
            validate_browser_data(data(
                "https://example.com/",
                None,
                Some("text/html"),
                "<p>x</p>"
            ))
            .is_ok()
        );

        // Final URL outside HTTP(S) -> non_http_url.
        for url in [
            "data:text/html,hello",
            "about:blank",
            "ftp://example.com/x",
            "not a url",
        ] {
            let (final_url, err) =
                validate_browser_data(data(url, Some(200), None, "<p>x</p>")).unwrap_err();
            assert_eq!(err.code, EntryErrorCode::NonHttpUrl, "url {url}");
            assert_eq!(final_url, None);
        }
        // Credential-bearing final URL -> credentials_in_url.
        let (final_url, err) = validate_browser_data(data(
            "https://user:pass@example.com/x",
            Some(200),
            Some("text/html"),
            "<p>x</p>",
        ))
        .unwrap_err();
        assert_eq!(err.code, EntryErrorCode::CredentialsInUrl);
        assert_eq!(final_url, None);

        // Non-2xx main-document status -> http_status with status attached.
        let (final_url, err) = validate_browser_data(data(
            "https://example.com/missing",
            Some(404),
            Some("text/html"),
            "<p>not found</p>",
        ))
        .unwrap_err();
        assert_eq!(err.code, EntryErrorCode::HttpStatus);
        assert_eq!(err.http_status, Some(404));
        assert_eq!(final_url.as_deref(), Some("https://example.com/missing"));

        // Available non-HTML media type -> unsupported_media_type.
        let (final_url, err) = validate_browser_data(data(
            "https://example.com/plain",
            Some(200),
            Some("text/plain"),
            "text",
        ))
        .unwrap_err();
        assert_eq!(err.code, EntryErrorCode::UnsupportedMediaType);
        assert_eq!(final_url.as_deref(), Some("https://example.com/plain"));

        // Oversized serialized DOM -> body_too_large.
        let big = "x".repeat(MAX_DOM_BYTES + 1);
        let (final_url, err) = validate_browser_data(data(
            "https://example.com/big",
            Some(200),
            Some("text/html"),
            &big,
        ))
        .unwrap_err();
        assert_eq!(err.code, EntryErrorCode::BodyTooLarge);
        assert_eq!(final_url.as_deref(), Some("https://example.com/big"));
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
