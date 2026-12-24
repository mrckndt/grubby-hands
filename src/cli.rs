//! CLI argument parsing, output formatting, and exit-code mapping.
//!
//! This module belongs to the binary only. It maps library results to stdout/stderr and
//! exit codes and never influences library behavior.

use std::path::{Component, Path};
use std::time::Duration;

use clap::{Args, Parser, Subcommand, ValueEnum};
use grubby_hands::{
    BrowserEngine, CaptureConfig, CaptureEntry, CaptureError, CaptureReport, EntryStatus,
    RenderMode, RunErrorInfo,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum)]
enum BrowserArg {
    Chromium,
    Firefox,
    Webkit,
}

impl From<BrowserArg> for BrowserEngine {
    fn from(value: BrowserArg) -> Self {
        match value {
            BrowserArg::Chromium => BrowserEngine::Chromium,
            BrowserArg::Firefox => BrowserEngine::Firefox,
            BrowserArg::Webkit => BrowserEngine::WebKit,
        }
    }
}

fn parse_duration(raw: &str) -> Result<Duration, String> {
    humantime::parse_duration(raw).map_err(|err| format!("invalid duration {raw:?}: {err}"))
}

#[derive(Debug, Parser)]
#[command(
    name = "grubby-hands",
    version,
    about = "Capture explicit public web pages into LLM-ready Markdown bundles",
    subcommand_negates_reqs = true
)]
struct Cli {
    #[command(subcommand)]
    command: Option<Command>,
    #[command(flatten)]
    capture: CaptureArgs,
}

#[derive(Debug, Args)]
struct CaptureArgs {
    /// Destination directory (created if missing)
    #[arg(long, value_name = "PATH", default_value = ".")]
    dir: String,

    /// Convert the whole body instead of readable main content
    #[arg(long)]
    full: bool,

    /// Force browser capture, skipping the HTTP pre-fetch
    #[arg(long, conflicts_with = "no_render")]
    render: bool,

    /// Disable browser fallback and never launch a browser
    #[arg(long = "no-render", conflicts_with = "render")]
    no_render: bool,

    /// Browser engine for browser captures
    #[arg(long, value_enum, default_value_t = BrowserArg::Chromium)]
    browser: BrowserArg,

    /// Print one JSON report on stdout
    #[arg(long)]
    json: bool,

    /// Minimum spacing between page requests to one host
    #[arg(long, value_name = "DURATION", default_value = "1s", value_parser = parse_duration)]
    delay: Duration,

    /// Global scheduler permits across hosts
    #[arg(long, value_name = "N", default_value_t = 4)]
    concurrency: usize,

    /// HTTP request-attempt and browser navigation/load timeout
    #[arg(long, value_name = "DURATION", default_value = "30s", value_parser = parse_duration)]
    timeout: Duration,

    /// HTTP retries after the initial attempt
    #[arg(long, value_name = "N", default_value_t = 2)]
    retries: u32,

    /// Override the HTTP user agent
    #[arg(long, value_name = "STRING")]
    user_agent: Option<String>,

    /// One or more explicit HTTP(S) URLs
    #[arg(value_name = "URL")]
    urls: Vec<String>,
}

#[derive(Debug, Subcommand)]
enum Command {
    /// Install a Playwright browser build and run a headless launch smoke test
    #[cfg(feature = "browser")]
    #[command(name = "install-browser")]
    InstallBrowser {
        /// Browser engine to install
        #[arg(value_enum, default_value_t = BrowserArg::Chromium)]
        engine: BrowserArg,
    },
    /// Unavailable in HTTP-only builds
    #[cfg(not(feature = "browser"))]
    #[command(name = "install-browser", hide = true)]
    InstallBrowserUnavailable {
        #[arg(value_enum, default_value_t = BrowserArg::Chromium)]
        _engine: BrowserArg,
    },
}

/// Run the CLI and return the process exit code.
pub fn run() -> i32 {
    let cli = match Cli::try_parse() {
        Ok(cli) => cli,
        Err(err) => {
            let _ = err.print();
            return err.exit_code();
        }
    };
    match cli.command {
        #[cfg(feature = "browser")]
        Some(Command::InstallBrowser { engine }) => run_install(engine.into()),
        #[cfg(not(feature = "browser"))]
        Some(Command::InstallBrowserUnavailable { .. }) => {
            eprintln!(
                "error: `install-browser` is not available in this HTTP-only build (rebuild with the `browser` feature)"
            );
            2
        }
        None => run_capture(cli.capture),
    }
}

#[cfg(feature = "browser")]
fn run_install(engine: BrowserEngine) -> i32 {
    let runtime = match tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
    {
        Ok(runtime) => runtime,
        Err(err) => {
            eprintln!("error: failed to start Tokio runtime: {err}");
            return 1;
        }
    };
    match runtime.block_on(grubby_hands::install_browser(engine)) {
        Ok(()) => {
            println!("installed {engine} and verified headless launch");
            0
        }
        Err(err) => {
            eprintln!("error: {err}");
            1
        }
    }
}

fn run_capture(args: CaptureArgs) -> i32 {
    if args.urls.is_empty() {
        eprintln!("error: at least one URL is required\n\nUsage: grubby-hands [OPTIONS] <URL>...");
        return 2;
    }
    let render_mode = if args.render {
        RenderMode::Always
    } else if args.no_render {
        RenderMode::Never
    } else {
        RenderMode::Auto
    };
    let mut config = CaptureConfig::new(&args.dir)
        .with_full(args.full)
        .with_render_mode(render_mode)
        .with_browser(args.browser.into())
        .with_delay(args.delay)
        .with_concurrency(args.concurrency)
        .with_timeout(args.timeout)
        .with_retries(args.retries);
    if let Some(user_agent) = args.user_agent {
        config = config.with_user_agent(user_agent);
    }

    match grubby_hands::capture_blocking(&args.urls, &config) {
        Ok(report) => {
            if args.json {
                emit_json(&report);
            } else {
                print_human_report(&report);
            }
            let all_complete = report
                .entries
                .iter()
                .all(|entry| entry.status == EntryStatus::Complete);
            if all_complete { 0 } else { 1 }
        }
        Err(CaptureError::Config(err)) => {
            eprintln!("error: {err}");
            2
        }
        Err(CaptureError::Run {
            code,
            message,
            partial_report,
        }) => {
            if args.json {
                let report = partial_report.unwrap_or_else(|| {
                    let now = now_rfc3339();
                    CaptureReport {
                        schema_version: 1,
                        tool_version: env!("CARGO_PKG_VERSION").to_string(),
                        destination: destination_display(Path::new(&args.dir)),
                        started_at: now.clone(),
                        finished_at: now,
                        error: Some(RunErrorInfo {
                            code,
                            message: message.clone(),
                        }),
                        entries: Vec::new(),
                    }
                });
                emit_json(&report);
            } else {
                if let Some(report) = &partial_report {
                    print_entries(report);
                }
                eprintln!("error: {code}: {message}");
            }
            1
        }
    }
}

fn emit_json(report: &CaptureReport) {
    match serde_json::to_string(report) {
        Ok(json) => println!("{json}"),
        Err(err) => eprintln!("error: failed to serialize report: {err}"),
    }
}

fn join_display(destination: &str, relative: &str) -> String {
    if destination == "." {
        format!("./{relative}")
    } else if destination == "/" {
        format!("/{relative}")
    } else {
        format!("{destination}/{relative}")
    }
}

fn print_human_report(report: &CaptureReport) {
    if let Some(error) = &report.error {
        eprintln!("error: {error}");
    }
    print_entries(report);
    println!(
        "manifest: {}",
        join_display(&report.destination, "grubby-hands-manifest.json")
    );
}

fn print_entries(report: &CaptureReport) {
    for entry in &report.entries {
        print_entry(&report.destination, entry);
    }
}

fn print_entry(destination: &str, entry: &CaptureEntry) {
    match entry.status {
        EntryStatus::Complete => {
            let bundle = entry
                .bundle
                .as_deref()
                .map(|rel| join_display(destination, rel))
                .unwrap_or_else(|| "-".to_string());
            println!(
                "complete  {} -> {} (warnings: {})",
                entry.source_url, bundle, entry.warnings
            );
        }
        EntryStatus::Partial => {
            let bundle = entry
                .bundle
                .as_deref()
                .map(|rel| join_display(destination, rel))
                .unwrap_or_else(|| "-".to_string());
            println!(
                "partial   {} -> {} (warnings: {})",
                entry.source_url, bundle, entry.warnings
            );
        }
        EntryStatus::Failed => {
            let error_text = entry
                .error
                .as_ref()
                .map(|err| err.to_string())
                .unwrap_or_else(|| "unknown error".to_string());
            match (&entry.bundle, entry.retained) {
                (Some(bundle), true) => println!(
                    "failed (retained) {} -> {} (warnings: {}) {}",
                    entry.source_url,
                    join_display(destination, bundle),
                    entry.warnings,
                    error_text
                ),
                (Some(bundle), false) => println!(
                    "failed    {} -> {} {}",
                    entry.source_url,
                    join_display(destination, bundle),
                    error_text
                ),
                (None, _) => println!("failed    {}: {}", entry.source_url, error_text),
            }
        }
    }
}

fn destination_display(path: &Path) -> String {
    let mut absolute = false;
    let mut prefix = String::new();
    let mut parts: Vec<String> = Vec::new();
    for comp in path.components() {
        match comp {
            Component::Prefix(p) => prefix.push_str(&p.as_os_str().to_string_lossy()),
            Component::RootDir => absolute = true,
            Component::CurDir => {}
            Component::ParentDir => {
                if let Some(last) = parts.last()
                    && last != ".."
                {
                    parts.pop();
                    continue;
                }
                if !absolute {
                    parts.push("..".to_string());
                }
            }
            Component::Normal(part) => parts.push(part.to_string_lossy().into_owned()),
        }
    }
    let joined = parts.join("/");
    if !prefix.is_empty() {
        let sep = if joined.is_empty() { "" } else { "/" };
        format!("{prefix}{sep}{joined}")
    } else if absolute {
        format!("/{joined}")
    } else if joined.is_empty() {
        ".".to_string()
    } else {
        joined
    }
}

fn now_rfc3339() -> String {
    let now = time::OffsetDateTime::now_utc();
    format!(
        "{:04}-{:02}-{:02}T{:02}:{:02}:{:02}Z",
        now.year(),
        u8::from(now.month()),
        now.day(),
        now.hour(),
        now.minute(),
        now.second()
    )
}
