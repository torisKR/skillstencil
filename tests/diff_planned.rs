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
const TARGETS: &[&str] = &[
    "AGENTS.md",
    "CLAUDE.md",
    ".agents/skills/review-patch/SKILL.md",
    ".claude/skills/review-patch/SKILL.md",
    ".skillstencil/generated.tsv",
];
const RULES: &str = ".skillstencil/rules.md";
const CATALOG: &str = ".skillstencil/skills.tsv";
const BODY: &str = ".skillstencil/skills/review-patch.md";
const FOOTER: &str = "Focused preview: nothing written. Run skillstencil sync (keep any --root argument) to review the full plan before using --apply.\n";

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
        // Do not reuse stale fixtures if a PID and timestamp repeat.
        // Exclusive directory creation is the only successful allocation.
        for _ in 0..CREATE_ATTEMPTS {
            let id = next.fetch_add(1, Ordering::Relaxed);
            let root = parent.join(format!(
                "skillstencil-diff-planned-{}-{stamp}-{id}",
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
            "could not allocate a unique focused diff test directory",
        ))
    }

    fn run(&self, args: &[&str], code: i32) -> Output {
        let out = Command::new(env!("CARGO_BIN_EXE_skillstencil"))
            .current_dir(&self.0)
            .args(args)
            .output()
            .unwrap();
        assert_eq!(out.status.code(), Some(code), "{args:?}: {out:?}");
        out
    }

    fn put(&self, relative: &str, data: &[u8]) {
        let path = self.0.join(relative);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, data).unwrap();
    }

    fn snapshot(&self) -> BTreeMap<PathBuf, Option<Vec<u8>>> {
        fn walk(root: &Path, dir: &Path, files: &mut BTreeMap<PathBuf, Option<Vec<u8>>>) {
            for entry in fs::read_dir(dir).unwrap() {
                let entry = entry.unwrap();
                let path = entry.path();
                let relative = path.strip_prefix(root).unwrap().to_owned();
                if entry.file_type().unwrap().is_dir() {
                    files.insert(relative, None);
                    walk(root, &path, files);
                } else {
                    files.insert(relative, Some(fs::read(path).unwrap()));
                }
            }
        }
        let mut files = BTreeMap::new();
        walk(&self.0, &self.0, &mut files);
        files
    }

    fn compare(&self, paths: &[&str]) -> (usize, usize) {
        let before = self.snapshot();
        let full = self.run(&["sync"], 0);
        assert!(full.stderr.is_empty());
        let sections = full_sections(&full.stdout);
        assert_eq!(sections.len(), paths.len());
        let mut maximum = 0;
        for path in paths {
            let expected = focused(&sections[*path]);
            let result = self.run(&["sync", "--diff", path], 0);
            assert_eq!(result.stdout, expected, "{path}");
            assert!(result.stderr.is_empty(), "{path}");
            maximum = maximum.max(result.stdout.len());
        }
        assert_eq!(self.snapshot(), before);
        (full.stdout.len(), maximum)
    }
}

impl Drop for Repo {
    fn drop(&mut self) {
        fs::remove_dir_all(&self.0).unwrap();
    }
}

// Use the actual full CLI preview as the comparison oracle. Its file status
// rows are not +/- diff lines; retain the entire section with exact newlines.
fn full_sections(full: &[u8]) -> BTreeMap<&str, Vec<u8>> {
    let mut sections = BTreeMap::new();
    let mut selected = None;
    let mut ended = false;
    for line in std::str::from_utf8(full).unwrap().split_inclusive('\n') {
        assert!(!ended, "unexpected rows after the preview summary");
        if let Some(path) = line
            .strip_prefix("current  ")
            .or_else(|| line.strip_prefix("create   "))
            .or_else(|| line.strip_prefix("update   "))
        {
            let path = path.strip_suffix('\n').unwrap();
            assert!(sections.insert(path, Vec::new()).is_none(), "{path}");
            selected = Some(path);
        } else if line.starts_with("Preview:") || line == "Up to date.\n" {
            ended = true;
            continue;
        }
        sections
            .get_mut(selected.expect("status row precedes each diff"))
            .unwrap()
            .extend(line.as_bytes());
    }
    assert!(ended);
    sections
}

fn focused(section: &[u8]) -> Vec<u8> {
    let mut result = section.to_vec();
    result.extend(FOOTER.as_bytes());
    result
}

#[test]
fn focused_file_sections_match_full_preview_for_create_update_and_current_states() {
    let repo = Repo::new();
    repo.run(&["init", "--apply"], 0);
    repo.put("AGENTS.md", "\u{feff}# Local notes  ".as_bytes());
    repo.put("CLAUDE.md", b"");
    repo.put(RULES, "# Team rules\r\n\r\n- Review 한글.  \r\n".as_bytes());
    repo.put(BODY, "# Review\n\n- List concrete checks.\t\n".as_bytes());
    repo.compare(TARGETS);
    let first = String::from_utf8(repo.run(&["sync", "--diff", "AGENTS.md"], 0).stdout).unwrap();
    assert!(first.starts_with("update   AGENTS.md\n"));
    assert!(first.contains("(no final newline)") && first.contains("(trailing spaces: 2)"));
    let created = repo.run(&["sync", "--diff", TARGETS[2]], 0);
    assert!(String::from_utf8(created.stdout)
        .unwrap()
        .contains("(trailing tabs: 1)"));

    repo.run(&["sync", "--apply"], 0);
    repo.compare(TARGETS);
    let current = repo.run(&["sync", "--diff", "AGENTS.md"], 0);
    assert_eq!(current.stdout, focused(b"current  AGENTS.md\n"));

    // Changing source rules and deleting a listed generated file are
    // distinct, while other files may have no changes.
    repo.put(RULES, "# Team rules\n\n- Review 결과.\n".as_bytes());
    fs::remove_file(repo.0.join(TARGETS[2])).unwrap();
    repo.compare(TARGETS);
    assert!(repo
        .run(&["sync", "--diff", TARGETS[2]], 0)
        .stdout
        .starts_with(format!("create   {}\n", TARGETS[2]).as_bytes()));
    assert_eq!(
        repo.run(&["sync", "--diff", TARGETS[3]], 0).stdout,
        focused(format!("current  {}\n", TARGETS[3]).as_bytes())
    );
}

#[test]
fn focused_preview_preserves_mixed_eol_annotations_and_root_option_order() {
    let repo = Repo::new();
    repo.run(&["init", "--apply"], 0);
    repo.run(&["sync", "--apply"], 0);
    let inventory = fs::read_to_string(repo.0.join(TARGETS[4])).unwrap();
    repo.put(
        TARGETS[4],
        inventory
            .replace("review-patch\n", "review-patch\r\n")
            .as_bytes(),
    );
    repo.compare(TARGETS);
    let before = repo.snapshot();
    let direct = repo.run(&["sync", "--diff", TARGETS[4]], 0);
    let actual = String::from_utf8(direct.stdout.clone()).unwrap();
    assert!(actual.contains(concat!(
        "update   .skillstencil/generated.tsv\n",
        "  @@ from line 2 @@\n",
        "-review-patch\n",
        "  (line ending: CRLF)\n",
        "+review-patch\n",
        "  (line ending: LF)\n"
    )));
    assert!(!direct.stdout.contains(&b'\r'));
    for flag_first in [true, false] {
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_skillstencil"));
        cmd.current_dir(repo.0.parent().unwrap()).arg("sync");
        if flag_first {
            cmd.args(["--diff", TARGETS[4]]);
        }
        cmd.arg("--root").arg(&repo.0);
        if !flag_first {
            cmd.args(["--diff", TARGETS[4]]);
        }
        let output = cmd.output().unwrap();
        assert_eq!(output.status.code(), Some(0));
        assert_eq!(output.stdout, direct.stdout);
        assert_eq!(output.stderr, direct.stderr);
    }
    assert_eq!(repo.snapshot(), before);
}

#[test]
fn focused_preview_substantially_reduces_output_for_the_maximum_catalog() {
    let repo = Repo::new();
    repo.run(&["init", "--apply"], 0);
    let mut catalog = String::new();
    let mut paths = vec!["AGENTS.md".to_owned(), "CLAUDE.md".to_owned()];
    for i in (0..64).rev() {
        let id = format!("review-{i:02}");
        catalog.push_str(&format!("{id}\tReview patch number {i}.\n"));
        let mut body = format!("# Review {i}\n\n");
        for step in 0..12 {
            body.push_str(&format!(
                "- Check step {step}: record the actual verification result in the report.\n"
            ));
        }
        repo.put(&format!(".skillstencil/skills/{id}.md"), body.as_bytes());
    }
    repo.put(CATALOG, catalog.as_bytes());
    for i in 0..64 {
        paths.push(format!(".agents/skills/review-{i:02}/SKILL.md"));
        paths.push(format!(".claude/skills/review-{i:02}/SKILL.md"));
    }
    paths.push(TARGETS[4].to_owned());
    let refs: Vec<_> = paths.iter().map(String::as_str).collect();
    assert_eq!(refs.len(), 131);
    let (full, maximum) = repo.compare(&refs);
    assert!(full > maximum * 40, "full {full}B, focused max {maximum}B");
}

#[test]
fn focused_preview_refuses_unrelated_conflicts_before_printing_any_status() {
    let repo = Repo::new();
    let check = || {
        let before = repo.snapshot();
        let plain = repo.run(&["sync"], 2);
        let error = repo.run(&["sync", "--diff", "AGENTS.md"], 2);
        assert_eq!(error.stderr, plain.stderr);
        assert!(error.stdout.is_empty() && plain.stdout.is_empty());
        assert!(!error.stderr.is_empty());
        assert_eq!(repo.snapshot(), before);
    };
    check(); // Missing profile.
    repo.run(&["init", "--apply"], 0);
    repo.run(&["sync", "--apply"], 0);
    repo.put(RULES, b"New rule.\n");
    let original = fs::read(repo.0.join(TARGETS[3])).unwrap();
    repo.put(TARGETS[3], b"# Handwritten skill.\n");
    check(); // Conflict in a later, unselected target.
    repo.put(TARGETS[3], &original);
    fs::remove_file(repo.0.join(BODY)).unwrap();
    check();
    repo.put(BODY, b"Review changes.\n");
    repo.put(TARGETS[4], b"Unknown inventory.\n");
    check();
}

#[test]
fn focused_preview_only_selects_exact_planned_paths_and_rejects_conflicting_options() {
    let repo = Repo::new();
    repo.run(&["init", "--apply"], 0);
    repo.put("unrelated.txt", b"Ordinary unrelated notes.\n");
    fs::create_dir(repo.0.join("--diff")).unwrap();
    let before = repo.snapshot();
    let absolute = repo.0.join("unrelated.txt");
    for path in [
        "unrelated.txt",
        RULES,
        "agents.md",
        "./AGENTS.md",
        "../AGENTS.md",
        "AGENTS.md/",
        "AGENTS.md ",
        ".agents\\skills\\review-patch\\SKILL.md",
        absolute.to_str().unwrap(),
    ] {
        let error = repo.run(&["sync", "--diff", path], 2);
        assert!(error.stdout.is_empty(), "{path:?}");
        assert!(String::from_utf8(error.stderr)
            .unwrap()
            .contains("not a planned output"));
    }
    for args in [
        vec!["sync", "--diff"],
        vec!["sync", "--diff", ""],
        vec!["sync", "--diff", "--apply"],
        vec!["sync", "--diff", "--root", "."],
        vec!["sync", "--diff", "AGENTS.md", "--apply"],
        vec!["sync", "--apply", "--diff", "AGENTS.md"],
        vec!["sync", "--diff", "AGENTS.md", "--print", "CLAUDE.md"],
        vec!["sync", "--print", "CLAUDE.md", "--diff", "AGENTS.md"],
        vec!["sync", "--diff", "AGENTS.md", "--diff", "CLAUDE.md"],
        vec!["sync", "--diff", "AGENTS.md", "CLAUDE.md"],
        vec!["sync", "--root", "--diff"],
        vec!["doctor", "--diff", "AGENTS.md"],
        vec!["init", "--diff", "AGENTS.md", "--apply"],
        vec!["connect", "--diff", "AGENTS.md", "--apply"],
    ] {
        let error = repo.run(&args, 2);
        assert!(error.stdout.is_empty(), "{args:?}");
        assert!(!error.stderr.is_empty(), "{args:?}");
    }
    assert_eq!(repo.snapshot(), before);

    // The literal folder remains addressable by spelling it as a path.
    repo.run(&["init", "--root", "./--diff", "--apply"], 0);
    let before = repo.snapshot();
    let child = repo.run(&["sync", "--root", "./--diff", "--diff", "AGENTS.md"], 0);
    assert!(child.stdout.starts_with(b"create   AGENTS.md\n"));
    assert_eq!(repo.snapshot(), before);
}

#[test]
fn focused_diff_help_is_specific_and_does_not_require_a_profile() {
    let repo = Repo::new();
    let general = String::from_utf8(repo.run(&["--help"], 0).stdout).unwrap();
    assert!(general.contains("skillstencil sync [--root DIR] --diff PATH"));
    let help =
        String::from_utf8(repo.run(&["sync", "--root", "absent", "--help"], 0).stdout).unwrap();
    assert!(help.contains("without writing") && help.contains("Validates the full plan"));
    assert!(help.contains("cannot combine with --print or --apply"));
    assert!(help.contains("Run sync for the full preview before applying changes"));
    for command in ["connect", "init", "doctor"] {
        let help = String::from_utf8(repo.run(&[command, "--help"], 0).stdout).unwrap();
        assert!(!help.contains("--diff"));
    }
    assert!(repo.snapshot().is_empty());
}

#[cfg(unix)]
#[test]
fn focused_diff_rejects_non_utf8_path_without_lossy_conversion() {
    use std::os::unix::ffi::OsStrExt;
    let repo = Repo::new();
    repo.run(&["init", "--apply"], 0);
    let before = repo.snapshot();
    let out = Command::new(env!("CARGO_BIN_EXE_skillstencil"))
        .current_dir(&repo.0)
        .args(["sync", "--diff"])
        .arg(std::ffi::OsStr::from_bytes(b"AGENTS.md\xff"))
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(2));
    assert!(out.stdout.is_empty());
    assert!(String::from_utf8_lossy(&out.stderr).contains("--diff needs"));
    assert_eq!(repo.snapshot(), before);
}

#[test]
fn only_sync_reserves_diff_as_an_option_named_root() {
    let repo = Repo::new();
    fs::create_dir(repo.0.join("--diff")).unwrap();
    let before = repo.snapshot();
    for command in ["init", "connect"] {
        let bare = repo.run(&[command, "--root", "--diff"], 0);
        let explicit = repo.run(&[command, "--root", "./--diff"], 0);
        assert_eq!(bare.stdout, explicit.stdout);
        assert_eq!(bare.stderr, explicit.stderr);
        assert_eq!(repo.snapshot(), before);
    }
    // Keep the old literal root-value spelling for applied non-sync commands.
    repo.run(&["init", "--root", "--diff", "--apply"], 0);
    let before = repo.snapshot();
    let bare = repo.run(&["doctor", "--root", "--diff"], 1);
    let explicit = repo.run(&["doctor", "--root", "./--diff"], 1);
    assert_eq!(bare.stdout, explicit.stdout);
    assert_eq!(bare.stderr, explicit.stderr);
    let error = repo.run(&["sync", "--root", "--diff"], 2);
    assert!(error.stdout.is_empty());
    assert!(String::from_utf8_lossy(&error.stderr).contains("--root needs a directory"));
    let focused = repo.run(&["sync", "--root", "./--diff", "--diff", "AGENTS.md"], 0);
    assert!(focused.stdout.starts_with(b"create   AGENTS.md\n"));
    assert_eq!(repo.snapshot(), before);
}

#[test]
fn fixture_allocator_retries_existing_directory_and_bounds_collisions() {
    let parent = Repo::new();
    let stamp = 42;
    let first = AtomicUsize::new(0);
    let occupied: Vec<_> = (0..CREATE_ATTEMPTS)
        .map(|_| Repo::create_at(&parent.0, stamp, &first).unwrap())
        .collect();
    occupied[0].put("sentinel.txt", b"Keep the occupied fixture unchanged.");
    let before = parent.snapshot();
    let next = AtomicUsize::new(0);
    let error = Repo::create_at(&parent.0, stamp, &next).err().unwrap();
    assert_eq!(error.kind(), io::ErrorKind::AlreadyExists);
    assert_eq!(next.load(Ordering::Relaxed), CREATE_ATTEMPTS);
    assert_eq!(parent.snapshot(), before);
    let allocated = Repo::create_at(&parent.0, stamp, &next).unwrap();
    assert!(occupied.iter().all(|repo| repo.0 != allocated.0));
    drop(allocated);
    assert_eq!(parent.snapshot(), before);
    let next = AtomicUsize::new(0);
    let error = Repo::create_at(&parent.0.join("missing"), stamp, &next)
        .err()
        .unwrap();
    assert_eq!(error.kind(), io::ErrorKind::NotFound);
    assert_eq!(next.load(Ordering::Relaxed), 1);
    assert_eq!(parent.snapshot(), before);
}

#[test]
fn blank_init_and_focused_preview_compose_with_command_specific_root_names() {
    let repo = Repo::new();
    for name in ["--diff", "--empty"] {
        fs::create_dir(repo.0.join(name)).unwrap();
    }
    for name in ["--diff", "--empty"] {
        let explicit = format!("./{name}");
        let init_root = if name == "--empty" { &explicit } else { name };
        let sync_root = if name == "--diff" { &explicit } else { name };
        repo.run(&["init", "--empty", "--root", init_root, "--apply"], 0);
        let selected = repo.0.join(name);
        assert_eq!(
            fs::read(selected.join(RULES)).unwrap(),
            b"# Project rules\n"
        );
        assert_eq!(
            fs::read(selected.join(CATALOG)).unwrap(),
            b"# id<TAB>description; only explicitly listed skills are rendered.\n"
        );
        assert!(!selected.join(BODY).exists());
        assert!(!selected.join("AGENTS.md").exists());
        let before = repo.snapshot();
        let full = repo.run(&["sync", "--root", sync_root], 0);
        let sections = full_sections(&full.stdout);
        assert_eq!(sections.len(), 3);
        for path in ["AGENTS.md", "CLAUDE.md", ".skillstencil/generated.tsv"] {
            let out = repo.run(&["sync", "--diff", path, "--root", sync_root], 0);
            assert_eq!(out.stdout, focused(&sections[path]), "{name}: {path}");
            assert!(out.stderr.is_empty());
        }
        let bare = repo.run(&["doctor", "--root", name], 1);
        let spelled = repo.run(&["doctor", "--root", &explicit], 1);
        assert_eq!(bare.stdout, spelled.stdout);
        assert_eq!(bare.stderr, spelled.stderr);
        let bare = repo.run(&["connect", "--root", name], 0);
        let spelled = repo.run(&["connect", "--root", &explicit], 0);
        assert_eq!(bare.stdout, spelled.stdout);
        assert_eq!(bare.stderr, spelled.stderr);
        assert_eq!(repo.snapshot(), before);
        repo.run(&["sync", "--root", sync_root, "--apply"], 0);
        let after = repo.snapshot();
        let out = repo.run(&["sync", "--root", sync_root, "--diff", "AGENTS.md"], 0);
        assert_eq!(
            out.stdout,
            format!("current  AGENTS.md\n{FOOTER}").as_bytes()
        );
        assert_eq!(repo.snapshot(), after);
    }
    let before = repo.snapshot();
    for args in [
        vec!["init", "--root", "--empty", "--apply"],
        vec!["sync", "--root", "--diff"],
        vec!["init", "--empty", "--diff", "AGENTS.md"],
        vec!["sync", "--diff", "AGENTS.md", "--empty"],
    ] {
        let out = repo.run(&args, 2);
        assert!(out.stdout.is_empty() && !out.stderr.is_empty());
        assert_eq!(repo.snapshot(), before);
    }
    let general = String::from_utf8(repo.run(&["--help"], 0).stdout).unwrap();
    assert!(general.contains("--empty") && general.contains("--diff"));
    let init = String::from_utf8(repo.run(&["init", "--help"], 0).stdout).unwrap();
    let sync = String::from_utf8(repo.run(&["sync", "--help"], 0).stdout).unwrap();
    assert!(init.contains("--empty") && !init.contains("--diff"));
    assert!(sync.contains("--diff") && !sync.contains("--empty"));
    assert_eq!(repo.snapshot(), before);
}
