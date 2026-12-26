//! `install-skill`: write the embedded Agent Skill into `.agents/skills` and link it from
//! `.claude/skills`, refusing to write through symlinks or replace user files.

use std::env;
use std::fs::{self, Metadata};
use std::path::{Component, Path, PathBuf};

const SKILL_NAME: &str = "grubby-hands";
/// Skill files as `(relative path, content, executable)`.
const SKILL_FILES: &[(&str, &str, bool)] = &[
    (
        "SKILL.md",
        include_str!("../../skills/grubby-hands/SKILL.md"),
        false,
    ),
    (
        "scripts/install.sh",
        include_str!("../../skills/grubby-hands/scripts/install.sh"),
        true,
    ),
];
const CLAUDE_SKILL_LINK_TARGET: &str = "../../.agents/skills/grubby-hands";

/// Run `install-skill` into the project (current directory) or global (`$HOME`) scope
/// and return the process exit code.
pub(super) fn run(global: bool) -> i32 {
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
    check_agents_files(&agents_skill)?;
    let skip_claude_link = paths_resolve_to_same_dir(&claude_skills, &agents_skills);
    if !skip_claude_link {
        check_claude_entry(root, &claude_skills, &claude_entry)?;
    }

    for (relative, content, executable) in SKILL_FILES {
        let destination = agents_skill.join(relative);
        write_skill_file(&destination, content, *executable)?;
    }

    if !skip_claude_link {
        ensure_claude_link(&claude_skills, &claude_entry)?;
    }

    let scope = if global { "global" } else { "project" };
    let home_prefix = if global { "~/" } else { "" };
    let agents_display = format!("{home_prefix}.agents/skills/{SKILL_NAME}");
    if skip_claude_link {
        Ok(format!(
            "installed grubby-hands skill ({scope}) at {agents_display}; .claude/skills already resolves to .agents/skills"
        ))
    } else {
        Ok(format!(
            "installed grubby-hands skill ({scope}) at {agents_display} (claude: {home_prefix}.claude/skills/{SKILL_NAME})"
        ))
    }
}

/// `symlink_metadata` of `path` without following a final symlink (so a symlink is
/// neither `is_file` nor `is_dir`), or `None` when the path does not exist.
fn probe(path: &Path) -> Result<Option<Metadata>, String> {
    match fs::symlink_metadata(path) {
        Ok(meta) => Ok(Some(meta)),
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(err) => Err(format!("failed to inspect {}: {err}", path.display())),
    }
}

fn check_parent_directories(root: &Path, agents_skills: &Path) -> Result<(), String> {
    for parent in [root.join(".agents"), agents_skills.to_path_buf()] {
        // Parents may be symlinks to directories, so this follows them.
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

/// Walk the skill directory and every embedded file path below it: existing directories
/// must be real directories and existing files regular files, never symlinks.
fn check_agents_files(agents_skill: &Path) -> Result<(), String> {
    check_real_directory(agents_skill)?;
    for (relative, _, _) in SKILL_FILES {
        let mut current = agents_skill.to_path_buf();
        let mut components = Path::new(relative).components().peekable();
        while let Some(component) = components.next() {
            let Component::Normal(part) = component else {
                return Err(format!("invalid embedded skill path: {relative}"));
            };
            current.push(part);
            if components.peek().is_some() {
                check_real_directory(&current)?;
            } else if let Some(meta) = probe(&current)?
                && !meta.file_type().is_file()
            {
                return Err(format!(
                    "{} must be a regular file; refusing to replace it",
                    current.display()
                ));
            }
        }
    }
    Ok(())
}

fn check_real_directory(path: &Path) -> Result<(), String> {
    match probe(path)? {
        Some(meta) if !meta.file_type().is_dir() => Err(format!(
            "{} must be a real directory; refusing to write through it",
            path.display()
        )),
        _ => Ok(()),
    }
}

fn check_claude_entry(
    root: &Path,
    claude_skills: &Path,
    claude_entry: &Path,
) -> Result<(), String> {
    let claude_dir = root.join(".claude");
    for (dir, symlink_problem) in [
        (
            claude_dir.as_path(),
            "is a symlink; refusing to install through a symlinked .claude directory",
        ),
        (
            claude_skills,
            "is a symlink that does not resolve to the agents skills directory; refusing to install through it",
        ),
    ] {
        match probe(dir)? {
            Some(meta) if meta.file_type().is_symlink() => {
                return Err(format!("{} {symlink_problem}", dir.display()));
            }
            Some(meta) if !meta.file_type().is_dir() => {
                return Err(format!("{} exists but is not a directory", dir.display()));
            }
            _ => {}
        }
    }
    existing_claude_link(claude_entry).map(|_| ())
}

/// Whether `claude_entry` is an existing symlink (`true`) or absent (`false`); a real
/// file or directory there is never replaced.
fn existing_claude_link(claude_entry: &Path) -> Result<bool, String> {
    match probe(claude_entry)? {
        Some(meta) if meta.file_type().is_symlink() => Ok(true),
        Some(_) => Err(format!(
            "{} is a real file or directory; refusing to replace it",
            claude_entry.display()
        )),
        None => Ok(false),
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
    // Re-checked after the skill files were written: the entry may have changed since.
    if existing_claude_link(claude_entry)? {
        fs::remove_file(claude_entry)
            .map_err(|err| format!("failed to replace {}: {err}", claude_entry.display()))?;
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
