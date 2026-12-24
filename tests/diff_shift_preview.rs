//! Real CLI regression: a one-line skill insertion plus its refreshed stamp
//! should not depict the unchanged body as removed and added.
use std::{
    collections::BTreeMap,
    fs,
    path::{Path, PathBuf},
    process::{Command, Output},
    time::{SystemTime, UNIX_EPOCH},
};

const SOURCE: &str = ".skillstencil/skills/review-patch.md";
const TARGETS: [&str; 2] = [
    ".agents/skills/review-patch/SKILL.md",
    ".claude/skills/review-patch/SKILL.md",
];
const INSERTED: &str = "New task: focus on input examples.";

struct Project(PathBuf);

impl Project {
    fn new() -> Self {
        let stamp = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let root = std::env::temp_dir().canonicalize().unwrap().join(format!(
            "skillstencil-diff-shift-{}-{stamp}",
            std::process::id()
        ));
        fs::create_dir(&root).unwrap();
        Self(root)
    }

    fn put(&self, relative: &str, data: &str) {
        let path = self.0.join(relative);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, data).unwrap();
    }

    fn run(&self, args: &[&str]) -> Output {
        Command::new(env!("CARGO_BIN_EXE_skillstencil"))
            .args(args)
            .arg("--root")
            .arg(&self.0)
            .output()
            .unwrap()
    }

    fn snapshot(&self) -> BTreeMap<PathBuf, Option<Vec<u8>>> {
        fn walk(root: &Path, folder: &Path, tree: &mut BTreeMap<PathBuf, Option<Vec<u8>>>) {
            for entry in fs::read_dir(folder).unwrap() {
                let path = entry.unwrap().path();
                let md = fs::symlink_metadata(&path).unwrap();
                let relative = path.strip_prefix(root).unwrap().to_path_buf();
                if md.is_dir() {
                    tree.insert(relative, None);
                    walk(root, &path, tree);
                } else {
                    assert!(md.is_file(), "{relative:?}");
                    tree.insert(relative, Some(fs::read(path).unwrap()));
                }
            }
        }

        let mut tree = BTreeMap::new();
        walk(&self.0, &self.0, &mut tree);
        tree
    }
}

impl Drop for Project {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

#[test]
fn early_skill_insertion_previews_only_the_new_line_and_refreshed_stamps() {
    let project = Project::new();
    project.put(".skillstencil/rules.md", "- Preserve handwritten notes.\n");
    project.put(
        ".skillstencil/skills.tsv",
        "review-patch\tReview a patch.\n",
    );
    let mut rows: Vec<_> = (0..100)
        .map(|i| {
            format!(
                "Step {i:03}: Verify the component behavior and record the reproducible evidence."
            )
        })
        .collect();
    project.put(SOURCE, &(rows.join("\n") + "\n"));
    let setup = project.run(&["sync", "--apply"]);
    assert!(setup.status.success(), "{setup:?}");

    let originals: Vec<_> = TARGETS
        .iter()
        .map(|path| fs::read_to_string(project.0.join(path)).unwrap())
        .collect();
    let third_row = rows[2].clone();
    rows.insert(2, INSERTED.into());
    project.put(SOURCE, &(rows.join("\n") + "\n"));
    let before = project.snapshot();

    let preview = project.run(&["sync"]);
    assert!(preview.status.success(), "{preview:?}");
    assert_eq!(project.snapshot(), before);
    let repeat = project.run(&["sync"]);
    assert!(repeat.status.success(), "{repeat:?}");
    assert_eq!(repeat.stdout, preview.stdout);
    assert_eq!(project.snapshot(), before);
    let doctor = project.run(&["doctor"]);
    assert_eq!(doctor.status.code(), Some(1), "{doctor:?}");
    assert_eq!(project.snapshot(), before);

    // No user files have changed so far. Explicit apply is a separate command.
    let applied = project.run(&["sync", "--apply"]);
    assert!(applied.status.success(), "{applied:?}");
    assert!(String::from_utf8_lossy(&applied.stdout).contains("Applied 2 file change(s)."));
    let after = project.snapshot();
    assert_eq!(
        before.keys().collect::<Vec<_>>(),
        after.keys().collect::<Vec<_>>()
    );
    for (path, bytes) in &before {
        if !TARGETS.iter().any(|target| path == Path::new(target)) {
            assert_eq!(after.get(path), Some(bytes), "{path:?}");
        }
    }

    let mut expected = vec![
        "current  AGENTS.md".to_string(),
        "current  CLAUDE.md".to_string(),
    ];
    for (path, old) in TARGETS.iter().zip(&originals) {
        let new = fs::read_to_string(project.0.join(path)).unwrap();
        let mut lines: Vec<_> = old.lines().collect();
        let insertion = lines.iter().position(|line| *line == third_row).unwrap();
        let old_stamp_line = lines.len();
        let old_stamp = *lines.last().unwrap();
        let new_stamp = new.lines().last().unwrap();
        assert!(old_stamp.starts_with("<!-- skillstencil:skill:v1 "));
        assert!(new_stamp.starts_with("<!-- skillstencil:skill:v1 "));
        assert_ne!(old_stamp, new_stamp);
        lines.insert(insertion, INSERTED);
        *lines.last_mut().unwrap() = new_stamp;
        // Independent content oracle: only one inserted body line and the
        // changed generated trailer, with all other bytes in order.
        assert_eq!(new, lines.join("\n") + "\n");
        expected.extend([
            format!("update   {path}"),
            format!("  @@ from line {} @@", insertion + 1),
            format!("+{INSERTED}"),
            format!("  @@ from line {old_stamp_line} @@"),
            format!("-{old_stamp}"),
            format!("+{new_stamp}"),
        ]);
    }
    expected.extend([
        "current  .skillstencil/generated.tsv".to_string(),
        "Preview: 2 change(s); nothing written. Repeat with --apply to write.".to_string(),
    ]);
    let shown = String::from_utf8(preview.stdout).unwrap();
    assert_eq!(shown.lines().collect::<Vec<_>>(), expected);
    assert!(
        shown.len() < 1024,
        "a simple insertion should stay a small preview"
    );
    let current = project.run(&["doctor"]);
    assert!(current.status.success(), "{current:?}");
    assert_eq!(project.snapshot(), after);
}

#[test]
fn mixed_inventory_line_endings_are_visible_before_sync() {
    let project = Project::new();
    project.put(".skillstencil/rules.md", "- Preserve handwritten notes.\n");
    project.put(
        ".skillstencil/skills.tsv",
        "review-patch\tReview a patch.\n",
    );
    project.put(SOURCE, "Check the patch.\n");
    assert!(project.run(&["sync", "--apply"]).status.success());
    let path = project.0.join(".skillstencil/generated.tsv");
    let normalized = fs::read_to_string(&path).unwrap();
    let mixed = normalized.replace("review-patch\n", "review-patch\r\n");
    fs::write(&path, mixed.as_bytes()).unwrap();
    let before = project.snapshot();

    let preview = project.run(&["sync"]);
    assert!(preview.status.success(), "{preview:?}");
    assert!(String::from_utf8_lossy(&preview.stdout).contains(concat!(
        "update   .skillstencil/generated.tsv\n",
        "  @@ from line 2 @@\n",
        "-review-patch\n",
        "  (line ending: CRLF)\n",
        "+review-patch\n",
        "  (line ending: LF)\n",
    )));
    assert!(!preview.stdout.contains(&b'\r'));
    assert_eq!(project.snapshot(), before);

    let applied = project.run(&["sync", "--apply"]);
    assert!(applied.status.success(), "{applied:?}");
    let mut expected = before;
    expected.insert(
        PathBuf::from(".skillstencil/generated.tsv"),
        Some(normalized.into_bytes()),
    );
    assert_eq!(project.snapshot(), expected);
    assert!(project.run(&["doctor"]).status.success());
}

#[test]
fn markdown_trailing_hard_break_changes_are_visible_before_sync() {
    let project = Project::new();
    const RULES: &str = ".skillstencil/rules.md";
    project.put(RULES, "Run tests.  \nRecord results.\n");
    project.put(".skillstencil/skills.tsv", "# Empty catalog.\n");
    assert!(project.run(&["sync", "--apply"]).status.success());
    project.put(RULES, "Run tests.\nRecord results.\n");
    let before = project.snapshot();

    let preview = project.run(&["sync"]);
    assert!(preview.status.success(), "{preview:?}");
    let shown = String::from_utf8(preview.stdout).unwrap();
    assert_eq!(
        shown
            .matches("-Run tests.  \n  (trailing spaces: 2)\n")
            .count(),
        2,
        "{shown}"
    );
    assert_eq!(shown.matches("+Run tests.\n").count(), 2);
    assert_eq!(project.snapshot(), before);

    let applied = project.run(&["sync", "--apply"]);
    assert!(applied.status.success(), "{applied:?}");
    let mut expected = before;
    for name in ["AGENTS.md", "CLAUDE.md"] {
        let new = fs::read_to_string(project.0.join(name)).unwrap();
        assert!(new.contains("Run tests.\nRecord results.\n"));
        assert!(!new.contains("trailing spaces:"));
        expected.insert(PathBuf::from(name), Some(new.into_bytes()));
    }
    assert_eq!(project.snapshot(), expected);
    assert!(project.run(&["doctor"]).status.success());
}
