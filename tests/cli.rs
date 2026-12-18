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
        let dir = std::env::temp_dir().join(format!(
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
    r.cli("doctor", false, 1);
    let o = r.cli("sync", false, 0);
    assert!(String::from_utf8_lossy(&o.stdout).contains("+# Working agreements"));
    assert!(!r.exists("AGENTS.md"));
    r.cli("doctor", true, 2);
    assert!(!r.exists(".agents"));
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
