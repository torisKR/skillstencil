//! Windows NTFS hard-link policy parity checks. No privileges are required,
//! and both link names belong to the same disposable temp workspace.
#![cfg(windows)]

use std::{
    fs,
    path::{Path, PathBuf},
    process::{Command, Output},
    time::{SystemTime, UNIX_EPOCH},
};

struct Workspace(PathBuf);

impl Workspace {
    fn new() -> Self {
        let stamp = SystemTime::now().duration_since(UNIX_EPOCH).unwrap();
        let path = std::env::temp_dir().join(format!(
            "skillstencil-hardlink-{}-{}",
            std::process::id(),
            stamp.as_nanos()
        ));
        fs::create_dir(&path).unwrap();
        Self(path)
    }

    fn project(&self, name: &str) -> PathBuf {
        let path = self.0.join(name);
        fs::create_dir(&path).unwrap();
        let init = run(&path, &["init", "--apply"]);
        assert!(init.status.success(), "{init:?}");
        path
    }
}

impl Drop for Workspace {
    fn drop(&mut self) {
        fs::remove_dir_all(&self.0).unwrap();
    }
}

fn run(root: &Path, args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_skillstencil"))
        .args(args)
        .arg("--root")
        .arg(root)
        .output()
        .unwrap()
}

fn assert_link_refused(out: Output, path: &str) {
    assert_eq!(out.status.code(), Some(2), "{out:?}");
    let err = String::from_utf8_lossy(&out.stderr);
    assert!(
        err.contains(path) && err.contains("hard-linked file"),
        "{err}"
    );
    assert!(out.stdout.is_empty(), "{out:?}");
}

const SOURCE: &str = ".skillstencil/rules.md";
const INDEX: &str = ".skillstencil/generated.tsv";
const SAMPLE: &str = ".agents/skills/review-patch/SKILL.md";
const SENTINEL: &[u8] = b"Outside the chosen project, synthetic protected notes.\n";

#[test]
fn hardlinked_source_is_not_used_as_managed_instruction_text() {
    let workspace = Workspace::new();
    let project = workspace.project("project");
    let original = workspace.0.join("outside-notes.txt");
    fs::write(&original, SENTINEL).unwrap();
    let source = project.join(SOURCE);
    fs::remove_file(&source).unwrap();
    fs::hard_link(&original, &source).unwrap();

    // Preview is enough to expose the concern: a text hard link has no
    // reparse attribute, and reading it would copy the sibling's content.
    for args in [
        &["sync"][..],
        &["doctor"],
        &["init"],
        &["init", "--apply"],
        &["sync", "--apply"],
    ] {
        assert_link_refused(run(&project, args), SOURCE);
        assert_eq!(fs::read(&source).unwrap(), SENTINEL);
        assert_eq!(fs::read(&original).unwrap(), SENTINEL);
        assert!(!project.join("AGENTS.md").exists());
        assert!(!project.join("CLAUDE.md").exists());
        assert!(!project.join(INDEX).exists());
    }
}

#[test]
fn hardlinked_existing_output_is_not_adopted_or_replaced() {
    let workspace = Workspace::new();
    let project = workspace.project("project");
    let original = workspace.0.join("outside-agents.txt");
    fs::write(&original, SENTINEL).unwrap();
    let target = project.join("AGENTS.md");
    fs::hard_link(&original, &target).unwrap();

    for args in [&["sync"][..], &["doctor"], &["sync", "--apply"]] {
        assert_link_refused(run(&project, args), "AGENTS.md");
        assert_eq!(fs::read(&target).unwrap(), SENTINEL);
        assert_eq!(fs::read(&original).unwrap(), SENTINEL);
        assert!(!project.join("CLAUDE.md").exists());
        assert!(!project.join(INDEX).exists());
    }
}

#[test]
fn inventory_scan_skips_unlisted_hardlinked_skill_trailers() {
    let workspace = Workspace::new();
    let project = workspace.project("project");
    let outside = workspace.project("outside");
    for root in [&project, &outside] {
        let sync = run(root, &["sync", "--apply"]);
        assert!(sync.status.success(), "{sync:?}");
    }
    let original = outside.join(SAMPLE);
    let bytes = fs::read(&original).unwrap();
    let linked = project.join(".agents/skills/unlisted/SKILL.md");
    fs::create_dir_all(linked.parent().unwrap()).unwrap();
    fs::hard_link(&original, &linked).unwrap();

    // Match the Unix inventory scanner policy: leave unlisted linked files
    // alone. Reading the trailer of the sibling wouldn't establish ownership.
    for args in [&["doctor"][..], &["sync"], &["sync", "--apply"]] {
        let out = run(&project, args);
        assert!(out.status.success(), "{args:?}: {out:?}");
        assert_eq!(fs::read(&original).unwrap(), bytes);
        assert_eq!(fs::read(&linked).unwrap(), bytes);
    }
}
