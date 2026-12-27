//! Exercise blank onboarding through the executable, not the profile helper.
use std::{
    collections::BTreeMap,
    fs, io,
    path::{Path, PathBuf},
    process::{Command, Output},
    sync::atomic::{AtomicUsize, Ordering},
};

static NEXT: AtomicUsize = AtomicUsize::new(0);
const RULES: &str = ".skillstencil/rules.md";
const CATALOG: &str = ".skillstencil/skills.tsv";
const DEMO: &str = ".skillstencil/skills/review-patch.md";
const INDEX: &str = ".skillstencil/generated.tsv";
const BLANK_RULES: &[u8] = b"# Project rules\n";
const BLANK_CATALOG: &[u8] = b"# id<TAB>description; only explicitly listed skills are rendered.\n";

struct Repo(PathBuf);
impl Repo {
    fn new() -> Self {
        let temp = std::env::temp_dir().canonicalize().unwrap();
        // A recycled process ID may leave an old fixture behind. Never reuse
        // that directory or clean it up; allocate a new one, with a hard cap.
        for _ in 0..256 {
            let dir = temp.join(format!(
                "skillstencil-init-empty-{}-{}",
                std::process::id(),
                NEXT.fetch_add(1, Ordering::Relaxed)
            ));
            match fs::create_dir(&dir) {
                Ok(()) => return Self(dir),
                Err(e) if e.kind() == io::ErrorKind::AlreadyExists => continue,
                Err(e) => panic!("could not create {dir:?}: {e}"),
            }
        }
        panic!("could not allocate a unique init-empty fixture after 256 attempts")
    }
    fn put(&self, path: &str, bytes: &[u8]) {
        let p = self.0.join(path);
        fs::create_dir_all(p.parent().unwrap()).unwrap();
        fs::write(p, bytes).unwrap();
    }
    fn get(&self, path: &str) -> Vec<u8> {
        fs::read(self.0.join(path)).unwrap()
    }
    fn cli(&self, args: &[&str], status: i32) -> Output {
        let out = Command::new(env!("CARGO_BIN_EXE_skillstencil"))
            .current_dir(&self.0)
            .args(args)
            .output()
            .unwrap();
        assert_eq!(out.status.code(), Some(status), "{args:?}: {out:?}");
        out
    }
    fn snapshot(&self) -> BTreeMap<PathBuf, Option<Vec<u8>>> {
        snapshot(&self.0)
    }
}
impl Drop for Repo {
    fn drop(&mut self) {
        fs::remove_dir_all(&self.0).unwrap();
    }
}

// Compare every file byte and directory, not just the two expected sources.
fn snapshot(root: &Path) -> BTreeMap<PathBuf, Option<Vec<u8>>> {
    let mut entries = BTreeMap::new();
    for entry in fs::read_dir(root).unwrap() {
        let path = entry.unwrap().path();
        if path.is_dir() {
            entries.insert(path.clone(), None);
            entries.extend(snapshot(&path));
        } else {
            entries.insert(path.clone(), Some(fs::read(path).unwrap()));
        }
    }
    entries
}

#[test]
fn blank_init_previews_then_creates_only_two_sources_in_selected_project() {
    let r = Repo::new();
    let selected = "한글 project";
    let project = r.0.join(selected);
    fs::create_dir(&project).unwrap();
    r.put("parent.txt", b"Unrelated parent.\n");
    r.put("sibling/AGENTS.md", b"Unrelated sibling.\n");
    let before = r.snapshot();
    let preview = r.cli(&["init", "--empty", "--root", selected], 0);
    assert!(preview.stderr.is_empty());
    let preview = String::from_utf8(preview.stdout).unwrap();
    assert_eq!(
        preview.lines().collect::<Vec<_>>(),
        [
            "create   .skillstencil/rules.md",
            "  @@ from line 1 @@",
            "+# Project rules",
            "create   .skillstencil/skills.tsv",
            "  @@ from line 1 @@",
            "+# id<TAB>description; only explicitly listed skills are rendered.",
            "Preview: 2 change(s); nothing written. Repeat with --apply to write.",
        ]
    );
    assert_eq!(r.snapshot(), before);

    let applied = r.cli(&["init", "--root", selected, "--apply", "--empty"], 0);
    let text = String::from_utf8(applied.stdout).unwrap();
    assert!(text.contains("Applied 2 file change(s)."));
    assert!(text.contains("Edit .skillstencil/rules.md"));
    assert!(text.contains("skillstencil sync") && text.contains("--root"));
    assert!(applied.stderr.is_empty());
    let mut expected = before;
    expected.insert(project.join(".skillstencil"), None);
    expected.insert(project.join(RULES), Some(BLANK_RULES.to_vec()));
    expected.insert(project.join(CATALOG), Some(BLANK_CATALOG.to_vec()));
    assert_eq!(r.snapshot(), expected);
    for args in [
        vec!["init", "--empty", "--root", selected],
        vec!["init", "--empty", "--root", selected, "--apply"],
        // The normal starter command respects the now-existing empty catalog.
        vec!["init", "--root", selected, "--apply"],
    ] {
        r.cli(&args, 0);
        assert_eq!(r.snapshot(), expected);
    }
}

#[test]
fn add_team_rule_then_preview_and_apply_without_demo_skill() {
    let r = Repo::new();
    r.put("AGENTS.md", b"Handwritten Codex notes.\r\n");
    r.put("CLAUDE.md", b"Handwritten Claude notes.\n");
    let notes = [r.get("AGENTS.md"), r.get("CLAUDE.md")];
    r.cli(&["init", "--empty", "--apply"], 0);
    assert_eq!(r.get("AGENTS.md"), notes[0]);
    assert_eq!(r.get("CLAUDE.md"), notes[1]);
    assert!(!r.0.join(INDEX).exists());

    let custom = "# Project rules\n- Record offline tests (오프라인 테스트).\n";
    r.put(RULES, custom.as_bytes());
    let before = r.snapshot();
    let preview = r.cli(&["sync"], 0);
    let stdout = String::from_utf8(preview.stdout).unwrap();
    assert!(stdout.contains("Preview: 3 change(s)"));
    assert_eq!(
        stdout
            .matches("+- Record offline tests (오프라인 테스트).")
            .count(),
        2
    );
    assert!(!stdout.contains("review-patch"));
    let planned =
        ["AGENTS.md", "CLAUDE.md"].map(|path| r.cli(&["sync", "--print", path], 0).stdout);
    assert_eq!(r.snapshot(), before);
    r.cli(&["sync", "--apply"], 0);
    for (index, path) in ["AGENTS.md", "CLAUDE.md"].into_iter().enumerate() {
        let result = r.get(path);
        assert_eq!(result, planned[index]);
        assert!(result.starts_with(&notes[index]));
        let text = String::from_utf8(result).unwrap().replace("\r\n", "\n");
        assert!(text.contains(custom));
        assert!(!text.contains("Working agreements"));
        assert!(!text.contains("Keep behavior changes small"));
    }
    assert_eq!(
        r.get(INDEX),
        b"# SkillStencil inventory v1; managed, one emitted name per line.\n"
    );
    assert_eq!(r.get(CATALOG), BLANK_CATALOG);
    assert_eq!(r.get(RULES), custom.as_bytes());
    for path in [DEMO, ".agents", ".claude", ".skillstencil/skills"] {
        assert!(!r.0.join(path).exists(), "{path}");
    }
    let current = r.snapshot();
    r.cli(&["doctor"], 0);
    r.cli(&["init", "--empty", "--apply"], 0);
    assert_eq!(r.snapshot(), current);
}

#[test]
fn complete_existing_sources_and_skill_bodies_are_never_replaced_or_repaired() {
    let r = Repo::new();
    r.cli(&["init", "--apply"], 0);
    r.cli(&["sync", "--apply"], 0);
    r.put(
        RULES,
        "\u{feff}# Team rules\r\n- Run smoke tests.\r\n".as_bytes(),
    );
    r.put(
        CATALOG,
        "\u{feff}# Team skills\r\nreview-patch\tReview offline behavior.\r\n".as_bytes(),
    );
    r.put(DEMO, b"Check offline save migrations.\r\n");
    r.put(".skillstencil/skills/notes.md", b"Independent notes.\n");
    let before = r.snapshot();
    for args in [vec!["init", "--empty"], vec!["init", "--empty", "--apply"]] {
        let out = r.cli(&args, 0);
        let text = String::from_utf8(out.stdout).unwrap();
        assert!(text.contains("current  .skillstencil/rules.md"));
        assert!(text.contains("current  .skillstencil/skills.tsv"));
        assert!(!text.contains("review-patch"));
        assert_eq!(r.snapshot(), before);
    }
    // Empty init is not a way to regenerate a catalog-listed missing body.
    fs::remove_file(r.0.join(DEMO)).unwrap();
    let missing = r.snapshot();
    r.cli(&["init", "--empty", "--apply"], 0);
    assert_eq!(r.snapshot(), missing);
    let out = r.cli(&["sync", "--apply"], 2);
    assert!(String::from_utf8_lossy(&out.stderr).contains(DEMO));
    assert_eq!(r.snapshot(), missing);
}

#[test]
fn incomplete_source_pair_and_managed_profile_require_restoration() {
    for managed in [false, true] {
        for missing in [RULES, CATALOG] {
            let r = Repo::new();
            r.cli(&["init", "--apply"], 0);
            if managed {
                r.cli(&["sync", "--apply"], 0);
            }
            fs::remove_file(r.0.join(missing)).unwrap();
            let before = r.snapshot();
            for args in [vec!["init", "--empty"], vec!["init", "--empty", "--apply"]] {
                let out = r.cli(&args, 2);
                assert!(out.stdout.is_empty());
                let err = String::from_utf8(out.stderr).unwrap();
                assert!(err.contains(missing) && err.contains("Restore"));
                assert_eq!(r.snapshot(), before);
            }
        }
    }
    let r = Repo::new();
    r.cli(&["init", "--apply"], 0);
    r.cli(&["sync", "--apply"], 0);
    fs::remove_file(r.0.join(RULES)).unwrap();
    fs::remove_file(r.0.join(CATALOG)).unwrap();
    let before = r.snapshot();
    let out = r.cli(&["init", "--empty", "--apply"], 2);
    let err = String::from_utf8(out.stderr).unwrap();
    assert!(out.stdout.is_empty());
    assert!(err.contains(RULES) && err.contains(CATALOG) && err.contains("Restore"));
    assert_eq!(r.snapshot(), before);
}

#[test]
fn empty_is_an_init_only_option_with_normal_root_and_help_behavior() {
    let r = Repo::new();
    fs::create_dir(r.0.join("--empty")).unwrap();
    let before = r.snapshot();
    for args in [
        vec!["init", "--empty", "--empty", "--apply"],
        vec!["init", "--empty", "--print", "AGENTS.md"],
        vec!["init", "--root", "--empty", "--apply"],
        vec!["connect", "--empty", "--apply"],
        vec!["sync", "--empty", "--apply"],
        vec!["doctor", "--empty"],
    ] {
        let out = r.cli(&args, 2);
        assert!(out.stdout.is_empty());
        assert!(!out.stderr.is_empty());
        assert_eq!(r.snapshot(), before);
    }
    let help = r.cli(&["init", "--empty", "--root", "missing", "--help"], 0);
    let help = String::from_utf8(help.stdout).unwrap();
    assert!(help.contains("init [--root DIR] --empty [--apply]"));
    assert!(help.contains("no demo"));
    assert!(help.contains("Existing sources stay intact"));
    assert_eq!(r.snapshot(), before);

    r.cli(&["init", "--root", "./--empty", "--empty", "--apply"], 0);
    let mut expected = before;
    expected.insert(r.0.join("--empty/.skillstencil"), None);
    expected.insert(r.0.join("--empty").join(RULES), Some(BLANK_RULES.to_vec()));
    expected.insert(
        r.0.join("--empty").join(CATALOG),
        Some(BLANK_CATALOG.to_vec()),
    );
    assert_eq!(r.snapshot(), expected);
}

#[test]
fn literal_empty_folder_still_works_for_other_commands() {
    let r = Repo::new();
    fs::create_dir(r.0.join("--empty")).unwrap();
    r.cli(&["init", "--root", "./--empty", "--apply"], 0);
    r.cli(&["sync", "--root", "./--empty", "--apply"], 0);
    let before = r.snapshot();
    for command in ["doctor", "sync", "connect"] {
        let literal = r.cli(&[command, "--root", "--empty"], 0);
        let explicit = r.cli(&[command, "--root", "./--empty"], 0);
        assert_eq!(literal.stdout, explicit.stdout, "{command}");
        assert_eq!(literal.stderr, explicit.stderr, "{command}");
        assert_eq!(r.snapshot(), before, "{command}");
    }
}
