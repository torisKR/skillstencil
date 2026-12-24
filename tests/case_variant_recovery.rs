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

fn canonical_present(path: &Path) -> bool {
    match fs::symlink_metadata(path) {
        Ok(md) => {
            assert!(md.is_file());
            true
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => false,
        Err(e) => panic!("{path:?}: {e}"),
    }
}

#[test]
fn listed_case_alias_requires_recovery_only_before_new_canonical_creation() {
    for adapter in ADAPTERS {
        for alias in ["Review-Patch", "REVIEW-PATCH"] {
            let fixture = Workspace::synced();
            let root = &fixture.0;
            let (actual, original) = rename_generated(root, adapter, alias);
            let canonical_path = format!("{adapter}/review-patch/SKILL.md");
            let canonical = root.join(&canonical_path);
            if canonical_present(&canonical) {
                // Actual case-insensitive lookup resolves the retained copy.
                // No new destination is planned and the healthy no-op stays valid.
                let before = snapshot(root);
                for args in [&["doctor"][..], &["sync"], &["sync", "--apply"]] {
                    let out = run(root, args);
                    assert!(out.status.success(), "{args:?}: {out:?}");
                    assert_eq!(snapshot(root), before);
                }
                assert_eq!(fs::read(actual).unwrap(), original);
                continue;
            }
            // Include the bounded trailing-blank scanner interaction without
            // changing the existing canonical-file checks on insensitive volumes.
            let mut retained = original.clone();
            if alias == "REVIEW-PATCH" {
                retained.extend_from_slice(b"\r\n");
                fs::write(&actual, &retained).unwrap();
                fs::write(root.join(INDEX), INDEX_HEADER).unwrap();
            }
            let before = snapshot(root);
            let expected = format!("{adapter}/{alias}/SKILL.md: retained managed skill uses a case-variant folder and canonical destination {canonical_path} is missing.");
            for args in [&["doctor"][..], &["sync"], &["sync", "--apply"]] {
                let out = run(root, args);
                assert_eq!(out.status.code(), Some(2), "{args:?}: {out:?}");
                let error = String::from_utf8_lossy(&out.stderr);
                assert!(error.contains(&expected), "{out:?}");
                assert!(error.contains("Move the retained copy outside project skill folders or restore its canonical folder spelling before syncing. No files changed."), "{out:?}");
                assert_eq!(snapshot(root), before);
                assert!(!canonical_present(&canonical));
                assert_eq!(fs::read(&actual).unwrap(), retained);
            }

            // The owner chooses a recovery, never the tool. Test both supported
            // routes: restore canonical spelling or move the retained copy out.
            let moved = root.join("owner-retained-skill");
            fs::rename(actual.parent().unwrap(), &moved).unwrap();
            if alias == "Review-Patch" {
                fs::rename(&moved, canonical.parent().unwrap()).unwrap();
            }
            let out = run(root, &["sync", "--apply"]);
            assert!(out.status.success(), "{out:?}");
            assert!(run(root, &["doctor"]).status.success());
            assert_eq!(fs::read(&canonical).unwrap(), original);
            if alias == "REVIEW-PATCH" {
                assert_eq!(fs::read(moved.join("SKILL.md")).unwrap(), retained);
            }
        }
    }
}

#[test]
fn listed_case_alias_guard_preserves_unmanaged_policy() {
    for adapter in ADAPTERS {
        let fixture = Workspace::synced();
        let root = &fixture.0;
        let (actual, original) = rename_generated(root, adapter, "Review-Patch");
        let canonical = root.join(adapter).join("review-patch/SKILL.md");
        let manual = b"Independent manually maintained skill.\n";
        fs::write(&actual, manual).unwrap();
        let before = snapshot(root);
        if canonical_present(&canonical) {
            // On a case-insensitive volume the manual file is the canonical
            // destination itself, so the existing unmanaged-file conflict wins.
            for args in [&["doctor"][..], &["sync"], &["sync", "--apply"]] {
                let out = run(root, args);
                assert_eq!(out.status.code(), Some(2), "{args:?}: {out:?}");
                assert!(
                    String::from_utf8_lossy(&out.stderr).contains("unmanaged skill already exists"),
                    "{out:?}"
                );
                assert_eq!(snapshot(root), before);
            }
            continue;
        }
        // Unstamped actual alias and invalid folded ID are not managed copies.
        let invalid = root.join(adapter).join("Review_Patch");
        fs::create_dir(&invalid).unwrap();
        fs::write(invalid.join("SKILL.md"), &original).unwrap();
        let before = snapshot(root);
        let doctor = run(root, &["doctor"]);
        assert_eq!(doctor.status.code(), Some(1), "{doctor:?}");
        assert!(run(root, &["sync"]).status.success());
        assert_eq!(snapshot(root), before);
        assert!(run(root, &["sync", "--apply"]).status.success());
        assert_eq!(fs::read(&actual).unwrap(), manual);
        assert_eq!(fs::read(invalid.join("SKILL.md")).unwrap(), original);
        assert_eq!(fs::read(&canonical).unwrap(), original);

        // The new canonical file and the independent manual alias can still
        // coexist. Do not adopt or delete unrelated handwritten content.
        let before = snapshot(root);
        for args in [&["doctor"][..], &["sync"], &["sync", "--apply"]] {
            let out = run(root, args);
            assert!(out.status.success(), "{args:?}: {out:?}");
            assert_eq!(snapshot(root), before);
        }
    }
}

// Recreate the legacy state without assuming filesystem case sensitivity.
// The old generator could make the lowercase file after a case-only rename.
fn existing_case_pair(
    root: &Path,
    adapter: &str,
    alias: &str,
) -> (PathBuf, PathBuf, Vec<u8>, bool) {
    let (actual, original) = rename_generated(root, adapter, alias);
    let canonical = root.join(adapter).join("review-patch/SKILL.md");
    let distinct = !canonical_present(&canonical);
    if distinct {
        fs::create_dir(canonical.parent().unwrap()).unwrap();
        fs::write(&canonical, &original).unwrap();
    }
    let names = fs::read_dir(root.join(adapter))
        .unwrap()
        .map(|entry| entry.unwrap().file_name())
        .collect::<Vec<_>>();
    assert!(names.contains(&alias.into()));
    assert_eq!(names.contains(&"review-patch".into()), distinct);
    assert_eq!(fs::read(&canonical).unwrap(), original);
    (actual, canonical, original, distinct)
}

#[test]
fn verified_distinct_existing_case_pair_requires_owner_recovery() {
    for adapter in ADAPTERS {
        for alias in ["Review-Patch", "REVIEW-PATCH"] {
            for ending in ["original", "no-final-lf", "extra-crlf"] {
                let fixture = Workspace::synced();
                let root = &fixture.0;
                let (actual, canonical, original, distinct) =
                    existing_case_pair(root, adapter, alias);
                if !distinct {
                    // A case-insensitive lookup is one directory entry, not
                    // a verified duplicate. Do not refuse this existing file.
                    let before = snapshot(root);
                    for args in [&["doctor"][..], &["sync"], &["sync", "--apply"]] {
                        let out = run(root, args);
                        assert!(out.status.success(), "{args:?}: {out:?}");
                        assert_eq!(snapshot(root), before);
                    }
                    continue;
                }
                let retained = match ending {
                    "no-final-lf" => original.strip_suffix(b"\n").unwrap().to_vec(),
                    "extra-crlf" => [original.as_slice(), b"\r\n"].concat(),
                    _ => original.clone(),
                };
                fs::write(&actual, &retained).unwrap();
                let expected = format!("{adapter}/{alias}/SKILL.md: retained managed skill in a separate case-variant folder alongside existing canonical destination {adapter}/review-patch/SKILL.md.");
                for drift in [false, true] {
                    if drift {
                        let source = root.join(".skillstencil/skills/review-patch.md");
                        let mut body = fs::read(&source).unwrap();
                        body.extend_from_slice(b"\nReview an additional compatibility case.\n");
                        fs::write(source, body).unwrap();
                    }
                    let before = snapshot(root);
                    for args in [&["doctor"][..], &["sync"], &["sync", "--apply"]] {
                        let out = run(root, args);
                        assert_eq!(out.status.code(), Some(2), "{args:?}: {out:?}");
                        let error = String::from_utf8_lossy(&out.stderr);
                        assert!(error.contains(&expected), "{out:?}");
                        assert!(error.contains("Review and move the retained copy outside project skill folders before syncing. No files changed."), "{out:?}");
                        assert_eq!(snapshot(root), before);
                    }
                }
                // Complete-source init remains a no-op; the guard is on sync.
                let before = snapshot(root);
                assert!(run(root, &["init", "--apply"]).status.success());
                assert_eq!(snapshot(root), before);
                // Only the owner moves a retained copy. The next ordinary
                // apply updates the canonical file, not the moved backup.
                let moved = root.join("owner-retained-skill");
                fs::rename(actual.parent().unwrap(), &moved).unwrap();
                assert!(run(root, &["sync", "--apply"]).status.success());
                assert!(run(root, &["doctor"]).status.success());
                assert_ne!(fs::read(canonical).unwrap(), original);
                assert_eq!(fs::read(moved.join("SKILL.md")).unwrap(), retained);
            }
        }
    }
}

#[test]
fn existing_case_pair_preserves_canonical_conflict_and_bounded_suffix_policy() {
    for adapter in ADAPTERS {
        for kind in ["unmanaged", "edited", "beyond-bound", "inline"] {
            let fixture = Workspace::synced();
            let root = &fixture.0;
            let (actual, canonical, original, distinct) =
                existing_case_pair(root, adapter, "Review-Patch");
            if !distinct {
                continue;
            }
            let expected = match kind {
                "unmanaged" => {
                    fs::write(&canonical, b"Manually maintained canonical skill.\n").unwrap();
                    Some("unmanaged skill already exists")
                }
                "edited" => {
                    let mut edited = original.clone();
                    edited[0] = b'x';
                    fs::write(&canonical, edited).unwrap();
                    Some("managed skill changed")
                }
                "beyond-bound" => {
                    let extra = [original.as_slice(), b"\n\n\n\n\n\n\n\n"].concat();
                    fs::write(&actual, extra).unwrap();
                    None
                }
                "inline" => {
                    let line = original.split_inclusive(|b| *b == b'\n').last().unwrap();
                    fs::write(&actual, [b"Example: ".as_slice(), line].concat()).unwrap();
                    None
                }
                _ => unreachable!(),
            };
            let before = snapshot(root);
            for args in [&["doctor"][..], &["sync"], &["sync", "--apply"]] {
                let out = run(root, args);
                if let Some(error) = expected {
                    assert_eq!(out.status.code(), Some(2), "{args:?}: {out:?}");
                    assert!(
                        String::from_utf8_lossy(&out.stderr).contains(error),
                        "{out:?}"
                    );
                } else {
                    assert!(out.status.success(), "{args:?}: {out:?}");
                }
                assert_eq!(snapshot(root), before);
            }
        }
    }
}

#[cfg(unix)]
#[test]
fn existing_case_pair_with_unknown_stamp_preserves_prior_behavior() {
    use std::os::unix::fs::PermissionsExt;
    for adapter in ADAPTERS {
        let fixture = Workspace::synced();
        let root = &fixture.0;
        let (actual, _, _, distinct) = existing_case_pair(root, adapter, "Review-Patch");
        if !distinct {
            continue;
        }
        let before = snapshot(root);
        let old_permissions = fs::metadata(&actual).unwrap().permissions();
        fs::set_permissions(&actual, fs::Permissions::from_mode(0)).unwrap();
        // An elevated test process may still read this file. Choose the
        // expected behavior from actual access, not UID or OS assumptions.
        let readable = fs::File::open(&actual).is_ok();
        let outputs =
            [&["doctor"][..], &["sync"], &["sync", "--apply"]].map(|args| run(root, args));
        let mode_after = fs::metadata(&actual).unwrap().permissions().mode();
        fs::set_permissions(&actual, old_permissions).unwrap();
        assert_eq!(mode_after & 0o777, 0);
        assert_eq!(snapshot(root), before);
        for out in outputs {
            if readable {
                assert_eq!(out.status.code(), Some(2), "{out:?}");
                assert!(
                    String::from_utf8_lossy(&out.stderr).contains("separate case-variant folder"),
                    "{out:?}"
                );
            } else {
                // This positive-only branch cannot infer a retained marker
                // from unreadable content. Preserve previous behavior.
                assert!(out.status.success(), "{out:?}");
            }
        }
    }
}

#[cfg(unix)]
#[test]
fn listed_case_alias_create_guard_does_not_follow_links() {
    use std::os::unix::fs::symlink;
    for adapter in ADAPTERS {
        for kind in ["directory", "file", "hardlink"] {
            let fixture = Workspace::synced();
            let root = &fixture.0;
            let (actual, original) = rename_generated(root, adapter, "Review-Patch");
            let canonical = root.join(adapter).join("review-patch/SKILL.md");
            if canonical_present(&canonical) {
                // Cannot create an independent case alias on this volume.
                continue;
            }
            let moved = root.join("owner-retained-skill");
            fs::rename(actual.parent().unwrap(), &moved).unwrap();
            let outside = moved.join("SKILL.md");
            match kind {
                "directory" => symlink(&moved, actual.parent().unwrap()).unwrap(),
                "file" | "hardlink" => {
                    fs::create_dir(actual.parent().unwrap()).unwrap();
                    if kind == "file" {
                        symlink(&outside, &actual).unwrap();
                    } else {
                        fs::hard_link(&outside, &actual).unwrap();
                    }
                }
                _ => unreachable!(),
            }
            let before = snapshot(root);
            let doctor = run(root, &["doctor"]);
            assert_eq!(doctor.status.code(), Some(1), "{doctor:?}");
            let preview = run(root, &["sync"]);
            assert!(preview.status.success(), "{preview:?}");
            assert_eq!(snapshot(root), before);
            let applied = run(root, &["sync", "--apply"]);
            assert!(applied.status.success(), "{applied:?}");
            assert_eq!(fs::read(&outside).unwrap(), original);
            assert_eq!(fs::read(&actual).unwrap(), original);
            assert_eq!(fs::read(&canonical).unwrap(), original);
            assert!(run(root, &["doctor"]).status.success());
        }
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
