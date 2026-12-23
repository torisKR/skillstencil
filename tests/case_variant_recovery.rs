//! Discovery of formerly generated case-variant skill folders. Case-fold
//! only canonical ASCII IDs for the inventory predicate; report actual paths.
use std::{
    collections::BTreeMap,
    fs,
    path::{Path, PathBuf},
    process::{Command, Output},
    sync::atomic::{AtomicUsize, Ordering},
    time::{SystemTime, UNIX_EPOCH},
};

const ADAPTERS: [&str; 2] = [".agents/skills", ".claude/skills"];
const CATALOG: &str = ".skillstencil/skills.tsv";
const INDEX: &str = ".skillstencil/generated.tsv";
const INDEX_HEADER: &str = "# SkillStencil inventory v1; managed, one emitted name per line.\n";

static NEXT: AtomicUsize = AtomicUsize::new(0);

struct Workspace(PathBuf);

impl Workspace {
    fn blank_at(stamp: u128) -> Self {
        let path = std::env::temp_dir().canonicalize().unwrap().join(format!(
            "skillstencil-case-recovery-{}-{}-{}",
            std::process::id(),
            stamp,
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        fs::create_dir(&path).unwrap();
        Self(path)
    }

    fn synced() -> Self {
        let stamp = SystemTime::now().duration_since(UNIX_EPOCH).unwrap();
        let fixture = Self::blank_at(stamp.as_nanos());
        for args in [&["init", "--apply"][..], &["sync", "--apply"], &["doctor"]] {
            let out = run(&fixture.0, args);
            assert!(out.status.success(), "{args:?}: {out:?}");
        }
        fixture
    }
}

impl Drop for Workspace {
    fn drop(&mut self) {
        if let Err(e) = fs::remove_dir_all(&self.0) {
            if std::thread::panicking() {
                eprintln!("failed to remove disposable case fixture: {e}");
            } else {
                panic!("failed to remove disposable case fixture: {e}");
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

#[derive(Debug, Eq, PartialEq)]
enum Entry {
    Directory,
    File(Vec<u8>),
    Symlink(PathBuf),
}

fn snapshot(root: &Path) -> BTreeMap<PathBuf, Entry> {
    fn walk(root: &Path, dir: &Path, entries: &mut BTreeMap<PathBuf, Entry>) {
        for entry in fs::read_dir(dir).unwrap() {
            let path = entry.unwrap().path();
            let rel = path.strip_prefix(root).unwrap().to_path_buf();
            let md = fs::symlink_metadata(&path).unwrap();
            if md.file_type().is_symlink() {
                entries.insert(rel, Entry::Symlink(fs::read_link(&path).unwrap()));
            } else if md.is_dir() {
                entries.insert(rel, Entry::Directory);
                walk(root, &path, entries);
            } else {
                assert!(md.is_file(), "unexpected fixture entry: {path:?}");
                entries.insert(rel, Entry::File(fs::read(path).unwrap()));
            }
        }
    }
    let mut entries = BTreeMap::new();
    walk(root, root, &mut entries);
    entries
}

fn rename_generated(root: &Path, adapter: &str, alias: &str) -> (PathBuf, Vec<u8>) {
    let parent = root.join(adapter);
    let original = parent.join("review-patch");
    let contents = fs::read(original.join("SKILL.md")).unwrap();
    assert!(String::from_utf8_lossy(&contents).contains("name: 'review-patch'"));
    assert!(String::from_utf8_lossy(&contents).contains("<!-- skillstencil:skill:v1 "));
    // Rename via a non-conflicting intermediate path so the final directory
    // spelling is real even on a case-insensitive volume.
    let intermediate = parent.join("__skillstencil_case_move");
    fs::rename(original, &intermediate).unwrap();
    let alias_path = parent.join(alias);
    fs::rename(intermediate, &alias_path).unwrap();
    assert!(fs::read_dir(&parent)
        .unwrap()
        .any(|e| e.unwrap().file_name() == std::ffi::OsStr::new(alias)));
    assert_eq!(fs::read(alias_path.join("SKILL.md")).unwrap(), contents);
    (alias_path.join("SKILL.md"), contents)
}

fn remove_catalog_and_other(root: &Path, adapter: &str, stale_inventory: bool) {
    let other = ADAPTERS.into_iter().find(|a| *a != adapter).unwrap();
    fs::remove_dir_all(root.join(other).join("review-patch")).unwrap();
    fs::write(root.join(CATALOG), "# Empty catalog after removal.\n").unwrap();
    if stale_inventory {
        fs::write(root.join(INDEX), INDEX_HEADER).unwrap();
    }
}

fn assert_conflict_without_write(root: &Path, expected_actual_path: Option<&str>) {
    let before = snapshot(root);
    for args in [&["doctor"][..], &["sync"], &["sync", "--apply"]] {
        let out = run(root, args);
        assert_eq!(out.status.code(), Some(2), "{args:?}: {out:?}");
        let error = String::from_utf8_lossy(&out.stderr);
        assert!(error.contains("removed from allowlist"), "{out:?}");
        if let Some(path) = expected_actual_path {
            assert!(error.contains(path), "actual spelling missing: {out:?}");
        }
        assert_eq!(snapshot(root), before, "{args:?} wrote a file");
    }
}

#[test]
fn simultaneous_fixtures_with_same_stamp_are_isolated() {
    // On a coarse clock, separate tests in the same process can sample
    // exactly the same timestamp. Keep both fixtures alive to exercise that.
    let stamp = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let first = Workspace::blank_at(stamp);
    fs::write(first.0.join("sentinel"), b"first").unwrap();
    let second = Workspace::blank_at(stamp);
    assert_ne!(first.0, second.0);
    fs::write(second.0.join("sentinel"), b"second").unwrap();
    assert_eq!(fs::read(first.0.join("sentinel")).unwrap(), b"first");
    assert_eq!(fs::read(second.0.join("sentinel")).unwrap(), b"second");

    let second_path = second.0.clone();
    drop(second);
    assert!(!second_path.exists());
    assert_eq!(fs::read(first.0.join("sentinel")).unwrap(), b"first");

    let first_path = first.0.clone();
    drop(first);
    assert!(!first_path.exists());
}

#[test]
fn removed_case_variant_managed_skill_is_still_reported() {
    for adapter in ADAPTERS {
        for alias in ["Review-Patch", "REVIEW-PATCH"] {
            for stale_inventory in [false, true] {
                let fixture = Workspace::synced();
                let root = &fixture.0;
                let (actual, contents) = rename_generated(root, adapter, alias);
                remove_catalog_and_other(root, adapter, stale_inventory);
                // A valid old inventory may find the canonical path directly
                // on a case-insensitive filesystem. An inventory rollback or
                // case-sensitive path must exercise the direct folder scanner.
                let direct_canonical_exists =
                    root.join(adapter).join("review-patch/SKILL.md").exists();
                let actual_spelling = format!("{adapter}/{alias}/SKILL.md");
                let expected = (stale_inventory || !direct_canonical_exists)
                    .then_some(actual_spelling.as_str());
                assert_conflict_without_write(root, expected);
                assert_eq!(fs::read(actual).unwrap(), contents);
            }
        }
    }
}

#[test]
fn case_variant_managed_only_checkout_prevents_fresh_init() {
    for adapter in ADAPTERS {
        let fixture = Workspace::synced();
        let root = &fixture.0;
        let (actual, contents) = rename_generated(root, adapter, "Review-Patch");
        let other = ADAPTERS.into_iter().find(|a| *a != adapter).unwrap();
        fs::remove_dir_all(root.join(other).join("review-patch")).unwrap();
        fs::remove_dir_all(root.join(".skillstencil")).unwrap();
        fs::remove_file(root.join("AGENTS.md")).unwrap();
        fs::remove_file(root.join("CLAUDE.md")).unwrap();
        let before = snapshot(root);
        for args in [&["init"][..], &["init", "--apply"]] {
            let out = run(root, args);
            assert_eq!(out.status.code(), Some(2), "{args:?}: {out:?}");
            assert!(
                String::from_utf8_lossy(&out.stderr).contains("missing from an existing profile"),
                "{out:?}"
            );
            assert_eq!(snapshot(root), before);
        }
        assert_eq!(fs::read(actual).unwrap(), contents);
    }
}

#[test]
fn case_variant_with_single_editor_blank_line_remains_detectable() {
    for adapter in ADAPTERS {
        for crlf in [false, true] {
            let fixture = Workspace::synced();
            let root = &fixture.0;
            let (actual, original) = rename_generated(root, adapter, "Review-Patch");
            let text = String::from_utf8(original).unwrap().replace("\r\n", "\n");
            let edited = if crlf {
                format!("{}\r\n", text.replace('\n', "\r\n"))
            } else {
                format!("{text}\n")
            };
            fs::write(&actual, &edited).unwrap();
            remove_catalog_and_other(root, adapter, true);
            let expected = format!("{adapter}/Review-Patch/SKILL.md");
            assert_conflict_without_write(root, Some(&expected));
            assert_eq!(fs::read(actual).unwrap(), edited.as_bytes());
        }
    }
}

#[test]
fn unrelated_or_invalid_case_names_are_not_adopted() {
    for adapter in ADAPTERS {
        let fixture = Workspace::synced();
        let root = &fixture.0;
        let parent = root.join(adapter);
        let manual = parent.join("Manual-Note");
        fs::create_dir(&manual).unwrap();
        fs::write(
            manual.join("SKILL.md"),
            "---\nname: manual-note\ndescription: Independent manually maintained skill.\n---\n\nKeep these unrelated notes unchanged.\n",
        )
        .unwrap();
        let invalid = parent.join("Review_Patch");
        fs::create_dir(&invalid).unwrap();
        fs::copy(
            parent.join("review-patch/SKILL.md"),
            invalid.join("SKILL.md"),
        )
        .unwrap();
        let before = snapshot(root);
        for args in [&["doctor"][..], &["sync"], &["sync", "--apply"]] {
            let out = run(root, args);
            assert!(out.status.success(), "{args:?}: {out:?}");
            assert_eq!(snapshot(root), before);
        }
    }
}

#[test]
fn listed_case_alias_is_not_misclassified_as_removed() {
    for adapter in ADAPTERS {
        let fixture = Workspace::synced();
        let root = &fixture.0;
        let (actual, contents) = rename_generated(root, adapter, "Review-Patch");
        let canonical = root.join(adapter).join("review-patch/SKILL.md");
        let before = snapshot(root);
        let doctor = run(root, &["doctor"]);
        // On case-insensitive volumes the alias is the current canonical file;
        // on case-sensitive volumes a planned creation remains drift. This
        // test deliberately does not apply that creation or claim a duplicate
        // active-catalog policy change.
        assert_eq!(
            doctor.status.code(),
            Some(if canonical.exists() { 0 } else { 1 }),
            "{doctor:?}"
        );
        let preview = run(root, &["sync"]);
        assert!(preview.status.success(), "{preview:?}");
        assert_eq!(snapshot(root), before);
        assert_eq!(fs::read(actual).unwrap(), contents);
    }
}

#[cfg(unix)]
#[test]
fn case_variant_linked_dirs_and_files_are_ignored() {
    use std::os::unix::fs::symlink;
    let fixture = Workspace::synced();
    let root = &fixture.0;
    let external = root.join("independent-target");
    fs::create_dir(&external).unwrap();
    let outside = external.join("SKILL.md");
    fs::copy(root.join(".agents/skills/review-patch/SKILL.md"), &outside).unwrap();
    for adapter in ADAPTERS {
        let parent = root.join(adapter);
        symlink(&external, parent.join("Linked-Directory")).unwrap();
        let linked_file = parent.join("Linked-File");
        fs::create_dir(&linked_file).unwrap();
        symlink(&outside, linked_file.join("SKILL.md")).unwrap();
    }
    let before = snapshot(root);
    for args in [&["doctor"][..], &["sync"], &["sync", "--apply"]] {
        let out = run(root, args);
        assert!(out.status.success(), "{args:?}: {out:?}");
        assert_eq!(snapshot(root), before);
    }
}
