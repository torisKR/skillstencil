//! Actual executable coverage for a changed-files-only sync preview.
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
                "skillstencil-changes-only-{}-{stamp}-{id}",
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
            "could not allocate a unique changes-only test directory",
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
}

impl Drop for Repo {
    fn drop(&mut self) {
        fs::remove_dir_all(&self.0).unwrap();
    }
}

fn assert_only(full: &Output, short: &Output, counts: (usize, usize, usize)) {
    assert_eq!(full.status, short.status);
    assert_eq!(full.stderr, short.stderr);
    assert!(full.stderr.is_empty());
    let (mut creates, mut updates, mut current) = (0, 0, 0);
    let mut expected = String::new();
    let mut footer = false;
    for row in std::str::from_utf8(&full.stdout)
        .unwrap()
        .split_inclusive('\n')
    {
        assert!(!footer, "unexpected row after existing footer");
        if row.starts_with("current  ") {
            current += 1;
            continue;
        }
        if row.starts_with("create   ") {
            creates += 1;
        } else if row.starts_with("update   ") {
            updates += 1;
        } else if row.starts_with("Preview:") || row == "Up to date.\n" {
            expected.push_str(&format!("Current files omitted: {current}.\n"));
            footer = true;
        }
        expected.push_str(row);
    }
    assert!(footer);
    assert_eq!((creates, updates, current), counts);
    assert_eq!(short.stdout, expected.as_bytes());
}

fn compare(r: &Repo, counts: (usize, usize, usize)) -> Output {
    let before = r.snapshot();
    let full = r.run(&["sync"], 0);
    let only = r.run(&["sync", "--changes-only"], 0);
    assert_only(&full, &only, counts);
    assert_eq!(r.snapshot(), before);
    only
}

fn compare_error(r: &Repo) {
    let before = r.snapshot();
    let full = r.run(&["sync"], 2);
    let only = r.run(&["sync", "--changes-only"], 2);
    assert!(only.stdout.is_empty() && full.stdout.is_empty());
    assert!(!full.stderr.is_empty());
    assert_eq!(full.stderr, only.stderr);
    assert_eq!(r.snapshot(), before);
}

#[test]
fn blank_profile_create_current_and_update_keep_the_exact_complete_preview() {
    let r = Repo::new();
    compare_error(&r);
    r.run(&["init", "--empty", "--apply"], 0);
    r.run(&["validate", "--list"], 0);
    let create = compare(&r, (3, 0, 0));
    assert!(String::from_utf8(create.stdout)
        .unwrap()
        .contains("Current files omitted: 0.\nPreview: 3 change(s);"));
    r.run(&["sync", "--apply"], 0);
    assert_eq!(
        compare(&r, (0, 0, 3)).stdout,
        b"Current files omitted: 3.\nUp to date.\n"
    );
    r.put(RULES, b"# Team rules\n- Review tests.\n");
    compare(&r, (0, 2, 1));
    let focused = r.run(&["sync", "--diff", "AGENTS.md"], 0);
    assert!(focused.stdout.starts_with(b"update   AGENTS.md\n"));
}

#[test]
fn maximum_catalog_omits_only_current_rows_and_keeps_every_changed_diff() {
    let r = Repo::new();
    r.run(&["init", "--empty", "--apply"], 0);
    let mut catalog = String::new();
    for n in (0..64).rev() {
        let id = format!("check-{n:02}");
        catalog.push_str(&format!("{id}\tReview item {n}.\n"));
        r.put(
            &format!(".skillstencil/skills/{id}.md"),
            format!("# Review\n- Check item {n}.\n").as_bytes(),
        );
    }
    r.put(CATALOG, catalog.as_bytes());
    compare(&r, (131, 0, 0));
    r.run(&["sync", "--apply"], 0);
    assert_eq!(
        compare(&r, (0, 0, 131)).stdout,
        b"Current files omitted: 131.\nUp to date.\n"
    );
    r.put(RULES, "# Team rules\n- Record 결과.  \n".as_bytes());
    let two = compare(&r, (0, 2, 129));
    assert!(String::from_utf8(two.stdout)
        .unwrap()
        .contains("(trailing spaces: 2)"));

    r.put(
        ".skillstencil/skills/check-00.md",
        "# Review\r\n- current  ordinary text.\t\n- Check 한글.\n".as_bytes(),
    );
    fs::remove_file(r.0.join(".agents/skills/check-63/SKILL.md")).unwrap();
    let mixed = compare(&r, (1, 4, 126));
    let mixed = String::from_utf8(mixed.stdout).unwrap();
    assert!(mixed.contains("+- current  ordinary text.\t\n"));
    assert!(mixed.contains("(trailing tabs: 1)"));

    let inventory = fs::read_to_string(r.0.join(".skillstencil/generated.tsv")).unwrap();
    r.put(
        ".skillstencil/generated.tsv",
        inventory.replace("check-00\n", "check-00\r\n").as_bytes(),
    );
    let mixed_eol = compare(&r, (1, 5, 125));
    assert!(String::from_utf8(mixed_eol.stdout)
        .unwrap()
        .contains(concat!(
            "-check-00\n",
            "  (line ending: CRLF)\n",
            "+check-00\n",
            "  (line ending: LF)\n"
        )));

    // Changes for earlier targets must not be disclosed if a later source
    // or output fails complete-plan validation.
    let late = r.0.join(".skillstencil/skills/check-63.md");
    let saved = fs::read(&late).unwrap();
    fs::remove_file(&late).unwrap();
    compare_error(&r);
    fs::write(&late, saved).unwrap();
    r.put(
        ".claude/skills/check-63/SKILL.md",
        b"# Local replacement.\n",
    );
    compare_error(&r);
}

#[test]
fn option_refusals_precede_project_read_and_never_write() {
    let r = Repo::new();
    let before = r.snapshot();
    for option in [
        vec!["--apply"],
        vec!["--print", "AGENTS.md"],
        vec!["--diff", "AGENTS.md"],
    ] {
        for flag_first in [true, false] {
            let mut args = vec!["sync", "--root", "missing"];
            if flag_first {
                args.push("--changes-only");
            }
            args.extend_from_slice(&option);
            if !flag_first {
                args.push("--changes-only");
            }
            let err = r.run(&args, 2);
            assert!(err.stdout.is_empty());
            assert!(String::from_utf8_lossy(&err.stderr)
                .contains("--changes-only cannot combine with --apply, --print or --diff"));
        }
    }
    for args in [
        &["sync", "--changes-only", "--changes-only"][..],
        &["sync", "--root", "--changes-only"],
        &["doctor", "--changes-only"],
        &["validate", "--changes-only"],
        &["init", "--changes-only"],
        &["connect", "--changes-only"],
        &["wizard", "--changes-only"],
    ] {
        let err = r.run(args, 2);
        assert!(err.stdout.is_empty() && !err.stderr.is_empty());
    }
    assert_eq!(r.snapshot(), before);
}

#[test]
fn changes_only_is_scoped_and_root_permutations_keep_literal_other_options() {
    let r = Repo::new();
    for (name, selected) in [
        ("--changes-only", "./--changes-only"),
        ("--empty", "--empty"),
        ("--json", "--json"),
        ("--list", "--list"),
    ] {
        fs::create_dir(r.0.join(name)).unwrap();
        let init_root = if name == "--empty" { "./--empty" } else { name };
        r.run(&["init", "--root", init_root, "--empty", "--apply"], 0);
        let before = r.snapshot();
        let full = r.run(&["sync", "--root", selected], 0);
        for args in [
            ["sync", "--root", selected, "--changes-only"],
            ["sync", "--changes-only", "--root", selected],
        ] {
            let only = r.run(&args, 0);
            assert_only(&full, &only, (3, 0, 0));
        }
        assert_eq!(r.snapshot(), before);
    }

    let before = r.snapshot();
    for (args, status) in [
        (&["doctor", "--root", "--changes-only"][..], 1),
        (&["validate", "--root", "--changes-only", "--list"], 0),
        (&["connect", "--root", "--changes-only"], 0),
        (&["init", "--root", "--changes-only", "--empty"], 0),
        (&["wizard", "--root", "--changes-only", "--help"], 0),
    ] {
        r.run(args, status);
    }
    assert_eq!(r.snapshot(), before);
}

#[test]
fn help_describes_read_only_scope_without_reading_the_project() {
    let r = Repo::new();
    let before = r.snapshot();
    let help = r.run(&["sync", "--root", "missing", "--help"], 0);
    let text = String::from_utf8(help.stdout).unwrap();
    assert!(text.contains("skillstencil sync [--root DIR] --changes-only"));
    assert!(text.contains("omit current file rows"));
    assert!(text.contains("Cannot combine with --apply, --print or --diff."));
    assert!(help.stderr.is_empty());
    for command in ["doctor", "validate", "init", "wizard", "connect"] {
        let help = r.run(&[command, "--help"], 0);
        assert!(!String::from_utf8(help.stdout)
            .unwrap()
            .contains("--changes-only"));
    }
    assert_eq!(r.snapshot(), before);
}
