use std::{
    fs,
    path::{Path, PathBuf},
    process::{Command, Output, Stdio},
    sync::atomic::{AtomicUsize, Ordering},
};

static NEXT: AtomicUsize = AtomicUsize::new(0);
const TARGETS: &[&str] = &[
    "AGENTS.md",
    "CLAUDE.md",
    ".agents/skills/review-patch/SKILL.md",
    ".claude/skills/review-patch/SKILL.md",
    ".skillstencil/generated.tsv",
];
const RULES: &str = ".skillstencil/rules.md";
const BODY: &str = ".skillstencil/skills/review-patch.md";

struct Repo(PathBuf);

impl Repo {
    fn new() -> Self {
        let root = std::env::temp_dir().canonicalize().unwrap().join(format!(
            "skillstencil-print-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        fs::create_dir(&root).unwrap();
        Self(root)
    }

    fn run(&self, args: &[&str], code: i32) -> Output {
        let result = Command::new(env!("CARGO_BIN_EXE_skillstencil"))
            .current_dir(&self.0)
            .args(args)
            .output()
            .unwrap();
        assert_eq!(result.status.code(), Some(code), "{args:?}: {result:?}");
        result
    }

    fn put(&self, path: &str, data: &[u8]) {
        let path = self.0.join(path);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, data).unwrap();
    }

    fn snapshot(&self) -> Vec<(PathBuf, Option<Vec<u8>>)> {
        fn walk(root: &Path, dir: &Path, result: &mut Vec<(PathBuf, Option<Vec<u8>>)>) {
            for item in fs::read_dir(dir).unwrap() {
                let item = item.unwrap();
                let path = item.path();
                let relative = path.strip_prefix(root).unwrap().to_owned();
                if item.file_type().unwrap().is_dir() {
                    result.push((relative, None));
                    walk(root, &path, result);
                } else {
                    result.push((relative, Some(fs::read(path).unwrap())));
                }
            }
        }
        let mut result = Vec::new();
        walk(&self.0, &self.0, &mut result);
        result.sort();
        result
    }

    fn print_targets(&self) -> Vec<Vec<u8>> {
        let before = self.snapshot();
        let mut result = Vec::new();
        for path in TARGETS {
            // Run from another directory with --root and both supported option orders.
            let out = Command::new(env!("CARGO_BIN_EXE_skillstencil"))
                .current_dir(self.0.parent().unwrap())
                .args(["sync", "--print", path, "--root"])
                .arg(&self.0)
                .output()
                .unwrap();
            assert!(out.status.success(), "{path}: {out:?}");
            assert!(out.stderr.is_empty(), "{path}: {out:?}");
            let same = Command::new(env!("CARGO_BIN_EXE_skillstencil"))
                .current_dir(self.0.parent().unwrap())
                .args(["sync", "--root"])
                .arg(&self.0)
                .args(["--print", path])
                .output()
                .unwrap();
            assert!(same.status.success(), "{path}: {same:?}");
            assert!(same.stderr.is_empty(), "{path}: {same:?}");
            assert_eq!(out.stdout, same.stdout, "{path}");
            assert_eq!(self.snapshot(), before, "{path}");
            result.push(out.stdout);
        }
        result
    }
}

impl Drop for Repo {
    fn drop(&mut self) {
        fs::remove_dir_all(&self.0).unwrap();
    }
}

#[test]
fn printed_outputs_equal_applied_bytes_for_new_changed_and_current_files() {
    let repo = Repo::new();
    repo.run(&["init", "--apply"], 0);
    repo.put("AGENTS.md", b"# Existing notes\r\n");
    repo.put("CLAUDE.md", "\u{feff}# Existing notes\n".as_bytes());
    repo.put(RULES, "# Team rules\n\n- Review 배포 tests.\n".as_bytes());
    repo.put(BODY, "# Review\n\n1. Review 실제 결과.\n".as_bytes());

    // Exercise first generation, drift and the no-drift case. This uses
    // actual CLI bytes rather than deriving expected text from implementation.
    for changed in [false, true] {
        if changed {
            repo.put(
                RULES,
                "# Team rules\r\n\r\n- Report 수정 tests.\r\n".as_bytes(),
            );
            repo.put(BODY, "# Review\n\n1. Review 检查结果.\n".as_bytes());
        }
        let planned = repo.print_targets();
        assert!(planned[0].starts_with(b"# Existing notes\r\n"));
        assert!(planned[0].windows(2).any(|pair| pair == b"\r\n"));
        assert!(planned[1].starts_with(b"\xef\xbb\xbf# Existing notes\n"));
        let capture = Repo::new();
        let dest = capture.0.join("review.md");
        let before = repo.snapshot();
        let redirected = Command::new(env!("CARGO_BIN_EXE_skillstencil"))
            .current_dir(&repo.0)
            .args(["sync", "--print", "AGENTS.md"])
            .stdout(Stdio::from(fs::File::create(&dest).unwrap()))
            .stderr(Stdio::piped())
            .output()
            .unwrap();
        assert!(redirected.status.success(), "{redirected:?}");
        assert!(redirected.stdout.is_empty() && redirected.stderr.is_empty());
        assert_eq!(fs::read(dest).unwrap(), planned[0]);
        assert_eq!(repo.snapshot(), before);
        let preview = repo.run(&["sync"], 0);
        assert!(String::from_utf8_lossy(&preview.stdout).contains("nothing written"));
        repo.run(&["sync", "--apply"], 0);
        for (path, bytes) in TARGETS.iter().zip(&planned) {
            assert_eq!(&fs::read(repo.0.join(path)).unwrap(), bytes, "{path}");
        }
        assert_eq!(repo.print_targets(), planned, "current outputs");
    }
}

#[test]
fn print_never_reads_arbitrary_requested_paths_or_combines_with_apply() {
    let repo = Repo::new();
    repo.run(&["init", "--apply"], 0);
    repo.put("private.txt", b"private content, not a generated target");
    fs::create_dir(repo.0.join("--print")).unwrap();
    let before = repo.snapshot();
    let absolute = repo.0.join("private.txt");
    let mut bad_paths = vec![
        "private.txt",
        RULES,
        "./AGENTS.md",
        "../AGENTS.md",
        "agents.md",
        "AGENTS.md/",
        "AGENTS.m",
        ".agents\\skills\\review-patch\\SKILL.md",
    ];
    bad_paths.push(absolute.to_str().unwrap());
    for path in bad_paths {
        let error = repo.run(&["sync", "--print", path], 2);
        assert!(error.stdout.is_empty(), "{path}: {error:?}");
        assert!(String::from_utf8_lossy(&error.stderr).contains("not a planned output"));
        assert_eq!(repo.snapshot(), before, "{path}");
    }
    for args in [
        vec!["sync", "--print"],
        vec!["sync", "--print", ""],
        vec!["sync", "--print", "--apply"],
        vec!["sync", "--print", "--root", "."],
        vec!["sync", "--print", "AGENTS.md", "--apply"],
        vec!["sync", "--apply", "--print", "AGENTS.md"],
        vec!["sync", "--print", "AGENTS.md", "--print", "CLAUDE.md"],
        vec!["doctor", "--print", "AGENTS.md"],
        vec!["init", "--print", "AGENTS.md"],
        vec!["connect", "--print", "AGENTS.md"],
        vec!["init", "--root", "--print", "--apply"],
    ] {
        let result = repo.run(&args, 2);
        assert!(result.stdout.is_empty(), "{args:?}: {result:?}");
        assert!(!result.stderr.is_empty(), "{args:?}: {result:?}");
        assert_eq!(repo.snapshot(), before, "{args:?}");
    }
}

#[test]
fn print_refuses_conflicts_or_missing_sources_even_for_other_targets() {
    let repo = Repo::new();
    let before = repo.snapshot();
    let result = repo.run(&["sync", "--print", "AGENTS.md"], 2);
    assert!(result.stdout.is_empty());
    assert_eq!(repo.snapshot(), before);
    repo.run(&["init", "--apply"], 0);
    repo.run(&["sync", "--apply"], 0);
    let path = TARGETS[3];
    let original = fs::read(repo.0.join(path)).unwrap();
    repo.put(path, b"handwritten competitor");
    let before = repo.snapshot();
    let result = repo.run(&["sync", "--print", "AGENTS.md"], 2);
    assert!(result.stdout.is_empty());
    assert!(String::from_utf8_lossy(&result.stderr).contains(path));
    assert_eq!(repo.snapshot(), before);
    repo.put(path, &original);
    fs::remove_file(repo.0.join(BODY)).unwrap();
    let before = repo.snapshot();
    let result = repo.run(&["sync", "--print", "AGENTS.md"], 2);
    assert!(result.stdout.is_empty());
    assert!(String::from_utf8_lossy(&result.stderr).contains(BODY));
    assert_eq!(repo.snapshot(), before);
}

#[test]
fn print_help_is_specific_to_sync_and_does_not_require_a_profile() {
    let repo = Repo::new();
    let general = repo.run(&["--help"], 0);
    assert!(String::from_utf8_lossy(&general.stdout).contains("sync [--root DIR] --print PATH"));
    let help = String::from_utf8(repo.run(&["sync", "--help"], 0).stdout).unwrap();
    assert!(help.contains("Print one complete planned file"));
    assert!(help.contains("Cannot combine with --apply"));
    assert!(help.contains("Shell redirection can overwrite files"));
    assert!(help.contains("never to a project source or output"));
    for command in ["init", "doctor", "connect"] {
        let other_help = repo.run(&[command, "--help"], 0);
        assert!(!String::from_utf8_lossy(&other_help.stdout).contains("--print"));
    }
    assert!(repo.snapshot().is_empty());
}

#[cfg(unix)]
#[test]
fn print_rejects_non_utf8_path_without_lossy_conversion() {
    use std::os::unix::ffi::OsStrExt;
    let repo = Repo::new();
    repo.run(&["init", "--apply"], 0);
    let before = repo.snapshot();
    let out = Command::new(env!("CARGO_BIN_EXE_skillstencil"))
        .current_dir(&repo.0)
        .args(["sync", "--print"])
        .arg(std::ffi::OsStr::from_bytes(b"AGENTS.md\xff"))
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(2));
    assert!(out.stdout.is_empty());
    assert!(String::from_utf8_lossy(&out.stderr).contains("--print needs"));
    assert_eq!(repo.snapshot(), before);
}
