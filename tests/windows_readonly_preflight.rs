//! Changed Windows read-only destinations must be found before any planned
//! file is written. Unchanged read-only outputs cannot block unrelated work.
#![cfg(windows)]

use std::{
    collections::{BTreeMap, BTreeSet},
    fs, io,
    os::windows::fs::MetadataExt,
    path::{Path, PathBuf},
    process::{Command, Output},
    time::{SystemTime, UNIX_EPOCH},
};

const READONLY_FOLDER: &str = ".claude/skills/review-patch";
const READONLY_TARGET: &str = ".claude/skills/review-patch/SKILL.md";
const EARLIER_COPY: &str = ".agents/skills/review-patch/SKILL.md";
const RULES_SOURCE: &str = ".skillstencil/rules.md";
const SKILL_SOURCE: &str = ".skillstencil/skills/review-patch.md";
const CATALOG: &str = ".skillstencil/skills.tsv";
const INDEX: &str = ".skillstencil/generated.tsv";
const ADDED_SOURCE: &str = ".skillstencil/skills/audit-note.md";
const ADDED_CODEX: &str = ".agents/skills/audit-note/SKILL.md";
const ADDED_CLAUDE: &str = ".claude/skills/audit-note/SKILL.md";
const NEW_RULE: &str = "Record the new Windows review evidence.";
const NEW_SKILL: &str = "Check the refreshed patch notes.";
const ADDED_BODY: &str = "Audit a newly listed synthetic note.";

struct Workspace(PathBuf);

impl Workspace {
    fn new() -> Self {
        let stamp = SystemTime::now().duration_since(UNIX_EPOCH).unwrap();
        let path = std::env::temp_dir().canonicalize().unwrap().join(format!(
            "skillstencil-readonly-plan-{}-{}",
            std::process::id(),
            stamp.as_nanos()
        ));
        fs::create_dir(&path).unwrap();
        let workspace = Self(path);
        for args in [&["init", "--apply"][..], &["sync", "--apply"]] {
            let out = run(&workspace.0, args);
            assert!(out.status.success(), "{args:?}: {out:?}");
        }
        workspace
    }

    fn cleanup(&self) -> io::Result<()> {
        // Only the known direct folder of this fixture contains a file whose
        // read-only attribute the test sets. A regression might strand its
        // own read-only temp there, so clear attributes on plain files there
        // during cleanup only. Never follow a link/reparse point.
        let folder = self.0.join(READONLY_FOLDER);
        match fs::symlink_metadata(&folder) {
            Ok(md) if md.is_dir() && md.file_attributes() & 0x400 == 0 => {
                for entry in fs::read_dir(folder)? {
                    let path = entry?.path();
                    let md = fs::symlink_metadata(&path)?;
                    if md.is_file() && md.file_attributes() & 0x400 == 0 {
                        let mut permissions = md.permissions();
                        if permissions.readonly() {
                            permissions.set_readonly(false);
                            fs::set_permissions(path, permissions)?;
                        }
                    }
                }
            }
            Ok(_) => return Err(io::Error::other("unexpected fixture folder metadata")),
            Err(e) if e.kind() == io::ErrorKind::NotFound => (),
            Err(e) => return Err(e),
        }
        fs::remove_dir_all(&self.0)
    }
}

impl Drop for Workspace {
    fn drop(&mut self) {
        if let Err(err) = self.cleanup() {
            if std::thread::panicking() {
                eprintln!("failed to clean disposable fixture {:?}: {err}", self.0);
            } else {
                panic!("failed to clean disposable fixture {:?}: {err}", self.0);
            }
        }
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

#[derive(Debug, PartialEq, Eq)]
enum Entry {
    Directory,
    File { bytes: Vec<u8>, readonly: bool },
}

type Tree = BTreeMap<PathBuf, Entry>;

fn snapshot(root: &Path) -> Tree {
    fn walk(root: &Path, folder: &Path, output: &mut Tree) {
        for entry in fs::read_dir(folder).unwrap() {
            let path = entry.unwrap().path();
            let relative = path.strip_prefix(root).unwrap().to_path_buf();
            let md = fs::symlink_metadata(&path).unwrap();
            assert_eq!(
                md.file_attributes() & 0x400,
                0,
                "unexpected reparse point {path:?}"
            );
            if md.is_dir() {
                output.insert(relative, Entry::Directory);
                walk(root, &path, output);
            } else {
                assert!(md.is_file(), "unexpected fixture entry {path:?}");
                output.insert(
                    relative,
                    Entry::File {
                        bytes: fs::read(&path).unwrap(),
                        readonly: md.permissions().readonly(),
                    },
                );
            }
        }
    }
    let mut tree = Tree::new();
    walk(root, root, &mut tree);
    tree
}

fn changes(before: &Tree, after: &Tree) -> Vec<PathBuf> {
    before
        .keys()
        .chain(after.keys())
        .collect::<BTreeSet<_>>()
        .into_iter()
        .filter(|path| before.get(*path) != after.get(*path))
        .cloned()
        .collect()
}

fn set_readonly(root: &Path, value: bool) {
    let target = root.join(READONLY_TARGET);
    let md = fs::symlink_metadata(&target).unwrap();
    assert!(md.is_file() && md.file_attributes() & 0x400 == 0);
    let mut permissions = md.permissions();
    permissions.set_readonly(value);
    fs::set_permissions(&target, permissions).unwrap();
    assert_eq!(
        fs::metadata(&target).unwrap().permissions().readonly(),
        value
    );
}

fn add_earlier_drift(root: &Path) {
    fs::write(
        root.join(RULES_SOURCE),
        format!("# Project rules\n- {NEW_RULE}\n"),
    )
    .unwrap();
    // BTreeMap orders audit-note before review-patch. Both rules, the new
    // skill copies, and the Codex review-patch copy precede READONLY_TARGET;
    // generated.tsv follows it. This is real catalog drift, not a mocked plan.
    fs::write(
        root.join(CATALOG),
        "audit-note\tAudit a synthetic note.\nreview-patch\tReview a proposed patch for behavior changes and missing tests.\n",
    )
    .unwrap();
    fs::write(root.join(ADDED_SOURCE), format!("{ADDED_BODY}\n")).unwrap();
}

fn assert_recovered(root: &Path, refreshed_review: bool) {
    for path in ["AGENTS.md", "CLAUDE.md"] {
        assert!(
            fs::read_to_string(root.join(path))
                .unwrap()
                .contains(NEW_RULE),
            "{path}"
        );
    }
    for path in [ADDED_CODEX, ADDED_CLAUDE] {
        assert!(
            fs::read_to_string(root.join(path))
                .unwrap()
                .contains(ADDED_BODY),
            "{path}"
        );
    }
    if refreshed_review {
        for path in [EARLIER_COPY, READONLY_TARGET] {
            assert!(
                fs::read_to_string(root.join(path))
                    .unwrap()
                    .contains(NEW_SKILL),
                "{path}"
            );
        }
    }
    assert!(fs::read_to_string(root.join(INDEX))
        .unwrap()
        .contains("audit-note"));
    let check = run(root, &["doctor"]);
    assert!(check.status.success(), "{check:?}");
}

#[test]
fn readonly_late_change_refuses_entire_plan_before_any_write() {
    let workspace = Workspace::new();
    let root = &workspace.0;
    add_earlier_drift(root);
    fs::write(root.join(SKILL_SOURCE), format!("{NEW_SKILL}\n")).unwrap();
    set_readonly(root, true);
    let before = snapshot(root);

    // Preview and doctor still describe drift, without a write-preflight
    // rejection. Verify actual output order and every planned change.
    let preview = run(root, &["sync"]);
    assert!(preview.status.success(), "{preview:?}");
    let text = String::from_utf8(preview.stdout).unwrap();
    let listed: Vec<_> = text
        .lines()
        .filter_map(|line| {
            let (action, path) = line.split_once(' ')?;
            matches!(action, "create" | "update").then_some(path.trim())
        })
        .collect();
    assert_eq!(
        listed,
        ["AGENTS.md", "CLAUDE.md", ADDED_CODEX, ADDED_CLAUDE, EARLIER_COPY, READONLY_TARGET, INDEX],
        "preview must contain actual earlier writes, the read-only update and later inventory drift"
    );
    assert_eq!(snapshot(root), before);
    let doctor = run(root, &["doctor"]);
    assert_eq!(doctor.status.code(), Some(1), "{doctor:?}");
    assert_eq!(snapshot(root), before);

    let attempted = run(root, &["sync", "--apply"]);
    let after = snapshot(root);
    let changed = changes(&before, &after);
    let target = Path::new(READONLY_TARGET);
    let target_retained = before.get(target) == after.get(target);
    let target_readonly = fs::metadata(root.join(target))
        .unwrap()
        .permissions()
        .readonly();
    let folder_entries: Vec<_> = fs::read_dir(root.join(READONLY_FOLDER))
        .unwrap()
        .map(|entry| entry.unwrap().file_name())
        .collect();

    // Simulate the owner clearing only the original attribute. No deletion
    // of sidecars, rollback or restoration of earlier targets is permitted.
    set_readonly(root, false);
    let recovered = run(root, &["sync", "--apply"]);

    assert_eq!(attempted.status.code(), Some(2), "{attempted:?}");
    let diagnostic = String::from_utf8_lossy(&attempted.stderr);
    assert!(
        diagnostic.contains(READONLY_TARGET) && diagnostic.contains("read-only"),
        "{attempted:?}"
    );
    assert!(
        target_retained && target_readonly,
        "the read-only target bytes/attribute changed"
    );
    assert_eq!(
        folder_entries,
        [std::ffi::OsString::from("SKILL.md")],
        "temporary sidecar stranded"
    );
    assert!(
        recovered.status.success(),
        "clearing the original attribute alone must recover: {recovered:?}"
    );
    assert_recovered(root, true);
    assert!(changed.is_empty(), "read-only late destination allowed earlier plan changes: {changed:?}; refusal={attempted:?}; recovery={recovered:?}");
}

#[test]
fn unchanged_readonly_output_does_not_block_other_changes() {
    let workspace = Workspace::new();
    let root = &workspace.0;
    set_readonly(root, true);
    add_earlier_drift(root);
    let before = snapshot(root);
    let applied = run(root, &["sync", "--apply"]);
    assert!(applied.status.success(), "{applied:?}");
    assert_recovered(root, false);
    let after = snapshot(root);
    for path in [
        READONLY_TARGET,
        EARLIER_COPY,
        RULES_SOURCE,
        SKILL_SOURCE,
        CATALOG,
        ADDED_SOURCE,
    ] {
        assert_eq!(
            before.get(Path::new(path)),
            after.get(Path::new(path)),
            "unchanged file {path}"
        );
    }
}

#[test]
fn readonly_noop_apply_succeeds_without_changing_tree() {
    let workspace = Workspace::new();
    let root = &workspace.0;
    set_readonly(root, true);
    let before = snapshot(root);
    let applied = run(root, &["sync", "--apply"]);
    assert!(applied.status.success(), "{applied:?}");
    assert!(String::from_utf8_lossy(&applied.stdout).contains("Applied 0 file change(s)."));
    assert_eq!(snapshot(root), before);
    let doctor = run(root, &["doctor"]);
    assert!(doctor.status.success(), "{doctor:?}");
    assert_eq!(snapshot(root), before);
}
