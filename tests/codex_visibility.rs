use std::{
    collections::BTreeMap,
    fs,
    path::{Path, PathBuf},
    process::{Command, Output},
    sync::atomic::{AtomicUsize, Ordering},
};

static ID: AtomicUsize = AtomicUsize::new(0);
const RULES: &str = ".skillstencil/rules.md";
const AGENTS: &str = "AGENTS.md";
const OVERRIDE: &str = "AGENTS.override.md";
const BUDGET: usize = 32 * 1024;
const NOTE: &str = "Codex note:";

struct Repo(PathBuf);

impl Repo {
    fn new() -> Self {
        let path = std::env::temp_dir().canonicalize().unwrap().join(format!(
            "skillstencil-codex-advisory-{}-{}",
            std::process::id(),
            ID.fetch_add(1, Ordering::Relaxed)
        ));
        fs::create_dir(&path).unwrap();
        Self(path)
    }

    fn cli(&self, args: &[&str], expect: i32) -> Output {
        let out = Command::new(env!("CARGO_BIN_EXE_skillstencil"))
            .current_dir(&self.0)
            .args(args)
            .output()
            .unwrap();
        assert_eq!(out.status.code(), Some(expect), "{args:?}: {out:?}");
        out
    }

    fn init(&self) {
        self.cli(&["init", "--apply"], 0);
        self.cli(&["sync", "--apply"], 0);
    }

    fn snapshot(&self) -> BTreeMap<PathBuf, Option<Vec<u8>>> {
        fn walk(path: &Path, all: &mut BTreeMap<PathBuf, Option<Vec<u8>>>) {
            for entry in fs::read_dir(path).unwrap() {
                let path = entry.unwrap().path();
                if path.symlink_metadata().unwrap().is_symlink() {
                    all.insert(
                        path.clone(),
                        Some(
                            fs::read_link(path)
                                .unwrap()
                                .as_os_str()
                                .as_encoded_bytes()
                                .to_vec(),
                        ),
                    );
                } else if path.is_dir() {
                    all.insert(path.clone(), None);
                    walk(&path, all);
                } else {
                    all.insert(path.clone(), Some(fs::read(path).unwrap()));
                }
            }
        }

        let mut all = BTreeMap::new();
        walk(&self.0, &mut all);
        all
    }
}

impl Drop for Repo {
    fn drop(&mut self) {
        fs::remove_dir_all(&self.0).unwrap();
    }
}

#[test]
fn only_a_nonempty_root_override_warns_and_never_changes_the_project() {
    let r = Repo::new();
    r.init();
    let before = r.snapshot();
    assert!(r.cli(&["doctor"], 0).stderr.is_empty());
    assert_eq!(r.snapshot(), before);
    fs::write(r.0.join(OVERRIDE), b"").unwrap();
    let before = r.snapshot();
    assert!(r.cli(&["doctor"], 0).stderr.is_empty());
    assert_eq!(r.snapshot(), before);

    // File contents are not relevant: even non-UTF-8 bytes must not cause a
    // skillstencil read/validation error or appear in the warning.
    let contents = b"OVERRIDE_CONTENT_MUST_NOT_BE_COPIED\xff\n";
    fs::write(r.0.join(OVERRIDE), contents).unwrap();
    let before = r.snapshot();
    let out = r.cli(&["doctor"], 0);
    let note = String::from_utf8(out.stderr).unwrap();
    assert!(note.contains(OVERRIDE) && note.contains("may take precedence") && note.contains(NOTE));
    assert!(!note.contains("OVERRIDE_CONTENT_MUST_NOT_BE_COPIED"));
    assert_eq!(r.snapshot(), before);

    fs::write(r.0.join(RULES), b"The rule was edited.\n").unwrap();
    let before = r.snapshot();
    let drift = r.cli(&["doctor"], 1);
    assert!(String::from_utf8(drift.stderr).unwrap().contains(NOTE));
    assert!(String::from_utf8(drift.stdout).unwrap().contains("Drift:"));
    assert!(r.cli(&["sync"], 0).stderr.is_empty());
    assert_eq!(r.snapshot(), before);
}

#[cfg(unix)]
#[test]
fn override_link_is_not_followed_even_when_its_target_does_not_exist() {
    let r = Repo::new();
    r.init();
    std::os::unix::fs::symlink(r.0.join("missing"), r.0.join(OVERRIDE)).unwrap();
    let before = r.snapshot();
    let out = r.cli(&["doctor"], 0);
    assert!(String::from_utf8(out.stderr)
        .unwrap()
        .contains("did not follow"));
    assert_eq!(r.snapshot(), before);
}

#[test]
fn checks_byte_budget_with_multibyte_crlf_and_ignores_large_handwritten_suffix() {
    // The handwritten prefix is short in characters but long in actual bytes.
    for (prefix_len, expected) in [(BUDGET - 40, "extends past"), (BUDGET, "starts beyond")] {
        let r = Repo::new();
        let line = "한".repeat(prefix_len / 3);
        fs::write(
            r.0.join(AGENTS),
            format!("{line}{}\r\n", "X".repeat(prefix_len % 3)),
        )
        .unwrap();
        r.init();
        let before = r.snapshot();
        let note = String::from_utf8(r.cli(&["doctor"], 0).stderr).unwrap();
        assert!(note.contains("32 KiB") && note.contains(expected), "{note}");
        assert_eq!(r.snapshot(), before);
    }

    let r = Repo::new();
    r.init();
    let mut content = fs::read(r.0.join(AGENTS)).unwrap();
    content.extend(b"X".repeat(BUDGET));
    fs::write(r.0.join(AGENTS), content).unwrap();
    let before = r.snapshot();
    assert!(r.cli(&["doctor"], 0).stderr.is_empty());
    assert_eq!(r.snapshot(), before);
}

#[test]
fn default_byte_boundary_and_nested_override_are_not_false_positives() {
    let r = Repo::new();
    r.init();
    fs::create_dir(r.0.join("nested")).unwrap();
    fs::write(
        r.0.join("nested").join(OVERRIDE),
        b"Nested override is not a root override.\n",
    )
    .unwrap();
    let rendered = fs::read_to_string(r.0.join(AGENTS)).unwrap();
    let end =
        rendered.find("<!-- skillstencil:end -->").unwrap() + "<!-- skillstencil:end -->".len();
    let prepend = |count: usize| format!("{}\n{rendered}", "a".repeat(count - 1));
    fs::write(r.0.join(AGENTS), prepend(BUDGET - end)).unwrap();
    let before = r.snapshot();
    assert!(r.cli(&["doctor"], 0).stderr.is_empty());
    assert_eq!(r.snapshot(), before);
    fs::write(r.0.join(AGENTS), prepend(BUDGET - end + 1)).unwrap();
    let before = r.snapshot();
    let note = String::from_utf8(r.cli(&["doctor"], 0).stderr).unwrap();
    assert!(note.contains("extends past"));
    assert!(!note.contains(OVERRIDE));
    assert_eq!(r.snapshot(), before);
}
