//! Actual executable coverage for a source-only, read-only preflight.
use std::{
    collections::BTreeMap,
    fs, io,
    path::{Path, PathBuf},
    process::{Command, Output},
    sync::atomic::{AtomicUsize, Ordering},
    time::{SystemTime, UNIX_EPOCH},
};

static NEXT: AtomicUsize = AtomicUsize::new(0);
const CREATE_ATTEMPTS: usize = 64;
const RULES: &str = ".skillstencil/rules.md";
const CATALOG: &str = ".skillstencil/skills.tsv";
const INDEX: &str = ".skillstencil/generated.tsv";
const VALID_RULES: &[u8] = b"# Team rules\n- Record unit tests.\n";

type Snapshot = BTreeMap<PathBuf, (Option<Vec<u8>>, SystemTime)>;

struct Repo(PathBuf);

impl Repo {
    fn new() -> Self {
        let stamp = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let parent = std::env::temp_dir().canonicalize().unwrap();
        Self::create_at(&parent, stamp, &NEXT).unwrap()
    }

    fn create_at(parent: &Path, stamp: u128, next: &AtomicUsize) -> io::Result<Self> {
        // Allocate exclusively, and never reuse a directory left by another run.
        for _ in 0..CREATE_ATTEMPTS {
            let id = next.fetch_add(1, Ordering::Relaxed);
            let root = parent.join(format!(
                "skillstencil-validate-{}-{stamp}-{id}",
                std::process::id()
            ));
            match fs::create_dir(&root) {
                Ok(()) => return Ok(Self(root)),
                Err(error) if error.kind() == io::ErrorKind::AlreadyExists => continue,
                Err(error) => return Err(error),
            }
        }
        Err(io::Error::new(
            io::ErrorKind::AlreadyExists,
            "could not allocate a unique validation test directory",
        ))
    }

    fn put(&self, path: &str, bytes: &[u8]) {
        let p = self.0.join(path);
        fs::create_dir_all(p.parent().unwrap()).unwrap();
        fs::write(p, bytes).unwrap();
    }

    fn run(&self, args: &[&str], status: i32) -> Output {
        let out = Command::new(env!("CARGO_BIN_EXE_skillstencil"))
            .current_dir(&self.0)
            .args(args)
            .output()
            .unwrap();
        assert_eq!(out.status.code(), Some(status), "{args:?}: {out:?}");
        out
    }

    fn snapshot(&self) -> Snapshot {
        fn walk(path: &Path, map: &mut Snapshot) {
            // On Windows DirEntry::metadata uses enumeration data, which
            // may contain a stale directory timestamp. Drop the enumeration
            // handle, then read each path directly; collect directory times
            // after visiting descendants. Compare all times exactly.
            let mut paths: Vec<_> = fs::read_dir(path)
                .unwrap()
                .map(|entry| entry.unwrap().path())
                .collect();
            paths.sort();
            for path in paths {
                let kind = fs::symlink_metadata(&path).unwrap().file_type();
                let bytes = if kind.is_dir() {
                    walk(&path, map);
                    None
                } else {
                    assert!(kind.is_file(), "unexpected fixture entry: {path:?}");
                    Some(fs::read(&path).unwrap())
                };
                let metadata = fs::symlink_metadata(&path).unwrap();
                assert_eq!(metadata.is_dir(), bytes.is_none(), "{path:?}");
                if bytes.is_some() {
                    assert!(metadata.is_file(), "{path:?}");
                }
                map.insert(path, (bytes, metadata.modified().unwrap()));
            }
        }
        let mut map = BTreeMap::new();
        walk(&self.0, &mut map);
        map
    }

    fn valid(&self, count: usize) {
        let before = self.snapshot();
        let out = self.run(&["validate"], 0);
        assert!(out.stderr.is_empty());
        assert_eq!(
            String::from_utf8(out.stdout).unwrap(),
            format!("Source profile valid: {count} listed skill(s). Generated file drift was not checked; use skillstencil doctor (keep any --root argument).\n")
        );
        assert_eq!(self.snapshot(), before);
    }

    fn invalid(&self, expected: &str, same_as_sync: bool) {
        let before = self.snapshot();
        let out = self.run(&["validate"], 2);
        assert!(out.stdout.is_empty());
        let err = String::from_utf8_lossy(&out.stderr);
        assert!(err.contains(expected), "{err}");
        if same_as_sync {
            let sync = self.run(&["sync"], 2);
            assert!(sync.stdout.is_empty());
            assert_eq!(out.stderr, sync.stderr);
        }
        assert_eq!(self.snapshot(), before);
    }
}

impl Drop for Repo {
    fn drop(&mut self) {
        fs::remove_dir_all(&self.0).unwrap();
    }
}

#[test]
fn source_preflight_is_not_a_generated_drift_or_conflict_check() {
    let r = Repo::new();
    r.run(&["init", "--empty", "--apply"], 0);
    r.valid(0);
    let before = r.snapshot();
    r.run(&["doctor"], 1);
    assert_eq!(r.snapshot(), before);
    assert!(!r.0.join(INDEX).exists());

    r.put(RULES, VALID_RULES);
    r.put(
        CATALOG,
        b"# Team skills\nreview-patch\tReview offline behavior.\n",
    );
    r.put(
        ".skillstencil/skills/review-patch.md",
        b"# Review\n- Check tests.\n",
    );
    // An unlisted body is not a source of generated instructions.
    r.put(".skillstencil/skills/unlisted.md", b"");
    r.valid(1);
    assert!(!r.0.join("AGENTS.md").exists());
    assert!(!r.0.join(".agents").exists());
    assert!(!r.0.join(".claude").exists());

    r.run(&["sync", "--apply"], 0);
    r.valid(1);
    r.run(&["doctor"], 0);
    let path = r.0.join("AGENTS.md");
    let old = fs::read_to_string(&path).unwrap();
    let changed = old.replace("Record unit tests.", "Record smoke tests.");
    assert_ne!(old, changed);
    fs::write(&path, changed).unwrap();
    let before = r.snapshot();
    let drift = r.run(&["doctor"], 2);
    assert!(drift.stdout.is_empty() && !drift.stderr.is_empty());
    // The generated edit is a conflict for doctor, but not a source error.
    r.valid(1);
    assert_eq!(r.snapshot(), before);
}

#[test]
fn validates_only_listed_sources_with_catalog_limits_and_line_endings() {
    for count in [0, 1, 64] {
        for (bom, eol) in [("", "\n"), ("\u{feff}", "\n"), ("\u{feff}", "\r\n")] {
            let r = Repo::new();
            r.put(
                RULES,
                format!("{bom}# Team rules{eol}- Record tests (한글).{eol}").as_bytes(),
            );
            let mut catalog = format!("{bom}# Team catalog{eol}");
            for i in (0..count).rev() {
                let id = format!("guide-{i:02}");
                catalog.push_str(&format!("{id}\tReview {id}.{eol}"));
                r.put(
                    &format!(".skillstencil/skills/{id}.md"),
                    format!("{bom}# Guide {i}{eol}- List results.{eol}").as_bytes(),
                );
            }
            r.put(CATALOG, catalog.as_bytes());
            r.put(".skillstencil/skills/unlisted.md", b"");
            let before = r.snapshot();
            r.valid(count);
            assert_eq!(r.snapshot(), before);
            for path in ["AGENTS.md", "CLAUDE.md", INDEX, ".agents", ".claude"] {
                assert!(!r.0.join(path).exists(), "{path}");
            }
        }
    }
    // The same source-byte limit as sync applies, after CRLF normalization.
    let r = Repo::new();
    r.put(RULES, VALID_RULES);
    r.put(CATALOG, b"review-patch\tReview tests.\n");
    r.put(
        ".skillstencil/skills/review-patch.md",
        &vec![b'x'; 16 * 1024],
    );
    r.valid(1);
    r.put(
        ".skillstencil/skills/review-patch.md",
        &vec![b'x'; 16 * 1024 + 1],
    );
    r.invalid("exceeds 16 KiB", true);
}

#[test]
fn malformed_source_or_late_missing_body_produces_no_partial_success() {
    for catalog in [
        b"review-patch Review tests.\n".as_slice(),
        b"Review-Patch\tReview tests.\n",
        b"review-patch\t\n",
        b"review-patch\tReview tests.\nreview-patch\tReview again.\n",
        b"review-patch\tReview\textra tab.\n",
    ] {
        let r = Repo::new();
        r.put(RULES, VALID_RULES);
        r.put(CATALOG, catalog);
        r.invalid(CATALOG, true);
    }
    let too_many = Repo::new();
    too_many.put(RULES, VALID_RULES);
    let catalog: String = (0..65)
        .map(|i| format!("guide-{i:02}\tReview tests.\n"))
        .collect();
    too_many.put(CATALOG, catalog.as_bytes());
    too_many.invalid("at most 64 skills", true);

    let r = Repo::new();
    r.put(RULES, b"");
    r.put(CATALOG, b"# Team catalog\n");
    r.invalid(RULES, true);
    r.put(RULES, VALID_RULES);
    r.put(
        CATALOG,
        b"a-first\tReview tests.\nz-last\tReview results.\n",
    );
    r.put(
        ".skillstencil/skills/a-first.md",
        b"# First\n- Record tests.\n",
    );
    // A missing last body must invalidate the whole report, not print the
    // count of already validated entries.
    r.invalid(".skillstencil/skills/z-last.md", true);
    r.put(".skillstencil/skills/z-last.md", b"");
    r.invalid(".skillstencil/skills/z-last.md", true);
    r.put(
        ".skillstencil/skills/z-last.md",
        b"# Last\n- Record results.\n",
    );
    r.valid(2);
}

#[test]
fn incomplete_profile_reuses_existing_restoration_errors() {
    let fresh = Repo::new();
    fresh.invalid("No shared profile found", false);
    for missing in [RULES, CATALOG] {
        let r = Repo::new();
        r.run(&["init", "--empty", "--apply"], 0);
        fs::remove_file(r.0.join(missing)).unwrap();
        r.invalid(missing, true);
        let err = r.run(&["validate"], 2);
        assert!(String::from_utf8_lossy(&err.stderr).contains("Restore"));
    }
    let r = Repo::new();
    r.run(&["init", "--apply"], 0);
    r.run(&["sync", "--apply"], 0);
    fs::remove_file(r.0.join(RULES)).unwrap();
    fs::remove_file(r.0.join(CATALOG)).unwrap();
    r.invalid("Restore", true);
    let err = r.run(&["validate"], 2);
    let text = String::from_utf8_lossy(&err.stderr);
    assert!(text.contains(RULES) && text.contains(CATALOG));
}

#[test]
fn validate_has_read_only_options_and_scoped_literal_root_values() {
    let r = Repo::new();
    for name in ["--empty", "--diff", "--json", "--apply", "--print"] {
        fs::create_dir(r.0.join(name)).unwrap();
        r.put(&format!("{name}/{RULES}"), VALID_RULES);
        r.put(&format!("{name}/{CATALOG}"), b"# No skills.\n");
    }
    let before = r.snapshot();
    for name in ["--empty", "--diff", "--json"] {
        let bare = r.run(&["validate", "--root", name], 0);
        let explicit = format!("./{name}");
        let spelled = r.run(&["validate", "--root", &explicit], 0);
        assert_eq!(bare.stdout, spelled.stdout);
        assert_eq!(bare.stderr, spelled.stderr);
        assert!(bare.stderr.is_empty());
    }
    for name in ["--apply", "--print"] {
        let bare = r.run(&["validate", "--root", name], 2);
        assert!(bare.stdout.is_empty());
        assert!(String::from_utf8_lossy(&bare.stderr).contains("--root needs a directory"));
        let explicit = format!("./{name}");
        let spelled = r.run(&["validate", "--root", &explicit], 0);
        assert!(spelled.stderr.is_empty());
    }
    for args in [
        vec!["validate", "--apply"],
        vec!["validate", "--empty"],
        vec!["validate", "--diff", "AGENTS.md"],
        vec!["validate", "--print", "AGENTS.md"],
        vec!["validate", "--json"],
        vec!["validate", "--root"],
        vec!["validate", "--root", ""],
        vec!["validate", "--root", ".", "--root", "."],
        vec!["validate", "--root", "missing"],
    ] {
        let out = r.run(&args, 2);
        assert!(out.stdout.is_empty() && !out.stderr.is_empty(), "{args:?}");
        assert_eq!(r.snapshot(), before);
    }
    let help = r.run(&["validate", "--root", "missing", "--help"], 0);
    let help = String::from_utf8(help.stdout).unwrap();
    assert!(help.contains("Usage: skillstencil validate [--root DIR]"));
    assert!(help.contains("Generated output drift is not checked"));
    assert!(!help.contains("--apply"));
    assert!(!help.contains("--diff"));
    assert!(!help.contains("--print"));
    assert!(!help.contains("--empty"));
    let general = r.run(&["--help"], 0);
    assert!(String::from_utf8_lossy(&general.stdout).contains("skillstencil validate [--root DIR]"));
    // Existing flags retain their current command-scoped meaning.
    let init = r.run(&["init", "--root", "--diff", "--empty"], 0);
    assert!(String::from_utf8_lossy(&init.stdout).contains("current"));
    let sync = r.run(&["sync", "--root", "--empty", "--diff", "AGENTS.md"], 0);
    assert!(String::from_utf8_lossy(&sync.stdout).contains("Focused preview: nothing written."));
    assert_eq!(r.snapshot(), before);
}

#[test]
fn fixture_allocator_preserves_occupied_directories_and_bounds_retry() {
    let parent = Repo::new();
    let stamp = 42;
    let first = AtomicUsize::new(0);
    let occupied: Vec<_> = (0..CREATE_ATTEMPTS)
        .map(|_| Repo::create_at(&parent.0, stamp, &first).unwrap())
        .collect();
    occupied[0].put("sentinel.txt", b"Keep existing bytes.");
    let before = parent.snapshot();
    let next = AtomicUsize::new(0);
    let error = Repo::create_at(&parent.0, stamp, &next).err().unwrap();
    assert_eq!(error.kind(), io::ErrorKind::AlreadyExists);
    assert_eq!(next.load(Ordering::Relaxed), CREATE_ATTEMPTS);
    assert_eq!(parent.snapshot(), before);
    let fresh = Repo::create_at(&parent.0, stamp, &next).unwrap();
    assert!(occupied.iter().all(|r| r.0 != fresh.0));
    drop(fresh);
    // Compare file contents after creation/removal changes the parent mtime.
    assert_eq!(
        fs::read(occupied[0].0.join("sentinel.txt")).unwrap(),
        b"Keep existing bytes."
    );
    let retry = AtomicUsize::new(0);
    let error = Repo::create_at(&parent.0.join("missing"), stamp, &retry)
        .err()
        .unwrap();
    assert_eq!(error.kind(), io::ErrorKind::NotFound);
    assert_eq!(retry.load(Ordering::Relaxed), 1);
}

// A deterministic directory timestamp change for the test's observation
// control only. Windows needs backup semantics to open a directory and
// FILE_WRITE_ATTRIBUTES to set its last-write time.
fn set_directory_modified(path: &Path, modified: SystemTime) {
    #[cfg(windows)]
    let directory = {
        use std::os::windows::fs::OpenOptionsExt;
        const FILE_WRITE_ATTRIBUTES: u32 = 0x100;
        const FILE_FLAG_BACKUP_SEMANTICS: u32 = 0x02000000;
        fs::OpenOptions::new()
            .access_mode(FILE_WRITE_ATTRIBUTES)
            .custom_flags(FILE_FLAG_BACKUP_SEMANTICS)
            .open(path)
            .unwrap()
    };
    #[cfg(not(windows))]
    let directory = fs::File::open(path).unwrap();
    directory.set_modified(modified).unwrap();
}

#[test]
fn fresh_snapshot_preserves_no_op_and_detects_file_and_directory_changes() {
    let r = Repo::new();
    let dir = r.0.join("ordinary");
    let file = dir.join("note.txt");
    r.put("ordinary/note.txt", b"Original bytes.");
    let before = r.snapshot();
    assert_eq!(fs::read(&file).unwrap(), b"Original bytes.");
    assert_eq!(fs::read_dir(&dir).unwrap().count(), 1);
    assert_eq!(r.snapshot(), before);

    // A known content write must still be detected.
    fs::write(&file, b"Different bytes.").unwrap();
    let written = r.snapshot();
    assert_eq!(
        written.keys().collect::<Vec<_>>(),
        before.keys().collect::<Vec<_>>()
    );
    assert_ne!(written[&file].0, before[&file].0);

    // Equal bytes with an intentionally different file timestamp are
    // unequal snapshots. No sleeps, timestamp rounding or tolerance.
    let file_time = UNIX_EPOCH + std::time::Duration::from_secs(1_600_000_002);
    {
        let handle = fs::OpenOptions::new().write(true).open(&file).unwrap();
        handle.set_modified(file_time).unwrap();
    }
    let stamped = r.snapshot();
    assert_eq!(stamped[&file].0, written[&file].0);
    assert_ne!(stamped[&file].1, written[&file].1);
    assert_eq!(
        stamped[&file].1,
        fs::symlink_metadata(&file).unwrap().modified().unwrap()
    );

    // The same check applies to directory metadata even when the complete
    // file tree, file bytes and file modification times are unchanged.
    let dir_time = UNIX_EPOCH + std::time::Duration::from_secs(1_600_000_004);
    set_directory_modified(&dir, dir_time);
    let after = r.snapshot();
    assert_eq!(
        after.keys().collect::<Vec<_>>(),
        stamped.keys().collect::<Vec<_>>()
    );
    assert_eq!(after[&file], stamped[&file]);
    assert_eq!(after[&dir].0, stamped[&dir].0);
    assert_ne!(after[&dir].1, stamped[&dir].1);
    assert_eq!(
        after[&dir].1,
        fs::symlink_metadata(&dir).unwrap().modified().unwrap()
    );
    assert_ne!(after, stamped);
    assert_eq!(r.snapshot(), after);
}

#[test]
fn list_reports_only_sorted_validated_ids_and_keeps_the_default_summary() {
    for count in [0, 1, 64] {
        for (bom, eol) in [("", "\n"), ("\u{feff}", "\r\n")] {
            let r = Repo::new();
            r.put(
                RULES,
                format!("{bom}# Team rules{eol}- Private rule text.{eol}").as_bytes(),
            );
            let mut catalog = format!("{bom}# Team catalog{eol}");
            let mut expected_ids = String::new();
            for i in (0..count).rev() {
                let id = format!("guide-{i:02}");
                catalog.push_str(&format!("{id}\tDescription text {i}.{eol}"));
                r.put(
                    &format!(".skillstencil/skills/{id}.md"),
                    format!("{bom}# Private body {i}{eol}- Review tests.{eol}").as_bytes(),
                );
            }
            for i in 0..count {
                expected_ids.push_str(&format!("skill  guide-{i:02}\n"));
            }
            r.put(CATALOG, catalog.as_bytes());
            r.put(".skillstencil/skills/not-listed.md", b"");
            let before = r.snapshot();
            let plain = r.run(&["validate"], 0);
            assert!(plain.stderr.is_empty());
            assert_eq!(
                String::from_utf8(plain.stdout.clone()).unwrap(),
                format!("Source profile valid: {count} listed skill(s). Generated file drift was not checked; use skillstencil doctor (keep any --root argument).\n")
            );
            expected_ids.push_str(std::str::from_utf8(&plain.stdout).unwrap());
            let listed = r.run(&["validate", "--list"], 0);
            assert_eq!(listed.stdout, expected_ids.as_bytes());
            assert!(listed.stderr.is_empty());
            assert_eq!(r.snapshot(), before);
            for path in ["AGENTS.md", "CLAUDE.md", INDEX, ".agents", ".claude"] {
                assert!(!r.0.join(path).exists(), "{path}");
            }
        }
    }
}

#[test]
fn list_is_source_only_and_never_reports_a_partial_success() {
    let r = Repo::new();
    r.run(&["init", "--empty", "--apply"], 0);
    r.put(RULES, VALID_RULES);
    r.put(
        CATALOG,
        b"z-last\tReview release behavior.\na-first\tReview test results.\n",
    );
    r.put(
        ".skillstencil/skills/a-first.md",
        b"Review offline tests.\n",
    );
    r.put(".skillstencil/skills/z-last.md", b"Review release notes.\n");
    let expected = concat!(
        "skill  a-first\n",
        "skill  z-last\n",
        "Source profile valid: 2 listed skill(s). Generated file drift was not checked; use skillstencil doctor (keep any --root argument).\n"
    );
    let check = |doctor_status| {
        let before = r.snapshot();
        let out = r.run(&["validate", "--list"], 0);
        assert_eq!(out.stdout, expected.as_bytes());
        assert!(out.stderr.is_empty());
        r.run(&["doctor"], doctor_status);
        assert_eq!(r.snapshot(), before);
    };
    check(1); // No generated outputs.
    r.run(&["sync", "--apply"], 0);
    check(0);
    r.put(RULES, b"# Team rules\n- Record integration tests.\n");
    check(1); // Editable source drift.
              // A manual edit to a generated output is a doctor conflict, not
              // grounds to hide a valid source-only catalog.
    let output = r.0.join("AGENTS.md");
    let old = fs::read_to_string(&output).unwrap();
    let edited = old.replace("Record unit tests.", "Manually edited generated rule.");
    assert_ne!(old, edited);
    fs::write(&output, edited).unwrap();
    check(2);

    // Even the lexically last listed body's failure must suppress all
    // output, including the earlier successfully checked skill ID.
    fs::remove_file(r.0.join(".skillstencil/skills/z-last.md")).unwrap();
    for missing in [true, false] {
        if !missing {
            r.put(".skillstencil/skills/z-last.md", b"");
        }
        let before = r.snapshot();
        let plain = r.run(&["validate"], 2);
        let listed = r.run(&["validate", "--list"], 2);
        assert!(plain.stdout.is_empty() && listed.stdout.is_empty());
        assert_eq!(listed.stderr, plain.stderr);
        assert!(String::from_utf8_lossy(&listed.stderr).contains("z-last.md"));
        assert_eq!(r.snapshot(), before);
    }
    r.put(CATALOG, b"invalid catalog row\n");
    let before = r.snapshot();
    let plain = r.run(&["validate"], 2);
    let listed = r.run(&["validate", "--list"], 2);
    assert!(plain.stdout.is_empty() && listed.stdout.is_empty());
    assert_eq!(plain.stderr, listed.stderr);
    assert_eq!(r.snapshot(), before);
    fs::remove_file(r.0.join(RULES)).unwrap();
    let before = r.snapshot();
    let plain = r.run(&["validate"], 2);
    let listed = r.run(&["validate", "--list"], 2);
    assert!(plain.stdout.is_empty() && listed.stdout.is_empty());
    assert_eq!(plain.stderr, listed.stderr);
    assert_eq!(r.snapshot(), before);
}

#[test]
fn list_is_scoped_to_validate_and_preserves_other_literal_roots() {
    let r = Repo::new();
    for name in ["--list", "--empty", "--diff", "--json"] {
        fs::create_dir(r.0.join(name)).unwrap();
        r.put(&format!("{name}/{RULES}"), VALID_RULES);
        r.put(&format!("{name}/{CATALOG}"), b"# No skills.\n");
    }
    let before = r.snapshot();
    for args in [
        vec!["validate", "--root", "./--list", "--list"],
        vec!["validate", "--list", "--root", "./--list"],
        vec!["validate", "--root", "--empty", "--list"],
        vec!["validate", "--root", "--diff", "--list"],
        vec!["validate", "--root", "--json", "--list"],
    ] {
        let out = r.run(&args, 0);
        assert!(out.stderr.is_empty());
        assert_eq!(
            out.stdout,
            b"Source profile valid: 0 listed skill(s). Generated file drift was not checked; use skillstencil doctor (keep any --root argument).\n"
        );
        assert_eq!(r.snapshot(), before);
    }
    let invalid = r.run(&["validate", "--root", "--list"], 2);
    assert!(invalid.stdout.is_empty());
    assert!(String::from_utf8_lossy(&invalid.stderr).contains("--root needs a directory"));
    for args in [
        vec!["validate", "--list", "--list"],
        vec!["validate", "--list", "--apply"],
        vec!["validate", "--list", "--print", "AGENTS.md"],
        vec!["validate", "--list", "--diff", "AGENTS.md"],
        vec!["validate", "--list", "--empty"],
        vec!["init", "--list"],
        vec!["sync", "--list"],
        vec!["doctor", "--list"],
        vec!["connect", "--list"],
        vec!["wizard", "--list"],
    ] {
        let out = r.run(&args, 2);
        assert!(out.stdout.is_empty() && !out.stderr.is_empty(), "{args:?}");
        assert_eq!(r.snapshot(), before);
    }
    for (command, status) in [
        ("init", 0),
        ("sync", 0),
        ("doctor", 1),
        ("connect", 0),
        ("wizard", 2),
    ] {
        let bare = r.run(&[command, "--root", "--list"], status);
        let spelled = r.run(&[command, "--root", "./--list"], status);
        assert_eq!(bare.stdout, spelled.stdout, "{command}");
        assert_eq!(bare.stderr, spelled.stderr, "{command}");
        assert_eq!(r.snapshot(), before);
    }
    let help = r.run(&["validate", "--root", "absent", "--help"], 0);
    let help = String::from_utf8(help.stdout).unwrap();
    assert!(help.contains("skillstencil validate [--root DIR] --list"));
    assert!(help.contains("no descriptions or bodies"));
    for command in ["wizard", "init", "sync", "doctor", "connect"] {
        let help = r.run(&[command, "--help"], 0);
        assert!(!String::from_utf8_lossy(&help.stdout).contains("--list"));
    }
    assert_eq!(r.snapshot(), before);
}
