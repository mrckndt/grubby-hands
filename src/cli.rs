//! CLI argument parsing, output formatting, and exit-code mapping.
//!
//! This module belongs to the binary only. It maps library results to stdout/stderr and
//! exit codes and never influences library behavior.

use std::env;
use std::fs;
use std::path::{Component, Path, PathBuf};
use std::time::Duration;

use clap::{Args, Parser, Subcommand, ValueEnum};
use grubby_hands::{
    BrowserEngine, CaptureConfig, CaptureEntry, CaptureError, CaptureReport, EntryStatus,
    RenderMode, RunErrorInfo,
};

const SKILL_NAME: &str = "grubby-hands";
const SKILL_FILES: &[(&str, &str)] = &[
    ("SKILL.md", include_str!("../skills/grubby-hands/SKILL.md")),
    (
        "scripts/install.sh",
        include_str!("../skills/grubby-hands/scripts/install.sh"),
    ),
];
const CLAUDE_SKILL_LINK_TARGET: &str = "../../.agents/skills/grubby-hands";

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
        Some(Command::InstallSkill { global, .. }) => run_install_skill(global),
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

fn run_install_skill(global: bool) -> i32 {
    let root = if global {
        match env::var_os("HOME") {
            Some(home) if !home.is_empty() => PathBuf::from(home),
            _ => {
                eprintln!("error: HOME is not set; cannot install the skill globally");
                return 1;
            }
        }
    } else {
        match env::current_dir() {
            Ok(dir) => dir,
            Err(err) => {
                eprintln!("error: failed to determine current directory: {err}");
                return 1;
            }
        }
    };
    match install_skill(&root, global) {
        Ok(summary) => {
            println!("{summary}");
            0
        }
        Err(err) => {
            eprintln!("error: {err}");
            1
        }
    }
}

fn install_skill(root: &Path, global: bool) -> Result<String, String> {
    let agents_skills = root.join(".agents/skills");
    let agents_skill = agents_skills.join(SKILL_NAME);
    let claude_skills = root.join(".claude/skills");
    let claude_entry = claude_skills.join(SKILL_NAME);

    check_parent_directories(root, &agents_skills)?;
    check_agents_target(&agents_skill)?;
    check_agents_files(&agents_skill)?;
    let skip_claude_link = paths_resolve_to_same_dir(&claude_skills, &agents_skills);
    if !skip_claude_link {
        check_claude_entry(root, &claude_skills, &claude_entry)?;
    }

    for (relative, content) in SKILL_FILES {
        let destination = agents_skill.join(relative);
        write_skill_file(&destination, content, *relative == "scripts/install.sh")?;
    }

    if !skip_claude_link {
        ensure_claude_link(&claude_skills, &claude_entry)?;
    }

    let scope = if global { "global" } else { "project" };
    let agents_display = if global {
        "~/.agents/skills/grubby-hands"
    } else {
        ".agents/skills/grubby-hands"
    };
    if skip_claude_link {
        Ok(format!(
            "installed grubby-hands skill ({scope}) at {agents_display}; .claude/skills already resolves to .agents/skills"
        ))
    } else {
        let claude_display = if global {
            "~/.claude/skills/grubby-hands"
        } else {
            ".claude/skills/grubby-hands"
        };
        Ok(format!(
            "installed grubby-hands skill ({scope}) at {agents_display} (claude: {claude_display})"
        ))
    }
}

fn check_parent_directories(root: &Path, agents_skills: &Path) -> Result<(), String> {
    for parent in [root.join(".agents"), agents_skills.to_path_buf()] {
        match fs::metadata(&parent) {
            Ok(meta) if meta.is_dir() => {}
            Ok(_) => {
                return Err(format!(
                    "{} exists but is not a directory",
                    parent.display()
                ));
            }
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => {}
            Err(err) => {
                return Err(format!("failed to inspect {}: {err}", parent.display()));
            }
        }
    }
    Ok(())
}

fn check_agents_target(agents_skill: &Path) -> Result<(), String> {
    match fs::symlink_metadata(agents_skill) {
        Ok(meta) if meta.file_type().is_dir() && !meta.file_type().is_symlink() => Ok(()),
        Ok(_) => Err(format!(
            "{} exists but is not a real directory",
            agents_skill.display()
        )),
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(err) => Err(format!(
            "failed to inspect {}: {err}",
            agents_skill.display()
        )),
    }
}

fn check_agents_files(agents_skill: &Path) -> Result<(), String> {
    for (relative, _) in SKILL_FILES {
        let mut current = agents_skill.to_path_buf();
        let mut components = Path::new(relative).components().peekable();
        while let Some(component) = components.next() {
            let Component::Normal(part) = component else {
                return Err(format!("invalid embedded skill path: {relative}"));
            };
            current.push(part);
            let is_directory = components.peek().is_some();
            match fs::symlink_metadata(&current) {
                Ok(meta) if is_directory => {
                    if meta.file_type().is_symlink() || !meta.file_type().is_dir() {
                        return Err(format!(
                            "{} must be a real directory; refusing to write through it",
                            current.display()
                        ));
                    }
                }
                Ok(meta) => {
                    if meta.file_type().is_symlink() || !meta.file_type().is_file() {
                        return Err(format!(
                            "{} must be a regular file; refusing to replace it",
                            current.display()
                        ));
                    }
                }
                Err(err) if err.kind() == std::io::ErrorKind::NotFound => {}
                Err(err) => {
                    return Err(format!("failed to inspect {}: {err}", current.display()));
                }
            }
        }
    }
    Ok(())
}

fn check_claude_entry(
    root: &Path,
    claude_skills: &Path,
    claude_entry: &Path,
) -> Result<(), String> {
    let claude_dir = root.join(".claude");
    match fs::symlink_metadata(&claude_dir) {
        Ok(meta) if meta.file_type().is_symlink() => {
            return Err(format!(
                "{} is a symlink; refusing to install through a symlinked .claude directory",
                claude_dir.display()
            ));
        }
        Ok(meta) if meta.file_type().is_dir() => {}
        Ok(_) => {
            return Err(format!(
                "{} exists but is not a directory",
                claude_dir.display()
            ));
        }
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => {}
        Err(err) => {
            return Err(format!("failed to inspect {}: {err}", claude_dir.display()));
        }
    }
    match fs::symlink_metadata(claude_skills) {
        Ok(meta) if meta.file_type().is_symlink() => {
            return Err(format!(
                "{} is a symlink that does not resolve to the agents skills directory; refusing to install through it",
                claude_skills.display()
            ));
        }
        Ok(meta) if meta.file_type().is_dir() => {}
        Ok(_) => {
            return Err(format!(
                "{} exists but is not a directory",
                claude_skills.display()
            ));
        }
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => {}
        Err(err) => {
            return Err(format!(
                "failed to inspect {}: {err}",
                claude_skills.display()
            ));
        }
    }
    match fs::symlink_metadata(claude_entry) {
        Ok(meta) if meta.file_type().is_symlink() => Ok(()),
        Ok(_) => Err(format!(
            "{} is a real file or directory; refusing to replace it",
            claude_entry.display()
        )),
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(err) => Err(format!(
            "failed to inspect {}: {err}",
            claude_entry.display()
        )),
    }
}

fn write_skill_file(path: &Path, content: &str, executable: bool) -> Result<(), String> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)
            .map_err(|err| format!("failed to create {}: {err}", parent.display()))?;
    }
    fs::write(path, content).map_err(|err| format!("failed to write {}: {err}", path.display()))?;
    if executable {
        set_executable(path)?;
    }
    Ok(())
}

#[cfg(unix)]
fn set_executable(path: &Path) -> Result<(), String> {
    use std::os::unix::fs::PermissionsExt;

    let mut permissions = fs::metadata(path)
        .map_err(|err| format!("failed to inspect {}: {err}", path.display()))?
        .permissions();
    permissions.set_mode(0o755);
    fs::set_permissions(path, permissions)
        .map_err(|err| format!("failed to set permissions on {}: {err}", path.display()))
}

#[cfg(not(unix))]
fn set_executable(_path: &Path) -> Result<(), String> {
    Ok(())
}

fn ensure_claude_link(claude_skills: &Path, claude_entry: &Path) -> Result<(), String> {
    fs::create_dir_all(claude_skills)
        .map_err(|err| format!("failed to create {}: {err}", claude_skills.display()))?;
    match fs::symlink_metadata(claude_entry) {
        Ok(meta) if meta.file_type().is_symlink() => fs::remove_file(claude_entry)
            .map_err(|err| format!("failed to replace {}: {err}", claude_entry.display()))?,
        Ok(_) => {
            return Err(format!(
                "{} is a real file or directory; refusing to replace it",
                claude_entry.display()
            ));
        }
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => {}
        Err(err) => {
            return Err(format!(
                "failed to inspect {}: {err}",
                claude_entry.display()
            ));
        }
    }
    create_symlink(Path::new(CLAUDE_SKILL_LINK_TARGET), claude_entry)
}

#[cfg(unix)]
fn create_symlink(target: &Path, link: &Path) -> Result<(), String> {
    std::os::unix::fs::symlink(target, link)
        .map_err(|err| format!("failed to create symlink {}: {err}", link.display()))
}

#[cfg(not(unix))]
fn create_symlink(_target: &Path, link: &Path) -> Result<(), String> {
    Err(format!(
        "cannot create symlink {}: symlinks are not supported on this platform",
        link.display()
    ))
}

fn paths_resolve_to_same_dir(first: &Path, second: &Path) -> bool {
    if let (Ok(first_canonical), Ok(second_canonical)) =
        (fs::canonicalize(first), fs::canonicalize(second))
        && first_canonical == second_canonical
    {
        return true;
    }
    let Ok(meta) = fs::symlink_metadata(first) else {
        return false;
    };
    if !meta.file_type().is_symlink() {
        return false;
    }
    let Ok(target) = fs::read_link(first) else {
        return false;
    };
    let resolved = if target.is_absolute() {
        target
    } else {
        let parent = first.parent().unwrap_or_else(|| Path::new("."));
        parent.join(target)
    };
    if let (Ok(resolved_canonical), Ok(second_canonical)) =
        (fs::canonicalize(&resolved), fs::canonicalize(second))
    {
        return resolved_canonical == second_canonical;
    }
    match (absolute_lexical(&resolved), absolute_lexical(second)) {
        (Some(resolved), Some(second)) => resolved == second,
        _ => false,
    }
}

fn absolute_lexical(path: &Path) -> Option<PathBuf> {
    let absolute = if path.is_absolute() {
        path.to_path_buf()
    } else {
        env::current_dir().ok()?.join(path)
    };
    let mut normalized = PathBuf::new();
    for component in absolute.components() {
        match component {
            Component::CurDir => {}
            Component::ParentDir => {
                normalized.pop();
            }
            Component::Prefix(_) | Component::RootDir | Component::Normal(_) => {
                normalized.push(component.as_os_str());
            }
        }
    }
    Some(normalized)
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
                print_entries(&report);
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

fn print_entries(report: &CaptureReport) {
    for entry in &report.entries {
        print_entry(&report.destination, entry);
    }
}

fn print_entry(destination: &str, entry: &CaptureEntry) {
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
