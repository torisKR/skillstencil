use std::{
    fs,
    path::PathBuf,
    process::{Command, Output},
    sync::atomic::{AtomicUsize, Ordering},
};
static NEXT: AtomicUsize = AtomicUsize::new(0);

struct Repo(PathBuf);
impl Repo {
    fn new() -> Self {
        let dir = std::env::temp_dir().canonicalize().unwrap().join(format!(
            "skillstencil-test-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        fs::create_dir(&dir).unwrap();
        Self(dir)
    }
    fn put(&self, path: &str, s: &str) {
        let p = self.0.join(path);
        fs::create_dir_all(p.parent().unwrap()).unwrap();
        fs::write(p, s).unwrap();
    }
    fn get(&self, path: &str) -> String {
        fs::read_to_string(self.0.join(path)).unwrap()
    }
    fn exists(&self, path: &str) -> bool {
        self.0.join(path).exists()
    }
    fn cli(&self, cmd: &str, apply: bool, status: i32) -> Output {
        let mut c = Command::new(env!("CARGO_BIN_EXE_skillstencil"));
        c.args([cmd, "--root"]).arg(&self.0);
        if apply {
            c.arg("--apply");
        }
        let out = c.output().unwrap();
        assert_eq!(
            out.status.code(),
            Some(status),
            "{cmd}: {:?} {:?}",
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        );
        out
    }
    fn init() -> Self {
        let r = Self::new();
        r.cli("init", true, 0);
        r
    }
    fn synced() -> Self {
        let r = Self::init();
        r.cli("sync", true, 0);
        r
    }
}
impl Drop for Repo {
    fn drop(&mut self) {
        fs::remove_dir_all(&self.0).unwrap();
    }
}
#[test]
fn general_help_does_not_list_apply_for_doctor() {
    let r = Repo::new();
    let out = Command::new(env!("CARGO_BIN_EXE_skillstencil"))
        .current_dir(&r.0)
        .arg("--help")
        .output()
        .unwrap();
    assert!(out.status.success());
    let help = String::from_utf8(out.stdout).unwrap();
    assert!(help.contains("Usage: skillstencil <connect|init|sync> [--root DIR] [--apply]"));
    assert!(help
        .lines()
        .any(|line| line.trim() == "skillstencil doctor [--root DIR]"));
    assert!(help.contains("skillstencil <command> --help"));
    assert!(out.stderr.is_empty());
    assert_eq!(fs::read_dir(&r.0).unwrap().count(), 0);
}

#[test]
fn subcommand_help_explains_the_selected_command_without_accessing_the_project() {
    let r = Repo::new();
    let missing = r.0.join("missing project");
    for (command, accepts_apply, purpose, next_step) in [
        (
            "connect",
            true,
            "project-local setup skill",
            "does not launch",
        ),
        ("init", true, "editable starter files", "does not generate"),
        (
            "sync",
            true,
            "from .skillstencil/",
            "AGENTS.md and CLAUDE.md",
        ),
        (
            "doctor",
            false,
            "without writing",
            "0 = current, 1 = drift, 2 = error or conflict",
        ),
    ] {
        for flag in ["--help", "-h"] {
            let mut cli = Command::new(env!("CARGO_BIN_EXE_skillstencil"));
            cli.current_dir(&r.0)
                .args([command, "--root"])
                .arg(&missing);
            if accepts_apply {
                cli.arg("--apply");
            }
            let out = cli.arg(flag).output().unwrap();
            assert_eq!(out.status.code(), Some(0), "{command} {flag}: {out:?}");
            assert!(out.stderr.is_empty(), "{command} {flag}: {out:?}");
            let help = String::from_utf8(out.stdout).unwrap();
            let option = if accepts_apply { " [--apply]" } else { "" };
            let usage = format!("Usage: skillstencil {command} [--root DIR]{option}");
            assert_eq!(help.lines().next(), Some(usage.as_str()), "{help}");
            assert!(help.contains(purpose) && help.contains(next_step), "{help}");
            assert!(help.contains("current directory"));
            assert_eq!(help.contains("--apply"), accepts_apply);
        }
    }
    assert_eq!(fs::read_dir(&r.0).unwrap().count(), 0);
}

const SOURCE: &str = ".skillstencil/rules.md";
const LIST: &str = ".skillstencil/skills.tsv";
const BASE: &str = ".skillstencil/skills/review-patch.md";
const CODEX: &str = ".agents/skills/review-patch/SKILL.md";
const CLAUDE: &str = ".claude/skills/review-patch/SKILL.md";

#[test]
fn preview_and_doctor_never_write() {
    let r = Repo::new();
    r.cli("init", false, 0);
    assert!(!r.exists(".skillstencil"));
    r.cli("init", true, 0);
    let drift = r.cli("doctor", false, 1);
    let stdout = String::from_utf8(drift.stdout).unwrap();
    let hint = stdout.lines().last().unwrap();
    assert!(
        hint.contains("skillstencil sync") && hint.contains("--root"),
        "{hint}"
    );
    assert!(!hint.contains("--apply"), "{hint}");
    let o = r.cli("sync", false, 0);
    assert!(String::from_utf8_lossy(&o.stdout).contains("+# Working agreements"));
    assert!(!r.exists("AGENTS.md"));
    r.cli("doctor", true, 2);
    assert!(!r.exists(".agents"));
}

#[test]
fn catalog_errors_point_to_the_column_and_fix_without_echoing_input_or_writing() {
    let r = Repo::synced();
    let private = "Not for terminal output";
    let long_id = "a".repeat(65);
    let long_description = "한".repeat(171); // 513 UTF-8 bytes, not 513 characters.
    let cases = [
        (format!("review-patch {private}"), "one actual tab"),
        (
            format!("\t{private}"),
            "invalid ID (column 1): enter a skill ID",
        ),
        (
            format!("Review-Patch\t{private}"),
            "lowercase ASCII letters",
        ),
        (
            format!("{long_id}\t{private}"),
            "at most 64 ASCII characters",
        ),
        (format!("team--qa\t{private}"), "single hyphen between"),
        (
            format!("lpt2\t{private}"),
            "blocked for Windows compatibility",
        ),
        (
            format!("review-patch\t{private}\tteam"),
            "remove the extra tab",
        ),
        ("review-patch\t ".into(), "enter a short description"),
        (
            format!("review-patch\t{private} "),
            "remove leading or trailing whitespace",
        ),
        (
            format!("review-patch\t{long_description}"),
            "at most 512 UTF-8 bytes",
        ),
        (
            format!("review-patch\t@{private}"),
            "invalid description (column 2): reserved marker",
        ),
    ];
    let files = [
        "AGENTS.md",
        "CLAUDE.md",
        CODEX,
        CLAUDE,
        ".skillstencil/generated.tsv",
        BASE,
    ];
    let original = files.map(|path| r.get(path));
    r.put(SOURCE, "A pending source edit.\n");
    for (bad_row, hint) in cases {
        let catalog = format!("# team skills\r\n\r\n{bad_row}\r\n");
        r.put(LIST, &catalog);
        for (cmd, apply) in [("doctor", false), ("sync", false), ("sync", true)] {
            let result = r.cli(cmd, apply, 2);
            let message = String::from_utf8(result.stderr).unwrap();
            assert!(
                message.contains(&format!("{LIST}:3: ")) && message.contains(hint),
                "{message}"
            );
            assert!(!message.contains(private), "{message}");
            assert!(result.stdout.is_empty());
        }
        assert_eq!(r.get(LIST), catalog);
        assert_eq!(r.get(SOURCE), "A pending source edit.\n");
        assert_eq!(files.map(|path| r.get(path)), original);
    }
}

#[test]
fn duplicate_catalog_id_points_to_both_physical_lines_without_writing() {
    let r = Repo::synced();
    let files = [
        "AGENTS.md",
        "CLAUDE.md",
        CODEX,
        CLAUDE,
        ".skillstencil/generated.tsv",
    ];
    let original = files.map(|path| r.get(path));
    let pending_rules = "A pending source edit.\n";
    r.put(SOURCE, pending_rules);
    let first = "First description.";
    let second = "Second description.";
    let lines = [
        "# Shared skills".into(),
        "".into(),
        format!("review-patch\t{first}"),
        "other-skill\tCheck a separate workflow.".into(),
        "# Pasted rows".into(),
        "".into(),
        format!("review-patch\t{second}"),
    ];
    for (bom, eol) in [("", "\n"), ("\u{feff}", "\r\n")] {
        let catalog = format!("{bom}{}{eol}", lines.join(eol));
        r.put(LIST, &catalog);
        for (cmd, apply) in [("doctor", false), ("sync", false), ("sync", true)] {
            let result = r.cli(cmd, apply, 2);
            let message = String::from_utf8(result.stderr).unwrap();
            assert!(
                message.contains(&format!("{LIST}:7: duplicate ID review-patch")),
                "{message}"
            );
            assert!(
                message.contains("first listed on line 3") && message.contains("Keep one row"),
                "{message}"
            );
            assert!(
                !message.contains(first) && !message.contains(second),
                "{message}"
            );
            assert!(result.stdout.is_empty());
            assert_eq!(r.get(LIST), catalog);
            assert_eq!(r.get(SOURCE), pending_rules);
            assert_eq!(files.map(|path| r.get(path)), original);
        }
    }
}

#[test]
fn catalog_accepts_an_id_on_the_limit_and_a_512_byte_unicode_description() {
    let r = Repo::new();
    let id = format!("1-{}", "a".repeat(62));
    let description = format!("{}ok", "한".repeat(170));
    assert_eq!((id.len(), description.len()), (64, 512));
    let catalog = format!("{id}\t{description}\r\n");
    r.put(SOURCE, "List the tests.\n");
    r.put(LIST, &catalog);
    r.put(
        &format!(".skillstencil/skills/{id}.md"),
        "Review the release.\n",
    );
    r.cli("sync", false, 0);
    assert!(!r.exists("AGENTS.md") && !r.exists("CLAUDE.md"));
    r.cli("sync", true, 0);
    r.cli("doctor", false, 0);
    let codex = r.get(&format!(".agents/skills/{id}/SKILL.md"));
    assert!(codex.contains(&description));
    assert_eq!(codex, r.get(&format!(".claude/skills/{id}/SKILL.md")));
    assert_eq!(r.get(LIST), catalog);
}

#[test]
fn outputs_are_idempotent_rules_and_valid_skill_frontmatter() {
    let r = Repo::synced();
    let a = r.get(CODEX);
    assert_eq!(a, r.get(CLAUDE));
    assert!(a.starts_with("---\nname: 'review-patch'\ndescription: 'Review a proposed patch"));
    assert!(a.contains("\n---\n\n# Review a patch\n"));
    assert_eq!(r.get("AGENTS.md"), r.get("CLAUDE.md"));
    r.cli("doctor", false, 0);
    let out = r.cli("sync", true, 0);
    assert!(String::from_utf8_lossy(&out.stdout).contains("Applied 0"));
    assert_eq!(r.get(CODEX), a);
}

#[test]
fn unclosed_handwritten_fence_prevents_install_and_refresh() {
    for name in ["AGENTS.md", "CLAUDE.md"] {
        for (nl, bom, fence, short) in [
            ("\n", "", "````md", "```"),
            ("\r\n", "\u{feff}", "  ~~~~sh", " ~~~"),
        ] {
            let r = Repo::new();
            let other = if name == "AGENTS.md" {
                "CLAUDE.md"
            } else {
                "AGENTS.md"
            };
            let old = format!("{bom}# Scratch{nl}{nl}{fence}{nl}Private example{nl}{short}{nl}");
            r.put(SOURCE, "- Verify current rule.\n");
            r.put(LIST, "# No skills.\n");
            r.put(name, &old);
            for (cmd, apply) in [("doctor", false), ("sync", false), ("sync", true)] {
                let failure = r.cli(cmd, apply, 2);
                let error = String::from_utf8_lossy(&failure.stderr);
                assert!(
                    error.contains(name)
                        && error.contains("close the handwritten Markdown code fence"),
                    "{error}"
                );
                assert_eq!(r.get(name), old);
                assert_eq!(r.get(SOURCE), "- Verify current rule.\n");
                assert!(!r.exists(other));
                assert!(!r.exists(".skillstencil/generated.tsv"));
            }
            let closing = if fence.contains('`') { "````" } else { "~~~~" };
            let fixed = format!("{old}{closing}{nl}");
            r.put(name, &fixed);
            r.cli("sync", true, 0);
            let installed = r.get(name);
            assert!(installed.starts_with(&fixed), "{installed:?}");
            let managed = installed.strip_prefix(&fixed).unwrap();
            let misplaced = format!("{old}{managed}{closing}{nl}");
            r.put(name, &misplaced);
            let sibling = r.get(other);
            let inventory = r.get(".skillstencil/generated.tsv");
            r.put(SOURCE, "- Verify changed rule.\n");
            for (cmd, apply) in [("doctor", false), ("sync", false), ("sync", true)] {
                let failure = r.cli(cmd, apply, 2);
                assert!(String::from_utf8_lossy(&failure.stderr)
                    .contains("close the handwritten Markdown code fence"));
                assert_eq!(r.get(name), misplaced);
                assert_eq!(r.get(other), sibling);
                assert_eq!(r.get(".skillstencil/generated.tsv"), inventory);
                assert_eq!(r.get(SOURCE), "- Verify changed rule.\n");
            }
            r.put(name, &installed);
            r.cli("sync", true, 0);
            assert!(r.get(name).starts_with(&fixed));
            assert!(r.get(name).contains("Verify changed rule."));
            r.cli("doctor", false, 0);
        }
    }
}

#[test]
fn unclosed_handwritten_root_html_prevents_install_and_refresh() {
    for name in ["AGENTS.md", "CLAUDE.md"] {
        for (tag, old, closer, line) in [
            (
                "pre",
                "\u{feff}<PrE>\r\nPrivate example.\r\n",
                "</pRe>\r\n",
                1,
            ),
            (
                "script",
                "# Notes\n\n   <ScRiPt type=\"text/plain\">\nPrivate example.\n",
                "</sCrIpT>\n",
                3,
            ),
            (
                "style",
                "# Notes\n<style media=\"screen\">\n.example { color: blue; }\n",
                "</STYLE>\n",
                2,
            ),
            (
                "textarea",
                "\u{feff}# 팀\r\n\r\n  <TEXTAREA rows=\"2\">\r\nPrivate example.\r\n",
                "</textarea>\r\n",
                3,
            ),
        ] {
            let r = Repo::new();
            let other = if name == "AGENTS.md" {
                "CLAUDE.md"
            } else {
                "AGENTS.md"
            };
            let expected = format!("{name}: close the handwritten HTML block opened at line {line} with </{tag}> before syncing rules.");
            r.put(SOURCE, "- Verify current rule.\n");
            r.put(LIST, "# No skills.\n");
            r.put(name, old);
            for (cmd, apply) in [("doctor", false), ("sync", false), ("sync", true)] {
                let failure = r.cli(cmd, apply, 2);
                let error = String::from_utf8_lossy(&failure.stderr);
                assert!(error.contains(&expected), "{error}");
                assert!(error.contains("Nothing written."), "{error}");
                assert!(!error.contains("Private example."), "{error}");
                assert_eq!(r.get(name), old);
                assert_eq!(r.get(SOURCE), "- Verify current rule.\n");
                assert_eq!(r.get(LIST), "# No skills.\n");
                assert!(!r.exists(other));
                assert!(!r.exists(".skillstencil/generated.tsv"));
            }
            let fixed = format!("{old}{closer}");
            r.put(name, &fixed);
            r.cli("sync", true, 0);
            let installed = r.get(name);
            assert!(installed.starts_with(&fixed));
            let managed = installed.strip_prefix(&fixed).unwrap();
            // A valid old stamp does not make the surrounding HTML safe.
            // Moving the closer after the generated section leaves its
            // handwritten prefix unclosed, even though the file has a closer.
            let misplaced = format!("{old}{managed}{closer}");
            r.put(name, &misplaced);
            let sibling = r.get(other);
            let inventory = r.get(".skillstencil/generated.tsv");
            r.put(SOURCE, "- Verify changed rule.\n");
            for (cmd, apply) in [("doctor", false), ("sync", false), ("sync", true)] {
                let failure = r.cli(cmd, apply, 2);
                let error = String::from_utf8_lossy(&failure.stderr);
                assert!(error.contains(&expected), "{error}");
                assert!(error.contains("Nothing written."), "{error}");
                assert_eq!(r.get(name), misplaced);
                assert_eq!(r.get(other), sibling);
                assert_eq!(r.get(".skillstencil/generated.tsv"), inventory);
                assert_eq!(r.get(SOURCE), "- Verify changed rule.\n");
                assert_eq!(r.get(LIST), "# No skills.\n");
            }
            // Move the owner's closer back; the CLI never edits the prefix.
            r.put(name, &installed);
            r.cli("sync", true, 0);
            assert!(r.get(name).starts_with(&fixed));
            assert!(r.get(name).contains("Verify changed rule."));
            r.cli("doctor", false, 0);
        }
    }
}

#[test]
fn closed_and_literal_raw_html_in_handwritten_prefix_preserve_sync() {
    for prefix in [
        "<pre>\nExample.\n</PRE>\n",
        "# Notes\n<script type=\"text/plain\">\nExample.\n</ScRiPt>\n",
        "\u{feff}<STYLE>\r\n.example { color: blue; }\r\n</style>\r\n",
        "<textarea rows=\"2\">\nExample.\n</textarea>\n",
        "Example: `<script>` is literal.\n",
        "```md\n<pre>\nExample.\n```\n",
        "    <textarea>\n    Indented literal.\n",
        "- Item\n  ```md\n  <style>\n  Child literal.\n",
        "- Item\n  <script type=\"text/plain\">\n  Closed child.\n  </script>\n",
    ] {
        let r = Repo::new();
        r.put(SOURCE, "- New rule.\n");
        r.put(LIST, "# No skills.\n");
        for name in ["AGENTS.md", "CLAUDE.md"] {
            r.put(name, prefix);
        }
        r.cli("sync", true, 0);
        for name in ["AGENTS.md", "CLAUDE.md"] {
            let text = r.get(name);
            assert!(text.starts_with(prefix), "{prefix:?}: {text:?}");
            assert!(text.contains("New rule."));
        }
        r.cli("doctor", false, 0);
    }
}

#[test]
fn fence_after_noninterrupting_marker_is_still_a_root_fence() {
    for marker in ["2. Not a list.", "1.", "2.", "*", "+", "-"] {
        let r = Repo::new();
        let old = format!("Paragraph.\n{marker}\n   ~~~text\nexample\n");
        r.put("AGENTS.md", &old);
        r.put(SOURCE, "- New rule.\n");
        r.put(LIST, "# No skills.\n");
        let failure = r.cli("sync", true, 2);
        assert!(String::from_utf8_lossy(&failure.stderr)
            .contains("close the handwritten Markdown code fence opened at line 3"));
        assert_eq!(r.get("AGENTS.md"), old);
        assert!(!r.exists("CLAUDE.md"));
        assert!(!r.exists(".skillstencil/generated.tsv"));
    }
}

#[test]
fn non_setext_lines_do_not_make_ordered_prose_a_list_before_root_fence() {
    for prefix in ["Title\n\n===\n", "Title\n== =\n", "Title\n    ===\n"] {
        let r = Repo::new();
        let old = format!("{prefix}2. Not a list.\n   ~~~text\nexample\n");
        r.put("AGENTS.md", &old);
        r.put(SOURCE, "- New rule.\n");
        r.put(LIST, "# No skills.\n");
        let failure = r.cli("sync", true, 2);
        assert!(String::from_utf8_lossy(&failure.stderr)
            .contains("close the handwritten Markdown code fence"));
        assert_eq!(r.get("AGENTS.md"), old);
        assert!(!r.exists("CLAUDE.md"));
        assert!(!r.exists(".skillstencil/generated.tsv"));
    }
}

#[test]
fn literal_and_balanced_fences_in_handwritten_prefix_do_not_block_sync() {
    for prefix in [
        "# Examples\n\n```md\n- demo\n````\n",
        "# Editor notes\n<!-- example:\n```md\n-->\n",
        "    ```md\n    - literal indented sample\n",
        "- Item\n  ```md\n  - literal child\n",
        "Paragraph.\n1. Item\n   ~~~text\n   literal child\n",
        "Title\n===\n*\n  ```md\n  Child\n",
        "Title\n===\n2. Item\n   ```md\n   Child\n",
        "Title\n  = \t\n2. Item\n   ~~~text\n   Child\n",
        "Title\n--\n+\n  ~~~text\n  Child\n",
        "> ```md\n> literal quote\n",
        "# Invalid info string\n```example`\n",
        "\u{feff}# Examples\r\n\r\n   ~~~~text\r\n   ~~~~~\r\n",
    ] {
        let r = Repo::new();
        r.put(SOURCE, "- New rule.\n");
        r.put(LIST, "# No skills.\n");
        r.put("AGENTS.md", prefix);
        r.put("CLAUDE.md", prefix);
        r.cli("sync", true, 0);
        for name in ["AGENTS.md", "CLAUDE.md"] {
            let text = r.get(name);
            assert!(text.starts_with(prefix), "{prefix:?}: {text:?}");
            assert!(text.contains("New rule."));
        }
        r.cli("doctor", false, 0);
    }
}

#[test]
fn handwritten_prose_survives_first_and_later_sync() {
    let r = Repo::init();
    let pre = "팀 합의: keep the owner's wording";
    r.put("AGENTS.md", pre);
    r.cli("sync", true, 0);
    let extra = "\n## Local appendix\nKeep me.\n";
    r.put("AGENTS.md", &format!("{}{extra}", r.get("AGENTS.md")));
    r.put(SOURCE, "# Team\n\n브라우저로 확인한다.\n");
    r.cli("doctor", false, 1);
    r.cli("sync", true, 0);
    let text = r.get("AGENTS.md");
    assert!(text.starts_with(pre));
    assert!(text.ends_with(extra));
    assert!(text.contains("브라우저"));
    r.cli("doctor", false, 0);
}

#[test]
fn existing_skill_prevents_writes_even_to_earlier_targets() {
    let r = Repo::init();
    r.put(CLAUDE, "# Maintained separately\n");
    r.cli("sync", true, 2);
    assert!(!r.exists("AGENTS.md"));
    assert_eq!(r.get(CLAUDE), "# Maintained separately\n");
}

#[test]
fn changed_managed_rules_are_never_clobbered() {
    let r = Repo::synced();
    let edited = r
        .get("CLAUDE.md")
        .replace("Keep behavior", "Keep public behavior");
    r.put("CLAUDE.md", &edited);
    r.put(SOURCE, "Different policy.\n");
    let codex = r.get("AGENTS.md");
    r.cli("sync", true, 2);
    assert_eq!(r.get("AGENTS.md"), codex);
    assert_eq!(r.get("CLAUDE.md"), edited);
}

#[test]
fn manually_edited_skills_conflict() {
    let r = Repo::synced();
    r.put(CODEX, &format!("{}Handwritten change.\n", r.get(CODEX)));
    r.cli("doctor", false, 2);
    r.cli("sync", true, 2);
    assert!(r.get(CODEX).ends_with("Handwritten change.\n"));
}

#[test]
fn edited_generated_skill_explains_a_recoverable_preview_for_each_agent() {
    let body = ".skillstencil/skills/ship-notes.md";
    for (edited_agent, other_agent) in [(".agents", ".claude"), (".claude", ".agents")] {
        let r = Repo::new();
        let dest = format!("{edited_agent}/skills/ship-notes/SKILL.md");
        let other = format!("{other_agent}/skills/ship-notes/SKILL.md");
        r.put(SOURCE, "Check the release.\n");
        r.put(LIST, "ship-notes\tWrite notes.\n");
        r.put(body, "List changes.\n");
        r.cli("sync", true, 0);
        let original = r.get(&other);
        let edited = original
            .replace("Write notes.", "Write release notes.")
            .replace("List changes.", "List tested changes.");
        r.put(&dest, &edited);

        // Updating the editable inputs alone does not resolve the edited generated copy.
        r.put(body, "List tested changes.\n");
        r.put(LIST, "ship-notes\tWrite release notes.\n");
        let from_parent = |command| {
            Command::new(env!("CARGO_BIN_EXE_skillstencil"))
                .current_dir(r.0.parent().unwrap())
                .args([command, "--root"])
                .arg(r.0.file_name().unwrap())
                .output()
                .unwrap()
        };
        for (command, apply) in [("doctor", false), ("sync", false), ("sync", true)] {
            let result = if command == "doctor" {
                // A --root path is relative to the original working directory.
                let result = from_parent(command);
                assert_eq!(result.status.code(), Some(2));
                result
            } else {
                r.cli(command, apply, 2)
            };
            let hint = String::from_utf8(result.stderr).unwrap();
            for part in [
                &dest,
                body,
                LIST,
                "backup",
                "outside",
                "skillstencil sync from the same directory as before",
                "Keep any --root argument",
            ] {
                assert!(hint.contains(part), "missing {part:?} in {hint:?}");
            }
            assert!(!hint.contains("List tested changes."));
            assert_eq!(r.get(&dest), edited);
            assert_eq!(r.get(&other), original);
        }

        // Follow the hint. Retain the handwritten file and preview before any write.
        let backup = "kept-skill.md";
        fs::rename(r.0.join(&dest), r.0.join(backup)).unwrap();
        r.cli("doctor", false, 1);
        let preview = from_parent("sync");
        assert!(
            preview.status.success(),
            "relative --root preview failed: {:?}",
            String::from_utf8_lossy(&preview.stderr)
        );
        assert!(!r.exists(&dest));
        assert_eq!(r.get(&other), original);
        assert_eq!(r.get(backup), edited);
        r.cli("sync", true, 0);
        r.cli("doctor", false, 0);
        let regenerated = r.get(&dest);
        assert!(regenerated.contains("description: 'Write release notes.'"));
        assert!(regenerated.contains("List tested changes."));
        assert_eq!(regenerated, r.get(&other));
        assert_eq!(r.get(backup), edited);
    }
}

#[test]
fn input_allowlist_ignores_unlisted_files_and_rejects_bad_ids() {
    let r = Repo::init();
    r.put(
        ".skillstencil/skills/not-enabled.md",
        "!\u{0060}not-a-command\u{0060}",
    );
    r.cli("sync", true, 0);
    assert!(!r.exists(".agents/skills/not-enabled"));
    for line in [
        "../elsewhere\tTest",
        "bad/id\tTest",
        "Bad\tTest",
        "bad--id\tTest",
        "con\tTest",
        "a\tone\na\ttwo",
        "a without tab",
        "a\tx\ty",
    ] {
        r.put(LIST, line);
        r.cli("sync", true, 2);
    }
}

#[test]
fn catalog_with_one_utf8_bom_keeps_its_bytes_and_renders_for_both_agents() {
    for eol in ["\n", "\r\n"] {
        for first in ["", "# team skills\n"] {
            let r = Repo::new();
            r.put(SOURCE, "Keep each rule short.\n");
            let catalog =
                format!("\u{feff}{first}review-patch\tReview a change.\n").replace('\n', eol);
            r.put(LIST, &catalog);
            let preview = r.cli("init", false, 0);
            assert!(String::from_utf8_lossy(&preview.stdout).contains(BASE));
            assert!(!r.exists(BASE));
            r.cli("init", true, 0);
            r.cli("doctor", false, 1);
            r.cli("sync", false, 0);
            assert!(!r.exists(CODEX) && !r.exists(CLAUDE));
            r.cli("sync", true, 0);
            r.cli("doctor", false, 0);
            assert_eq!(r.get(LIST), catalog);
            assert_eq!(r.get(CODEX), r.get(CLAUDE));
            assert!(r.get(CODEX).contains("description: 'Review a change.'"));
        }
    }
}

#[test]
fn a_second_bom_or_bom_in_a_later_skill_id_remains_invalid() {
    for catalog in [
        "\u{feff}\u{feff}review-patch\tReview a change.",
        "# team skills\n\u{feff}review-patch\tReview a change.",
    ] {
        let r = Repo::init();
        r.put(LIST, catalog);
        let err = r.cli("sync", true, 2);
        assert!(String::from_utf8_lossy(&err.stderr).contains("invalid ID"));
        assert_eq!(r.get(LIST), catalog);
        assert!(!r.exists("AGENTS.md") && !r.exists(CODEX));
    }
}

#[test]
fn body_and_metadata_are_plain_text_only() {
    let r = Repo::init();
    for raw in [
        "!\u{0060}example\u{0060}",
        "\u{0060}\u{0060}\u{0060}!\nexample\n\u{0060}\u{0060}\u{0060}",
        "---\nextra: value\n---",
        "<!-- skillstencil:test -->",
        "@localfile",
        "\u{001b}[31mred",
    ] {
        r.put(BASE, raw);
        r.cli("sync", true, 2);
    }
    assert!(!r.exists("AGENTS.md"));
    r.put(BASE, "Plain prose.");
    r.put(LIST, "review-patch\tLet's review: correctness # first");
    r.cli("sync", true, 0);
    assert!(r
        .get(CLAUDE)
        .contains("description: 'Let''s review: correctness # first'"));
}

#[test]
fn refuses_adopting_folder_with_supporting_files() {
    let r = Repo::init();
    r.put(
        ".claude/skills/review-patch/notes.txt",
        "An existing companion\n",
    );
    r.cli("sync", true, 2);
    assert!(!r.exists(CLAUDE));
    assert!(!r.exists("AGENTS.md"));
}

#[test]
fn dropped_skill_is_reported_but_not_deleted() {
    let r = Repo::synced();
    r.put(LIST, "# only project rules remain\n");
    r.cli("doctor", false, 2);
    r.cli("sync", true, 2);
    assert!(r.exists(CODEX) && r.exists(CLAUDE));
    fs::remove_file(r.0.join(CODEX)).unwrap();
    fs::remove_file(r.0.join(CLAUDE)).unwrap();
    r.cli("doctor", false, 1);
    r.cli("sync", true, 0);
    r.cli("doctor", false, 0);
}

#[test]
fn init_preserves_custom_sources() {
    let r = Repo::init();
    r.put(SOURCE, "# Existing rules\n");
    r.cli("init", true, 0);
    assert_eq!(r.get(SOURCE), "# Existing rules\n");
}

#[test]
fn manifest_missing_source_or_too_large_fails_at_preflight() {
    let r = Repo::init();
    r.put(LIST, "not-here\tMissing body.");
    r.cli("sync", true, 2);
    assert!(!r.exists("AGENTS.md"));
    r.put(LIST, "");
    r.put(SOURCE, &"x".repeat(16385));
    r.cli("sync", true, 2);
    assert!(!r.exists("CLAUDE.md"));
}

#[test]
fn example_emits_mobile_notes_for_both_tools() {
    let r = Repo::new();
    for name in ["rules.md", "skills.tsv", "skills/release-notes.md"] {
        let text = fs::read_to_string(
            PathBuf::from(env!("CARGO_MANIFEST_DIR"))
                .join("examples/mobile-release/.skillstencil")
                .join(name),
        )
        .unwrap();
        r.put(&format!(".skillstencil/{name}"), &text);
    }
    r.cli("sync", true, 0);
    r.cli("doctor", false, 0);
    let text = r.get(".claude/skills/release-notes/SKILL.md");
    assert!(text.contains("physical device"));
    assert_eq!(text, r.get(".agents/skills/release-notes/SKILL.md"));
}

#[cfg(unix)]
#[test]
fn refuses_symlinked_destination_and_source_even_when_dangling() {
    use std::os::unix::fs::symlink;
    let r = Repo::init();
    let other = Repo::new();
    symlink(&other.0, r.0.join(".claude")).unwrap();
    r.cli("sync", true, 2);
    assert!(!other.exists("skills"));
    fs::remove_file(r.0.join(".claude")).unwrap();
    fs::remove_file(r.0.join(BASE)).unwrap();
    symlink(other.0.join("missing.md"), r.0.join(BASE)).unwrap();
    r.cli("sync", true, 2);
    assert!(!r.exists("AGENTS.md"));
}

#[cfg(unix)]
#[test]
fn refuses_hardlinked_output_and_preserves_file_permissions_on_update() {
    use std::os::unix::fs::PermissionsExt;
    let r = Repo::synced();
    let a = r.0.join("AGENTS.md");
    let other = r.0.join("other.md");
    fs::hard_link(&a, &other).unwrap();
    r.cli("sync", true, 2);
    fs::remove_file(other).unwrap();
    fs::set_permissions(&a, fs::Permissions::from_mode(0o640)).unwrap();
    r.put(SOURCE, "# Revised\n");
    r.cli("sync", true, 0);
    assert_eq!(fs::metadata(a).unwrap().permissions().mode() & 0o777, 0o640);
}

#[test]
fn crlf_clone_stays_current_and_preserves_existing_crlf_notes() {
    let r = Repo::synced();
    for p in [
        "AGENTS.md",
        "CLAUDE.md",
        CODEX,
        CLAUDE,
        ".skillstencil/generated.tsv",
        SOURCE,
        LIST,
        BASE,
    ] {
        r.put(p, &r.get(p).replace('\n', "\r\n"));
    }
    r.put(
        "CLAUDE.md",
        &format!("Handwritten\r\n{}", r.get("CLAUDE.md")),
    );
    let before = r.get("CLAUDE.md");
    r.cli("doctor", false, 0);
    r.cli("sync", true, 0);
    assert_eq!(before, r.get("CLAUDE.md"));
    r.put(SOURCE, "# Changed\r\n");
    r.cli("sync", true, 0);
    let result = r.get("CLAUDE.md");
    assert!(result.starts_with("Handwritten\r\n"));
    assert!(!result.replace("\r\n", "").contains('\n'));
}

const CODEX_ONBOARD: &str = ".agents/skills/skillstencil-setup/SKILL.md";
const CODEX_POLICY: &str = ".agents/skills/skillstencil-setup/agents/openai.yaml";
const CLAUDE_ONBOARD: &str = ".claude/skills/skillstencil-setup/SKILL.md";

#[test]
fn connect_previews_the_three_paths_without_writing_any_files() {
    let r = Repo::new();
    let preview = String::from_utf8(r.cli("connect", false, 0).stdout).unwrap();
    assert!(preview.contains(CODEX_ONBOARD));
    assert!(preview.contains(CLAUDE_ONBOARD));
    assert!(preview.contains(CODEX_POLICY));
    assert!(preview.contains("+  allow_implicit_invocation: false"));
    assert!(preview.contains("+disable-model-invocation: true"));
    assert!(preview.contains("nothing written"));
    assert!(preview.contains(&format!("Project folder: {:?}", r.0)));
    assert_eq!(fs::read_dir(&r.0).unwrap().count(), 0);
}

#[test]
fn connect_registers_only_the_project_skill_and_works_twice() {
    let r = Repo::new();
    r.put("AGENTS.md", "My own Codex rules.\n");
    r.put("CLAUDE.md", "My own Claude Code rules.\n");
    let first = String::from_utf8(r.cli("connect", true, 0).stdout).unwrap();
    assert!(first.contains("Applied 3"));
    assert!(first.contains("$skillstencil-setup"));
    assert!(first.contains("/skillstencil-setup"));
    let content = r.get(CODEX_ONBOARD);
    let claude = r.get(CLAUDE_ONBOARD);
    assert_eq!(
        content,
        claude.replace("disable-model-invocation: true\n", "")
    );
    assert!(r
        .get(CODEX_POLICY)
        .contains("policy:\n  allow_implicit_invocation: false\n"));
    assert!(content.starts_with("---\nname: skillstencil-setup\ndescription:"));
    assert!(content.contains("ask about") || content.contains("ask what rule"));
    assert!(content.contains("Ask before saving the draft"));
    assert!(content.contains("Apply only after separate explicit approval"));
    assert!(!content.contains(concat!("!", "`")));
    assert!(!content.contains("allowed-tools:"));
    assert!(!content.contains("hooks:"));
    assert!(!r.exists(".skillstencil"));
    assert_eq!(r.get("AGENTS.md"), "My own Codex rules.\n");
    assert_eq!(r.get("CLAUDE.md"), "My own Claude Code rules.\n");
    let second = String::from_utf8(r.cli("connect", true, 0).stdout).unwrap();
    assert!(second.contains("Applied 0"));
}

#[test]
fn connect_preflights_both_agents_before_writing_the_first() {
    let r = Repo::new();
    r.put(CLAUDE_ONBOARD, "# A skill I already wrote\n");
    let err = String::from_utf8(r.cli("connect", true, 2).stderr).unwrap();
    assert!(err.contains(CLAUDE_ONBOARD));
    assert!(err.contains("leaves it untouched"));
    assert_eq!(r.get(CLAUDE_ONBOARD), "# A skill I already wrote\n");
    assert!(!r.exists(CODEX_ONBOARD));
}

#[test]
fn connect_does_not_adopt_a_skill_folder_with_sidecars() {
    let r = Repo::new();
    r.put(
        ".claude/skills/skillstencil-setup/existing.txt",
        "Leave this.\n",
    );
    r.cli("connect", true, 2);
    assert!(!r.exists(CODEX_ONBOARD));
    assert!(!r.exists(CLAUDE_ONBOARD));
}

#[cfg(unix)]
#[test]
fn connect_does_not_follow_symlinked_agent_directory() {
    use std::os::unix::fs::symlink;
    let r = Repo::new();
    let outside = Repo::new();
    symlink(&outside.0, r.0.join(".claude")).unwrap();
    let err = String::from_utf8(r.cli("connect", true, 2).stderr).unwrap();
    assert!(err.contains("symbolic links"));
    assert!(!r.exists(CODEX_ONBOARD));
    assert_eq!(fs::read_dir(&outside.0).unwrap().count(), 0);
}

#[test]
fn beginner_conversation_maps_to_a_rules_only_draft_and_review() {
    let r = Repo::new();
    r.cli("connect", true, 0);
    r.put("AGENTS.md", "# Handwritten\n\nKeep this.\n");
    // Simulate the two exact source edits proposed and approved in chat,
    // without making a model request during the test.
    r.put(SOURCE, "# Pull requests\n\nList tests that passed.\n");
    r.put(LIST, "# No reusable skills yet.\n");
    let preview = String::from_utf8(r.cli("sync", false, 0).stdout).unwrap();
    assert_eq!(preview.matches("+List tests that passed.").count(), 2);
    assert!(!r.exists("CLAUDE.md"));
    assert_eq!(r.get("AGENTS.md"), "# Handwritten\n\nKeep this.\n");
    r.cli("sync", true, 0);
    r.cli("doctor", false, 0);
    assert!(r.get("CLAUDE.md").contains("List tests that passed."));
    assert!(r
        .get("AGENTS.md")
        .starts_with("# Handwritten\n\nKeep this.\n"));
    assert!(r.exists(CODEX_ONBOARD) && r.exists(CLAUDE_ONBOARD));
}

#[test]
fn connect_rejects_unexpected_options_and_home_scope() {
    let r = Repo::new();
    let o = Command::new(env!("CARGO_BIN_EXE_skillstencil"))
        .current_dir(&r.0)
        .args(["connect", "--apply", "--global"])
        .output()
        .unwrap();
    assert_eq!(o.status.code(), Some(2));
    assert!(!r.exists(CODEX_ONBOARD));
    let o = Command::new(env!("CARGO_BIN_EXE_skillstencil"))
        .current_dir(&r.0)
        .env("HOME", &r.0)
        .env("USERPROFILE", &r.0)
        .args(["connect", "--apply"])
        .output()
        .unwrap();
    assert_eq!(o.status.code(), Some(2));
    assert!(!r.exists(CODEX_ONBOARD));
}

#[test]
fn partial_install_with_different_policy_never_publishes_the_markdown() {
    let r = Repo::new();
    let enabled = "policy:\n  allow_implicit_invocation: true\n";
    r.put(CODEX_POLICY, enabled);
    let out = r.cli("connect", true, 2);
    assert!(String::from_utf8_lossy(&out.stderr).contains(CODEX_POLICY));
    assert_eq!(r.get(CODEX_POLICY), enabled);
    assert!(!r.exists(CODEX_ONBOARD));
    assert!(!r.exists(CLAUDE_ONBOARD));
}

#[cfg(unix)]
#[test]
fn connect_does_not_follow_symlinked_codex_metadata_directory() {
    use std::os::unix::fs::symlink;
    let r = Repo::new();
    let outside = Repo::new();
    let path = r.0.join(CODEX_POLICY).parent().unwrap().to_path_buf();
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    symlink(&outside.0, &path).unwrap();
    let err = String::from_utf8(r.cli("connect", true, 2).stderr).unwrap();
    assert!(err.contains("symbolic links"));
    assert!(!r.exists(CODEX_ONBOARD));
    assert!(!r.exists(CLAUDE_ONBOARD));
    assert_eq!(fs::read_dir(&outside.0).unwrap().count(), 0);
}

#[test]
fn unexpected_codex_metadata_sidecar_preflights_before_any_writes() {
    let r = Repo::new();
    r.put(
        ".agents/skills/skillstencil-setup/agents/local.yaml",
        "Keep it.",
    );
    r.cli("connect", true, 2);
    assert!(!r.exists(CODEX_POLICY));
    assert!(!r.exists(CODEX_ONBOARD));
    assert!(!r.exists(CLAUDE_ONBOARD));
}

#[cfg(unix)]
#[test]
fn connect_rejects_root_alias_even_if_only_ancestor_is_linked() {
    use std::os::unix::fs::symlink;
    let r = Repo::new();
    let outside = Repo::new();
    fs::create_dir(outside.0.join("project")).unwrap();
    symlink(&outside.0, r.0.join("alias")).unwrap();
    let out = Command::new(env!("CARGO_BIN_EXE_skillstencil"))
        .args(["connect", "--apply", "--root"])
        .arg(r.0.join("alias/project"))
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(2));
    assert!(String::from_utf8_lossy(&out.stderr).contains("is linked"));
    assert!(!outside.exists("project/.agents"));
}

#[test]
fn connect_rejects_parent_traversal_in_project_selection() {
    let r = Repo::new();
    fs::create_dir(r.0.join("another")).unwrap();
    // Build literal OS arguments. PathBuf::join can normalize a Windows
    // verbatim base and erase the traversal before the CLI receives it.
    let sep = std::path::MAIN_SEPARATOR;
    let relative = std::ffi::OsString::from(format!("another{sep}.."));
    let mut absolute = r.0.as_os_str().to_owned();
    absolute.push(format!("{sep}another{sep}.."));
    for raw in [relative, absolute] {
        assert!(std::path::Path::new(&raw)
            .components()
            .any(|part| part == std::path::Component::ParentDir));
        let out = Command::new(env!("CARGO_BIN_EXE_skillstencil"))
            .current_dir(&r.0)
            .args(["connect", "--apply", "--root"])
            .arg(raw)
            .output()
            .unwrap();
        assert_eq!(out.status.code(), Some(2));
        assert!(String::from_utf8_lossy(&out.stderr).contains("without .."));
        assert!(!r.exists(CODEX_ONBOARD));
        assert!(!r.exists(CODEX_POLICY));
        assert!(!r.exists(CLAUDE_ONBOARD));
    }
}

#[cfg(windows)]
#[test]
fn connect_rejects_mixed_separators_in_a_verbatim_root() {
    let r = Repo::new();
    let mut ambiguous = r.0.as_os_str().to_owned();
    ambiguous.push("/another/..");
    let out = Command::new(env!("CARGO_BIN_EXE_skillstencil"))
        .args(["connect", "--apply", "--root"])
        .arg(ambiguous)
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(2));
    assert!(String::from_utf8_lossy(&out.stderr).contains("backslashes only"));
    assert!(!r.exists(CODEX_ONBOARD));
    assert!(!r.exists(CODEX_POLICY));
    assert!(!r.exists(CLAUDE_ONBOARD));
}

#[test]
fn connect_preserves_legitimate_crlf_install_and_refuses_missing_manual_policy() {
    let r = Repo::new();
    r.cli("connect", true, 0);
    for path in [CODEX_POLICY, CODEX_ONBOARD, CLAUDE_ONBOARD] {
        r.put(path, &r.get(path).replace('\n', "\r\n"));
    }
    let safe = r.get(CLAUDE_ONBOARD);
    let output = r.cli("connect", true, 0);
    assert!(String::from_utf8_lossy(&output.stdout).contains("Applied 0"));
    assert_eq!(r.get(CLAUDE_ONBOARD), safe);
    let missing = safe.replace("disable-model-invocation: true\r\n", "");
    r.put(CLAUDE_ONBOARD, &missing);
    let output = r.cli("connect", true, 2);
    assert!(String::from_utf8_lossy(&output.stderr).contains(CLAUDE_ONBOARD));
    assert_eq!(r.get(CLAUDE_ONBOARD), missing);
}

const LEGACY_CLAUDE_ONBOARD: &str = ".claude/commands/skillstencil-setup.md";

#[test]
fn connect_never_masks_an_existing_claude_project_command() {
    let r = Repo::new();
    // A legacy command need not be readable or parseable; its presence is enough.
    let old = [0xff, 0x00, 0x7f];
    let file = r.0.join(LEGACY_CLAUDE_ONBOARD);
    fs::create_dir_all(file.parent().unwrap()).unwrap();
    fs::write(&file, old).unwrap();
    for apply in [false, true] {
        let out = r.cli("connect", apply, 2);
        let err = String::from_utf8_lossy(&out.stderr);
        assert!(err.contains(LEGACY_CLAUDE_ONBOARD));
        assert!(err.contains("same-named project command"));
        assert_eq!(fs::read(&file).unwrap(), old);
        assert!(!r.exists(CODEX_POLICY));
        assert!(!r.exists(CODEX_ONBOARD));
        assert!(!r.exists(CLAUDE_ONBOARD));
    }
}

#[cfg(unix)]
#[test]
fn connect_fails_closed_for_symlinked_legacy_command_and_ancestor() {
    use std::os::unix::fs::symlink;
    let outside = Repo::new();
    for linked_parent in [false, true] {
        let r = Repo::new();
        let path = r.0.join(LEGACY_CLAUDE_ONBOARD);
        if linked_parent {
            fs::create_dir_all(path.parent().unwrap().parent().unwrap()).unwrap();
            symlink(&outside.0, path.parent().unwrap()).unwrap();
        } else {
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            symlink(outside.0.join("missing.md"), &path).unwrap();
        }
        for apply in [false, true] {
            let o = r.cli("connect", apply, 2);
            assert!(String::from_utf8_lossy(&o.stderr).contains("symbolic links"));
            assert!(!r.exists(CODEX_POLICY));
            assert!(!r.exists(CODEX_ONBOARD));
            assert!(!r.exists(CLAUDE_ONBOARD));
        }
    }
    assert_eq!(fs::read_dir(&outside.0).unwrap().count(), 0);
}

#[test]
fn no_args_without_a_terminal_still_prints_help_and_writes_nothing() {
    let repo = Repo::new();
    let result = Command::new(env!("CARGO_BIN_EXE_skillstencil"))
        .current_dir(&repo.0)
        .output()
        .unwrap();
    assert!(result.status.success());
    assert!(String::from_utf8(result.stdout)
        .unwrap()
        .contains("Usage: skillstencil"));
    assert_eq!(fs::read_dir(&repo.0).unwrap().count(), 0);
}

#[test]
fn init_guides_the_first_sync_without_reporting_agent_files_current() {
    let r = Repo::new();
    let init = |apply| String::from_utf8(r.cli("init", apply, 0).stdout).unwrap();

    let preview = init(false);
    assert!(preview.contains("nothing written"));
    assert!(!preview.contains("Next:"));
    assert!(!r.exists(".skillstencil"));

    let applied = init(true);
    let present = init(false);
    assert!(present.contains("No starter files to create."));
    assert!(!present.contains("Up to date."));
    for output in [applied, present, init(true)] {
        assert!(output.contains("editable .skillstencil/ sources only"));
        let next = output.lines().last().unwrap();
        assert!(next.contains("skillstencil sync"), "{next}");
        assert!(next.contains("AGENTS.md and CLAUDE.md"), "{next}");
        assert!(
            next.contains("--root") && next.contains("omit --apply"),
            "{next}"
        );
    }
    assert!(!r.exists("AGENTS.md") && !r.exists("CLAUDE.md"));
    assert!(!r.exists(".skillstencil/generated.tsv"));
    let sync = String::from_utf8(r.cli("sync", false, 0).stdout).unwrap();
    assert!(sync.contains("AGENTS.md") && sync.contains("CLAUDE.md"));
    assert!(sync.contains("nothing written"));
    assert!(!r.exists("AGENTS.md") && !r.exists("CLAUDE.md"));
}

#[test]
fn init_status_stays_neutral_if_agent_files_exist_but_are_outdated() {
    let r = Repo::synced();
    let old = r.get("AGENTS.md");
    r.put(SOURCE, "변경된 규칙을 검토합니다.\n");
    let output = String::from_utf8(r.cli("init", false, 0).stdout).unwrap();
    assert!(output.contains("No starter files to create.") && !output.contains("Up to date."));
    assert!(output.contains("skillstencil sync"));
    assert_eq!(r.get("AGENTS.md"), old);
    assert_eq!(r.get("CLAUDE.md"), old);
    r.cli("doctor", false, 1);
}

#[cfg(unix)]
#[test]
fn sync_never_traverses_linked_claude_legacy_commands() {
    use std::os::unix::fs::symlink;
    const LEGACY: &str = ".claude/commands/review-patch.md";
    let outside = Repo::new();
    outside.put("other.md", "Do not touch.\n");
    for linked_parent in [false, true] {
        let r = Repo::init();
        let path = r.0.join(LEGACY);
        let link = if linked_parent {
            fs::create_dir_all(path.parent().unwrap().parent().unwrap()).unwrap();
            let parent = path.parent().unwrap();
            symlink(&outside.0, parent).unwrap();
            parent.to_path_buf()
        } else {
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            symlink(outside.0.join("missing.md"), &path).unwrap();
            path.clone()
        };
        for apply in [false, true] {
            let out = r.cli("sync", apply, 2);
            let err = String::from_utf8_lossy(&out.stderr);
            assert!(err.contains(LEGACY) && err.contains("symbolic links"));
            assert!(fs::symlink_metadata(&link)
                .unwrap()
                .file_type()
                .is_symlink());
            for file in [
                "AGENTS.md",
                "CLAUDE.md",
                CODEX,
                CLAUDE,
                ".skillstencil/generated.tsv",
            ] {
                assert!(!r.exists(file), "unexpected output: {file}");
            }
        }
    }
    assert_eq!(outside.get("other.md"), "Do not touch.\n");
    assert_eq!(fs::read_dir(&outside.0).unwrap().count(), 1);
}
