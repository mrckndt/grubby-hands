mod common;

use std::fs;
use std::path::{Path, PathBuf};

use common::*;

#[cfg(unix)]
use std::os::unix::fs::{PermissionsExt, symlink};

fn repo_path(relative: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join(relative)
}

fn assert_executable(path: &Path) {
    #[cfg(unix)]
    {
        let mode = fs::metadata(path).unwrap().permissions().mode();
        assert!(
            mode & 0o111 != 0,
            "{} should be executable, mode {:o}",
            path.display(),
            mode
        );
    }
    #[cfg(not(unix))]
    let _ = path;
}

#[test]
fn install_skill_defaults_to_project_layout_and_embeds_skill_files() {
    let dir = TestDir::new("install-skill-project");
    let cwd = dir.join("project");
    fs::create_dir_all(&cwd).unwrap();

    let run = run_cli(&["install-skill"], &cwd);
    assert_eq!(
        run.code(),
        0,
        "stdout:\n{}\nstderr:\n{}",
        run.stdout,
        run.stderr
    );
    assert!(
        run.stdout.contains(".agents/skills/grubby-hands"),
        "summary should name the installed skill: {}",
        run.stdout
    );

    let skill_dir = cwd.join(".agents/skills/grubby-hands");
    let installed_skill = fs::read_to_string(skill_dir.join("SKILL.md")).unwrap();
    assert_eq!(
        installed_skill,
        fs::read_to_string(repo_path("skills/grubby-hands/SKILL.md")).unwrap(),
        "install-skill should embed the repository SKILL.md"
    );
    let installed_script = fs::read_to_string(skill_dir.join("scripts/install.sh")).unwrap();
    assert_eq!(
        installed_script,
        fs::read_to_string(repo_path("skills/grubby-hands/scripts/install.sh")).unwrap(),
        "install-skill should embed the repository install.sh"
    );
    assert_executable(&skill_dir.join("scripts/install.sh"));

    let claude_entry = cwd.join(".claude/skills/grubby-hands");
    let meta = fs::symlink_metadata(&claude_entry).unwrap();
    assert!(
        meta.file_type().is_symlink(),
        "Claude entry should be a symlink"
    );
    assert_eq!(
        fs::read_link(&claude_entry).unwrap(),
        PathBuf::from("../../.agents/skills/grubby-hands")
    );
    assert!(
        fs::symlink_metadata(cwd.join(".claude/skills"))
            .unwrap()
            .file_type()
            .is_dir(),
        ".claude/skills itself must remain a real directory"
    );
}

#[test]
fn install_skill_global_uses_home_roots() {
    let dir = TestDir::new("install-skill-global");
    let home = dir.join("home");
    let cwd = dir.join("project");
    fs::create_dir_all(&home).unwrap();
    fs::create_dir_all(&cwd).unwrap();

    let run = run_cli_env(
        &["install-skill", "--global"],
        &cwd,
        &[("HOME", home.to_str().unwrap())],
    );
    assert_eq!(
        run.code(),
        0,
        "stdout:\n{}\nstderr:\n{}",
        run.stdout,
        run.stderr
    );

    let skill_dir = home.join(".agents/skills/grubby-hands");
    assert!(skill_dir.join("SKILL.md").is_file());
    assert!(skill_dir.join("scripts/install.sh").is_file());
    let claude_entry = home.join(".claude/skills/grubby-hands");
    let meta = fs::symlink_metadata(&claude_entry).unwrap();
    assert!(meta.file_type().is_symlink());
    assert_eq!(
        fs::read_link(&claude_entry).unwrap(),
        PathBuf::from("../../.agents/skills/grubby-hands")
    );
    assert!(!cwd.join(".agents").exists());
    assert!(!cwd.join(".claude").exists());
}

#[test]
fn install_skill_rejects_conflicting_scope_flags() {
    let dir = TestDir::new("install-skill-conflict-flags");
    let run = run_cli(&["install-skill", "--project", "--global"], dir.path());
    assert_eq!(run.code(), 2, "stderr:\n{}", run.stderr);
    assert!(run.stderr.contains("--project") || run.stderr.contains("--global"));
    assert!(!dir.path().join(".agents").exists());
    assert!(!dir.path().join(".claude").exists());
}

#[cfg(unix)]
#[test]
fn install_skill_overwrites_skill_files_and_replaces_existing_symlink() {
    let dir = TestDir::new("install-skill-overwrite");
    let cwd = dir.join("project");
    let skill_dir = cwd.join(".agents/skills/grubby-hands");
    fs::create_dir_all(skill_dir.join("scripts")).unwrap();
    fs::write(skill_dir.join("SKILL.md"), "stale skill").unwrap();
    fs::write(skill_dir.join("scripts/install.sh"), "stale script").unwrap();
    fs::create_dir_all(cwd.join(".claude/skills")).unwrap();
    symlink("../somewhere-else", cwd.join(".claude/skills/grubby-hands")).unwrap();

    let run = run_cli(&["install-skill"], &cwd);
    assert_eq!(
        run.code(),
        0,
        "stdout:\n{}\nstderr:\n{}",
        run.stdout,
        run.stderr
    );
    assert_eq!(
        fs::read_to_string(skill_dir.join("SKILL.md")).unwrap(),
        fs::read_to_string(repo_path("skills/grubby-hands/SKILL.md")).unwrap()
    );
    assert_eq!(
        fs::read_link(cwd.join(".claude/skills/grubby-hands")).unwrap(),
        PathBuf::from("../../.agents/skills/grubby-hands")
    );
    assert_executable(&skill_dir.join("scripts/install.sh"));
}

#[cfg(unix)]
#[test]
fn install_skill_fails_without_changes_when_claude_entry_is_real_entry() {
    for as_dir in [true, false] {
        let dir = TestDir::new(if as_dir {
            "install-skill-claude-dir"
        } else {
            "install-skill-claude-file"
        });
        let cwd = dir.join("project");
        let skill_dir = cwd.join(".agents/skills/grubby-hands");
        fs::create_dir_all(&skill_dir).unwrap();
        fs::write(skill_dir.join("SKILL.md"), "existing skill").unwrap();
        let claude_entry = cwd.join(".claude/skills/grubby-hands");
        if as_dir {
            fs::create_dir_all(&claude_entry).unwrap();
            fs::write(claude_entry.join("marker"), "keep").unwrap();
        } else {
            fs::create_dir_all(claude_entry.parent().unwrap()).unwrap();
            fs::write(&claude_entry, "keep").unwrap();
        }

        let run = run_cli(&["install-skill"], &cwd);
        assert_eq!(run.code(), 1, "stderr:\n{}", run.stderr);
        assert!(!run.stderr.is_empty());
        assert_eq!(
            fs::read_to_string(skill_dir.join("SKILL.md")).unwrap(),
            "existing skill",
            "existing agents skill file must stay unchanged"
        );
        assert!(
            !skill_dir.join("scripts/install.sh").exists(),
            "no skill files should be written before conflict validation"
        );
        if as_dir {
            assert_eq!(
                fs::read_to_string(claude_entry.join("marker")).unwrap(),
                "keep"
            );
        } else {
            assert_eq!(fs::read_to_string(&claude_entry).unwrap(), "keep");
        }
    }
}

#[cfg(unix)]
#[test]
fn install_skill_fails_without_changes_when_agents_skill_contains_symlinks() {
    for kind in ["skill_file", "scripts_dir", "install_script"] {
        let dir = TestDir::new(&format!("install-skill-agents-symlink-{kind}"));
        let cwd = dir.join("project");
        let skill_dir = cwd.join(".agents/skills/grubby-hands");
        let outside_dir = dir.join("outside-dir");
        let outside_file = dir.join("outside-file");
        fs::create_dir_all(&skill_dir).unwrap();
        fs::create_dir_all(&outside_dir).unwrap();
        fs::write(&outside_file, "outside content").unwrap();

        match kind {
            "skill_file" => {
                symlink(&outside_file, skill_dir.join("SKILL.md")).unwrap();
            }
            "scripts_dir" => {
                symlink(&outside_dir, skill_dir.join("scripts")).unwrap();
            }
            "install_script" => {
                fs::create_dir_all(skill_dir.join("scripts")).unwrap();
                fs::write(skill_dir.join("SKILL.md"), "existing skill").unwrap();
                symlink(&outside_file, skill_dir.join("scripts/install.sh")).unwrap();
            }
            _ => unreachable!(),
        }

        let run = run_cli(&["install-skill"], &cwd);
        assert_eq!(
            run.code(),
            1,
            "kind {kind} must fail\nstdout:\n{}\nstderr:\n{}",
            run.stdout,
            run.stderr
        );
        assert!(
            !run.stderr.is_empty(),
            "kind {kind} should explain the conflict"
        );
        assert_eq!(
            fs::read_to_string(&outside_file).unwrap(),
            "outside content",
            "kind {kind} must not modify files outside the skill directory"
        );
        assert!(
            !outside_dir.join("install.sh").exists(),
            "kind {kind} must not write through symlinked directories"
        );
        if kind == "install_script" {
            assert_eq!(
                fs::read_to_string(skill_dir.join("SKILL.md")).unwrap(),
                "existing skill",
                "no skill file may be overwritten before all conflict checks pass"
            );
            let link = skill_dir.join("scripts/install.sh");
            assert!(
                fs::symlink_metadata(&link)
                    .unwrap()
                    .file_type()
                    .is_symlink()
            );
            assert_eq!(fs::read_link(&link).unwrap(), outside_file);
        } else if kind == "skill_file" {
            let link = skill_dir.join("SKILL.md");
            assert!(
                fs::symlink_metadata(&link)
                    .unwrap()
                    .file_type()
                    .is_symlink()
            );
            assert_eq!(fs::read_link(&link).unwrap(), outside_file);
            assert!(
                !skill_dir.join("scripts").exists(),
                "kind {kind} must not add skill files on failure"
            );
        } else {
            assert!(
                !skill_dir.join("SKILL.md").exists(),
                "kind {kind} must not add skill files on failure"
            );
            let link = skill_dir.join("scripts");
            assert!(
                fs::symlink_metadata(&link)
                    .unwrap()
                    .file_type()
                    .is_symlink()
            );
            assert_eq!(fs::read_link(&link).unwrap(), outside_dir);
        }
        assert!(
            !cwd.join(".claude/skills/grubby-hands").exists(),
            "kind {kind} must not create the Claude entry on failure"
        );
    }
}

#[cfg(unix)]
#[test]
fn install_skill_rejects_claude_skills_symlink_to_other_directory() {
    let dir = TestDir::new("install-skill-claude-skills-other-link");
    let cwd = dir.join("project");
    let other = dir.join("other-skills");
    let skill_dir = cwd.join(".agents/skills/grubby-hands");
    fs::create_dir_all(&other).unwrap();
    fs::create_dir_all(&skill_dir).unwrap();
    fs::write(skill_dir.join("SKILL.md"), "existing skill").unwrap();
    fs::create_dir_all(cwd.join(".claude")).unwrap();
    symlink(&other, cwd.join(".claude/skills")).unwrap();

    let run = run_cli(&["install-skill"], &cwd);
    assert_eq!(
        run.code(),
        1,
        "stdout:\n{}\nstderr:\n{}",
        run.stdout,
        run.stderr
    );
    assert!(!run.stderr.is_empty());
    assert!(
        !other.join("grubby-hands").exists(),
        "must not create a skill entry inside the other directory"
    );
    assert_eq!(
        fs::read_to_string(skill_dir.join("SKILL.md")).unwrap(),
        "existing skill",
        "no skill files may be written before all conflict checks pass"
    );
    assert!(!skill_dir.join("scripts/install.sh").exists());
    let claude_skills = cwd.join(".claude/skills");
    assert!(
        fs::symlink_metadata(&claude_skills)
            .unwrap()
            .file_type()
            .is_symlink()
    );
    assert_eq!(fs::read_link(&claude_skills).unwrap(), other);
}

#[cfg(unix)]
#[test]
fn install_skill_rejects_symlinked_claude_ancestor() {
    let dir = TestDir::new("install-skill-claude-ancestor-symlink");
    let cwd = dir.join("project");
    let external = dir.join("external-claude");
    fs::create_dir_all(cwd.join(".agents")).unwrap();
    fs::create_dir_all(&external).unwrap();
    symlink(&external, cwd.join(".claude")).unwrap();

    let run = run_cli(&["install-skill"], &cwd);
    assert_eq!(
        run.code(),
        1,
        "stdout:\n{}\nstderr:\n{}",
        run.stdout,
        run.stderr
    );
    assert!(!run.stderr.is_empty());
    assert!(
        !cwd.join(".agents/skills/grubby-hands").exists(),
        "must reject a symlinked .claude ancestor before writing agents skill files"
    );
    assert!(
        !external.join("skills/grubby-hands").exists(),
        "must not write through a symlinked .claude ancestor"
    );
}

#[cfg(unix)]
#[test]
fn install_skill_skips_nested_symlink_when_claude_skills_already_links_to_agents_skills() {
    let dir = TestDir::new("install-skill-claude-dir-link");
    let cwd = dir.join("project");
    fs::create_dir_all(cwd.join(".agents/skills")).unwrap();
    fs::create_dir_all(cwd.join(".claude")).unwrap();
    symlink("../.agents/skills", cwd.join(".claude/skills")).unwrap();

    let run = run_cli(&["install-skill"], &cwd);
    assert_eq!(
        run.code(),
        0,
        "stdout:\n{}\nstderr:\n{}",
        run.stdout,
        run.stderr
    );
    let claude_skills = cwd.join(".claude/skills");
    assert!(
        fs::symlink_metadata(&claude_skills)
            .unwrap()
            .file_type()
            .is_symlink(),
        ".claude/skills must stay the existing symlink"
    );
    let claude_entry = claude_skills.join("grubby-hands");
    let meta = fs::symlink_metadata(&claude_entry).unwrap();
    assert!(
        meta.file_type().is_dir() && !meta.file_type().is_symlink(),
        "no nested symlink should be created when .claude/skills resolves to .agents/skills"
    );
    assert!(claude_entry.join("SKILL.md").is_file());
}

#[test]
fn skill_package_and_install_docs_are_present_and_valid() {
    let skill_path = repo_path("skills/grubby-hands/SKILL.md");
    let skill = fs::read_to_string(&skill_path).unwrap();
    let rest = skill
        .strip_prefix("---\n")
        .expect("SKILL.md must start with frontmatter");
    let end = rest.find("\n---\n").expect("SKILL.md frontmatter end");
    let frontmatter = &rest[..end];
    assert!(
        frontmatter
            .lines()
            .any(|line| line.trim() == "name: grubby-hands"),
        "SKILL.md name must be grubby-hands:\n{frontmatter}"
    );
    let description = frontmatter
        .lines()
        .find_map(|line| line.trim().strip_prefix("description: "))
        .expect("SKILL.md description is required")
        .trim()
        .trim_matches('"');
    assert!(!description.is_empty());
    assert!(description.len() <= 1024);
    assert!(
        !frontmatter.contains("disable-model-invocation"),
        "skill must stay model-invocable"
    );
    assert!(skill.contains("--json"));
    assert!(skill.contains("index.md"));
    assert!(skill.contains("untrusted"));
    assert!(skill.contains("install-browser"));
    assert!(skill.contains("research/grubby-hands"));
    assert!(skill.contains("scratch/grubby-hands"));
    assert!(skill.contains("tmp/grubby-hands"));

    let script = repo_path("skills/grubby-hands/scripts/install.sh");
    let script_text = fs::read_to_string(&script).unwrap();
    assert!(script_text.starts_with("#!/bin/sh\n"));
    assert_executable(&script);

    let install_md = fs::read_to_string(repo_path("INSTALL.md")).unwrap();
    for required in [
        "install-skill",
        ".agents/skills",
        ".claude/skills",
        "install.sh",
        "--global",
        "raw.githubusercontent.com/mrckndt/grubby-hands",
        "github.com/mrckndt/grubby-hands",
        "cargo",
    ] {
        assert!(
            install_md.contains(required),
            "INSTALL.md should document {required}"
        );
    }

    let claude_marketplace = read_json(&repo_path(".claude-plugin/marketplace.json"));
    assert_eq!(claude_marketplace["plugins"][0]["name"], "grubby-hands");
    let claude_plugin = read_json(&repo_path(".claude-plugin/plugin.json"));
    assert_eq!(claude_plugin["name"], "grubby-hands");
    let cursor_marketplace = read_json(&repo_path(".cursor-plugin/marketplace.json"));
    assert_eq!(cursor_marketplace["plugins"][0]["name"], "grubby-hands");
    let cursor_plugin = read_json(&repo_path(".cursor-plugin/plugin.json"));
    assert_eq!(cursor_plugin["name"], "grubby-hands");
    let skills_ref = cursor_plugin["skills"].as_str().unwrap();
    assert!(
        repo_path(skills_ref)
            .join("grubby-hands/SKILL.md")
            .is_file()
    );

    let workflow = fs::read_to_string(repo_path(".github/workflows/release.yml")).unwrap();
    for required in [
        "aarch64-apple-darwin",
        "x86_64-unknown-linux-gnu",
        "aarch64-unknown-linux-gnu",
        "SHA256SUMS",
        "forge.spa5.dev",
    ] {
        assert!(
            workflow.contains(required),
            "release workflow should contain {required}"
        );
    }
}
