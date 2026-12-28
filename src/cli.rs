//! CLI argument parsing, output formatting, and exit-code mapping.
//!
//! This module belongs to the binary only. It maps library results to stdout/stderr and
//! exit codes and never influences library behavior.

use clap::{Args, Parser, Subcommand, ValueEnum};
use grubby_hands::{
    BrowserEngine, CaptureConfig, CaptureEntry, CaptureError, CaptureReport, EntryStatus,
    LinkScope, RenderMode,
};

mod install_skill;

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

#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum)]
enum ScopeArg {
    Host,
    Any,
}

impl From<ScopeArg> for LinkScope {
    fn from(value: ScopeArg) -> Self {
        match value {
            ScopeArg::Host => LinkScope::Host,
            ScopeArg::Any => LinkScope::Any,
        }
    }
}

fn parse_duration(raw: &str) -> Result<humantime::Duration, String> {
    humantime::parse_duration(raw)
        .map(humantime::Duration::from)
        .map_err(|err| format!("invalid duration {raw:?}: {err}"))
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
    #[arg(
        long,
        value_name = "DURATION",
        default_value_t = humantime::Duration::from(CaptureConfig::DEFAULT_DELAY),
        value_parser = parse_duration
    )]
    delay: humantime::Duration,

    /// Global scheduler permits across hosts
    #[arg(long, value_name = "N", default_value_t = CaptureConfig::DEFAULT_CONCURRENCY)]
    concurrency: usize,

    /// HTTP request-attempt and browser navigation/load timeout
    #[arg(
        long,
        value_name = "DURATION",
        default_value_t = humantime::Duration::from(CaptureConfig::DEFAULT_TIMEOUT),
        value_parser = parse_duration
    )]
    timeout: humantime::Duration,

    /// HTTP retries after the initial attempt
    #[arg(long, value_name = "N", default_value_t = CaptureConfig::DEFAULT_RETRIES)]
    retries: u32,

    /// Override the HTTP user agent
    #[arg(long, value_name = "STRING")]
    user_agent: Option<String>,

    /// Follow links in captured pages up to N links away (0 follows none)
    #[arg(long, value_name = "N", default_value_t = CaptureConfig::DEFAULT_DEPTH)]
    depth: u32,

    /// Most followed pages per run [default: 15; requires --depth 1 or more]
    #[arg(long, value_name = "N", value_parser = clap::value_parser!(u32).range(1..))]
    max_pages: Option<u32>,

    /// Which hosts links may lead to [default: host; requires --depth 1 or more]
    #[arg(long, value_enum)]
    scope: Option<ScopeArg>,

    /// Download linked document files (PDF, CSV, EPUB, TXT) [default on]
    #[arg(long = "documents", conflicts_with = "no_documents")]
    documents: bool,

    /// Do not download linked document files
    #[arg(long = "no-documents", conflicts_with = "documents")]
    no_documents: bool,

    /// Download linked risky Office documents (doc, docx, docm, xls, xlsx, etc.)
    #[arg(long = "risky-documents")]
    risky_documents: bool,

    /// Download linked archive, image, audio/video, and font files
    #[arg(long = "attachments")]
    attachments: bool,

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
    /// Install the grubby-hands Agent Skill into standard skill directories
    #[command(name = "install-skill")]
    InstallSkill {
        /// Install into the current project's skill directories
        #[arg(long, conflicts_with = "global")]
        project: bool,
        /// Install into the user's home skill directories
        #[arg(long, conflicts_with = "project")]
        global: bool,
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
        Some(Command::InstallSkill { global, .. }) => install_skill::run(global),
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
    if args.depth == 0 && (args.max_pages.is_some() || args.scope.is_some()) {
        eprintln!("error: --max-pages and --scope require --depth 1 or more");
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
        .with_delay(args.delay.into())
        .with_concurrency(args.concurrency)
        .with_timeout(args.timeout.into())
        .with_retries(args.retries)
        .with_depth(args.depth)
        .with_max_pages(args.max_pages.unwrap_or(CaptureConfig::DEFAULT_MAX_PAGES))
        .with_scope(
            args.scope
                .map_or(CaptureConfig::DEFAULT_SCOPE, LinkScope::from),
        )
        .with_documents(args.documents || !args.no_documents)
        .with_risky_documents(args.risky_documents)
        .with_attachments(args.attachments);
    if let Some(user_agent) = args.user_agent {
        config = config.with_user_agent(user_agent);
    }

    match grubby_hands::capture_blocking(&args.urls, &config) {
        Ok(report) => {
            if args.json {
                emit_json(&report);
            } else {
                print_entries(&report);
            }
            // Only Seed URLs decide the exit code; followed pages never fail a run.
            let seeds_complete = report
                .entries
                .iter()
                .filter(|entry| entry.depth == 0)
                .all(|entry| entry.status == EntryStatus::Complete);
            if seeds_complete { 0 } else { 1 }
        }
        Err(CaptureError::Config(err)) => {
            eprintln!("error: {err}");
            2
        }
        Err(CaptureError::Run {
            code,
            message,
            report,
        }) => {
            if args.json {
                emit_json(&report);
            } else {
                print_entries(&report);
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

fn print_entries(report: &CaptureReport) {
    for entry in &report.entries {
        print_entry(&report.destination, entry);
    }
    let not_followed = report.links_not_followed;
    if not_followed.robots > 0 || not_followed.budget > 0 {
        println!(
            "links not followed: robots.txt: {}, budget: {}",
            not_followed.robots, not_followed.budget
        );
    }
}

fn print_entry(destination: &str, entry: &CaptureEntry) {
    if entry.depth > 0 {
        print!("[depth {}] ", entry.depth);
    }
    match entry.status {
        EntryStatus::Complete | EntryStatus::Partial => {
            let bundle = entry
                .bundle
                .as_deref()
                .map(|rel| join_display(destination, rel))
                .unwrap_or_else(|| "-".to_string());
            println!(
                "{:<9} {} -> {} (warnings: {})",
                entry.status.as_str(),
                entry.source_url,
                bundle,
                entry.warnings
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
