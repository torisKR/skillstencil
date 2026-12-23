//! Black-box checks for new projects and recovery from missing editable sources.
use std::{
    collections::BTreeMap,
    fs,
    path::{Path, PathBuf},
    process::Command,
    sync::atomic::{AtomicUsize, Ordering},
};

const RULES: &str = ".skillstencil/rules.md";
const CATALOG: &str = ".skillstencil/skills.tsv";
const SKILL: &str = ".skillstencil/skills/review-patch.md";
const TREE: &[&str] = &["AGENTS.md", "CLAUDE.md"];
static ID: AtomicUsize = AtomicUsize::new(0);

struct Repo(PathBuf);

impl Repo {
    fn new() -> Self {
        let dir = std::env::temp_dir().canonicalize().unwrap().join(format!(
            "skillstencil-recovery-{}-{}",
            std::process::id(),
            ID.fetch_add(1, Ordering::Relaxed)
        ));
        fs::create_dir(&dir).unwrap();
        Self(dir)
    }
    fn run(&self, args: &[&str], code: i32) -> String {
        let out = Command::new(env!("CARGO_BIN_EXE_skillstencil"))
            .args(args)
            .arg("--root")
            .arg(&self.0)
            .output()
            .unwrap();
        assert_eq!(out.status.code(), Some(code), "{args:?}: {out:?}");
        String::from_utf8(if code == 2 { out.stderr } else { out.stdout }).unwrap()
    }
    fn managed() -> Self {
        let r = Self::new();
        r.run(&["init", "--apply"], 0);
        fs::write(r.0.join(RULES), "Keep the team's release rule.\n").unwrap();
        fs::write(r.0.join(SKILL), "Check this team's special case.\n").unwrap();
        r.run(&["sync", "--apply"], 0);
        r
    }
}
impl Drop for Repo {
    fn drop(&mut self) {
        fs::remove_dir_all(&self.0).unwrap();
    }
}

// Include directory creation and every byte, not just the missing path.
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
fn new_project_suggests_read_only_onboarding_without_adopting_handwritten_files() {
    let r = Repo::new();
    for name in TREE {
        fs::write(r.0.join(name), "Handwritten team rules.\r\n").unwrap();
    }
    let before = snapshot(&r.0);
    for cmd in ["doctor", "sync"] {
        let msg = r.run(&[cmd], 2);
        assert!(msg.contains("new project") && msg.contains("preview starter files"));
        assert!(!msg.contains("--apply"));
    }
    r.run(&["init"], 0);
    assert_eq!(snapshot(&r.0), before);
    r.run(&["init", "--apply"], 0);
    r.run(&["sync", "--apply"], 0);
    r.run(&["doctor"], 0);
    for name in TREE {
        assert!(fs::read(r.0.join(name))
            .unwrap()
            .starts_with(b"Handwritten team rules.\r\n"));
    }
}

#[test]
fn missing_primary_source_never_becomes_a_starter_in_a_synced_project() {
    for file in [RULES, CATALOG] {
        let r = Repo::managed();
        let original = fs::read(r.0.join(file)).unwrap();
        fs::remove_file(r.0.join(file)).unwrap();
        let before = snapshot(&r.0);
        for args in [
            &["doctor"][..],
            &["sync"],
            &["sync", "--apply"],
            &["init"],
            &["init", "--apply"],
        ] {
            let msg = r.run(args, 2);
            assert!(msg.contains(file) && msg.contains("Restore") && !msg.contains("--apply"));
            assert_eq!(snapshot(&r.0), before);
        }
        fs::write(r.0.join(file), original).unwrap();
        r.run(&["doctor"], 0);
    }
}

#[test]
fn checked_in_markers_without_sources_and_inventory_still_require_recovery() {
    let r = Repo::managed();
    fs::remove_dir_all(r.0.join(".skillstencil")).unwrap();
    fs::remove_file(r.0.join("AGENTS.md")).unwrap(); // Only Claude's rules remain.
    let before = snapshot(&r.0);
    for args in [&["doctor"][..], &["init", "--apply"]] {
        let msg = r.run(args, 2);
        assert!(msg.contains("Restore") && !msg.contains("new project"));
    }
    assert_eq!(snapshot(&r.0), before);
}

#[test]
fn missing_customized_sample_requires_recovery_even_with_only_inventory_or_only_copy() {
    for remaining in ["inventory", "copy"] {
        let r = Repo::managed();
        fs::remove_file(r.0.join(SKILL)).unwrap();
        if remaining == "inventory" {
            for dir in [".agents", ".claude"] {
                fs::remove_dir_all(r.0.join(dir)).unwrap();
            }
        } else {
            fs::remove_file(r.0.join(".skillstencil/generated.tsv")).unwrap();
            fs::remove_dir_all(r.0.join(".agents")).unwrap();
        }
        let before = snapshot(&r.0);
        let msg = r.run(&["init", "--apply"], 2);
        assert!(msg.contains(SKILL) && msg.contains("Restore"));
        assert_eq!(snapshot(&r.0), before);
    }
}

#[test]
fn missing_new_catalog_skill_names_the_exact_file_without_suggesting_starters() {
    let r = Repo::managed();
    fs::write(
        r.0.join(CATALOG),
        "review-patch\tReview a patch.\nmobile-qa\tReview mobile behavior.\n",
    )
    .unwrap();
    let before = snapshot(&r.0);
    let msg = r.run(&["sync", "--apply"], 2);
    assert!(msg.contains(".skillstencil/skills/mobile-qa.md") && msg.contains(CATALOG));
    assert!(msg.contains("new skill") && !msg.contains("init --apply"));
    assert_eq!(snapshot(&r.0), before);
}

#[test]
fn init_skips_the_sample_when_an_existing_catalog_omits_it() {
    let r = Repo::new();
    fs::create_dir_all(r.0.join(".skillstencil/skills")).unwrap();
    fs::write(r.0.join(RULES), "Use our release checklist.\n").unwrap();
    for catalog in [
        "# No skills enabled.\n",
        include_str!("../examples/mobile-release/.skillstencil/skills.tsv"),
        "# review-patch\ta comment\nreview-patch-extra\tReplaces review-patch\r\n",
    ] {
        fs::write(r.0.join(CATALOG), catalog).unwrap();
        let before = snapshot(&r.0);
        for args in [&["init"][..], &["init", "--apply"]] {
            let output = r.run(args, 0);
            assert!(!output.contains(SKILL), "{output}");
            assert_eq!(snapshot(&r.0), before);
        }
    }
}

#[test]
fn init_can_fill_an_unsynced_sample_listed_in_a_custom_catalog() {
    let r = Repo::new();
    fs::create_dir_all(r.0.join(".skillstencil")).unwrap();
    fs::write(r.0.join(RULES), "Use our checklist.\n").unwrap();
    let catalog = "release-notes\tDraft notes.\r\nreview-patch\tCheck our patch.\r\n";
    fs::write(r.0.join(CATALOG), catalog).unwrap();
    assert!(r.run(&["init"], 0).contains(SKILL));
    assert!(!r.0.join(SKILL).exists());
    r.run(&["init", "--apply"], 0);
    assert!(r.0.join(SKILL).is_file());
    assert_eq!(fs::read(r.0.join(CATALOG)).unwrap(), catalog.as_bytes());
}

#[test]
fn filling_a_never_synced_starter_preserves_the_existing_source() {
    let r = Repo::new();
    fs::create_dir(r.0.join(".skillstencil")).unwrap();
    fs::write(r.0.join(RULES), "Keep our own rule.\n").unwrap();
    r.run(&["init", "--apply"], 0);
    assert_eq!(fs::read(r.0.join(RULES)).unwrap(), b"Keep our own rule.\n");
    r.run(&["sync", "--apply"], 0);
    r.run(&["doctor"], 0);
}

#[test]
fn only_a_custom_emitted_skill_requires_recovery_with_bounded_final_line_endings() {
    let seed = Repo::new();
    fs::create_dir_all(seed.0.join(".skillstencil/skills")).unwrap();
    fs::write(seed.0.join(RULES), "Keep our own checklist.\n").unwrap();
    fs::write(seed.0.join(CATALOG), "mobile-qa\tReview a mobile change.\n").unwrap();
    fs::write(
        seed.0.join(".skillstencil/skills/mobile-qa.md"),
        "Test offline mode.\n",
    )
    .unwrap();
    seed.run(&["sync", "--apply"], 0);
    for adapter in [".agents", ".claude"] {
        for ending in [
            "lf",
            "crlf",
            "lf-no-final-newline",
            "crlf-no-final-newline",
            "lf-extra-blank",
            "crlf-extra-blank",
            "mixed-extra-blank",
            "lf-max-endings",
            "crlf-max-endings",
        ] {
            let r = Repo::new();
            let key = format!("{adapter}/skills/mobile-qa/SKILL.md");
            let body = fs::read_to_string(seed.0.join(&key)).unwrap();
            let target = r.0.join(key);
            fs::create_dir_all(target.parent().unwrap()).unwrap();
            fs::write(
                target,
                match ending {
                    "crlf" => body.replace('\n', "\r\n"),
                    "lf-no-final-newline" => body.strip_suffix('\n').unwrap().to_owned(),
                    "crlf-no-final-newline" => {
                        body.strip_suffix('\n').unwrap().replace('\n', "\r\n")
                    }
                    "lf-extra-blank" => format!("{body}\n"),
                    "crlf-extra-blank" => format!("{}\r\n", body.replace('\n', "\r\n")),
                    "mixed-extra-blank" => format!("{}\n", body.replace('\n', "\r\n")),
                    // The trailer scanner accepts at most eight complete
                    // line endings after the marker (seven extra blanks).
                    "lf-max-endings" => format!("{body}{}", "\n".repeat(7)),
                    "crlf-max-endings" => {
                        format!("{}{}", body.replace('\n', "\r\n"), "\r\n".repeat(7))
                    }
                    _ => body,
                },
            )
            .unwrap();
            let before = snapshot(&r.0);
            for cmd in [
                &["doctor"][..],
                &["init"],
                &["init", "--apply"],
                &["sync"],
                &["sync", "--apply"],
            ] {
                let msg = r.run(cmd, 2);
                assert!(msg.contains("Restore") && !msg.contains("new project"));
                assert_eq!(snapshot(&r.0), before);
            }
        }
    }
}

#[test]
fn unrelated_non_utf8_and_marker_examples_do_not_prevent_fresh_setup() {
    let r = Repo::new();
    let dir = r.0.join(".claude/skills/handwritten");
    fs::create_dir_all(&dir).unwrap();
    let skill = dir.join("SKILL.md");
    let data = b"\xff Handwritten example <!-- skillstencil:skill:v1 1234567890abcdef -->\r\n";
    let marker = b"<!-- skillstencil:skill:v1 1234567890abcdef -->";
    let mut examples = vec![
        data.to_vec(),
        data[..data.len() - 2].to_vec(),
        [data.as_slice(), b"\r\n"].concat(),
        [marker.as_slice(), b"\n\nUnrelated final line.\n"].concat(),
        [marker.as_slice(), b" \n"].concat(),
        [marker.as_slice(), b"\r"].concat(),
        b"Manually maintained skill, no managed trailer.\n\n".to_vec(),
    ];
    // At the largest supported suffix, the byte before the marker must
    // still be inspected: an inline example is not a managed trailer.
    let mut inline = vec![b'x'; 128];
    inline.extend_from_slice(marker);
    inline.extend(b"\r\n".repeat(8));
    examples.push(inline);
    // Beyond the explicit eight-ending bound, do not read a larger tail
    // or search arbitrarily through a manually maintained skill.
    for eol in [b"\n".as_slice(), b"\r\n".as_slice()] {
        let mut over_limit = marker.to_vec();
        over_limit.extend(eol.repeat(9));
        examples.push(over_limit);
    }
    for example in examples {
        fs::write(&skill, example).unwrap();
        let before = snapshot(&r.0);
        r.run(&["init"], 0);
        assert_eq!(snapshot(&r.0), before);
    }
    fs::write(&skill, data).unwrap();
    let before = snapshot(&r.0);
    r.run(&["init"], 0);
    assert_eq!(snapshot(&r.0), before);
    r.run(&["init", "--apply"], 0);
    r.run(&["sync", "--apply"], 0);
    r.run(&["doctor"], 0);
    assert_eq!(fs::read(skill).unwrap(), data);
}

#[test]
fn a_truncated_final_newline_keeps_the_existing_profile_and_recovery_paths() {
    for adapter in [".agents", ".claude"] {
        let r = Repo::managed();
        let target = r.0.join(format!("{adapter}/skills/review-patch/SKILL.md"));
        let bytes = fs::read(&target).unwrap();
        assert_eq!(bytes.last(), Some(&b'\n'));
        fs::write(&target, &bytes[..bytes.len() - 1]).unwrap();
        let before = snapshot(&r.0);
        for args in [&["doctor"][..], &["sync"], &["sync", "--apply"]] {
            let message = r.run(args, 2);
            assert!(message.contains("managed skill changed"));
            assert_eq!(snapshot(&r.0), before);
        }
        r.run(&["init", "--apply"], 0);
        assert_eq!(snapshot(&r.0), before);

        // Incomplete primary sources must still be recovered, even when
        // the altered skill is the only surviving generated artifact.
        fs::remove_file(r.0.join(RULES)).unwrap();
        fs::remove_file(r.0.join(".skillstencil/generated.tsv")).unwrap();
        for file in TREE {
            fs::remove_file(r.0.join(file)).unwrap();
        }
        fs::remove_dir_all(r.0.join(if adapter == ".agents" {
            ".claude"
        } else {
            ".agents"
        }))
        .unwrap();
        let before = snapshot(&r.0);
        for args in [&["doctor"][..], &["sync", "--apply"], &["init", "--apply"]] {
            let message = r.run(args, 2);
            assert!(message.contains(RULES) && message.contains("Restore"));
            assert_eq!(snapshot(&r.0), before);
        }
    }
}

#[test]
fn sync_never_masks_a_same_named_legacy_claude_command() {
    const LEGACY: &str = ".claude/commands/review-patch.md";
    const OTHER: &str = ".claude/commands/other.md";
    for already_synced in [false, true] {
        let r = if already_synced {
            Repo::managed()
        } else {
            let r = Repo::new();
            r.run(&["init", "--apply"], 0);
            for name in TREE {
                fs::write(r.0.join(name), "Handwritten team notes.\n").unwrap();
            }
            r
        };
        fs::write(r.0.join(RULES), "List the tests you ran.\n").unwrap();
        fs::create_dir_all(r.0.join(LEGACY).parent().unwrap()).unwrap();
        fs::write(r.0.join(LEGACY), [0xff, 0x00, 0x7f]).unwrap();
        fs::write(r.0.join(OTHER), "Unrelated command.\n").unwrap();
        let before = snapshot(&r.0);
        for args in [&["doctor"][..], &["sync"], &["sync", "--apply"]] {
            let msg = r.run(args, 2);
            assert!(msg.contains(LEGACY) && msg.contains("same-named project command"));
            assert_eq!(snapshot(&r.0), before);
        }
        fs::remove_file(r.0.join(LEGACY)).unwrap();
        r.run(&["sync", "--apply"], 0);
        r.run(&["doctor"], 0);
        assert_eq!(fs::read(r.0.join(OTHER)).unwrap(), b"Unrelated command.\n");
    }
}

#[test]
fn missing_inventory_cannot_hide_unlisted_managed_skills() {
    const INDEX: &str = ".skillstencil/generated.tsv";
    for remaining in ["both", ".agents", ".claude"] {
        let r = Repo::managed();
        let paths = [
            ".agents/skills/review-patch/SKILL.md",
            ".claude/skills/review-patch/SKILL.md",
        ];
        for path in paths {
            if remaining != "both" && !path.starts_with(remaining) {
                fs::remove_file(r.0.join(path)).unwrap();
            }
        }
        fs::write(r.0.join(CATALOG), "# No skills enabled.\n").unwrap();
        fs::remove_file(r.0.join(INDEX)).unwrap();
        let before = snapshot(&r.0);
        for args in [&["doctor"][..], &["sync"], &["sync", "--apply"]] {
            let msg = r.run(args, 2);
            assert!(msg.contains("skill removed from allowlist") && msg.contains("inventory"));
            assert!(paths.iter().any(|path| msg.contains(*path)));
            assert_eq!(snapshot(&r.0), before);
        }
        for path in paths {
            let target = r.0.join(path);
            if target.exists() {
                fs::remove_file(target).unwrap();
            }
        }
        r.run(&["sync", "--apply"], 0);
        r.run(&["doctor"], 0);
        assert_eq!(
            fs::read_to_string(r.0.join(INDEX)).unwrap().lines().count(),
            1
        );
    }
}

#[test]
fn missing_inventory_can_be_restored_when_all_managed_skills_are_listed() {
    const INDEX: &str = ".skillstencil/generated.tsv";
    let r = Repo::managed();
    let unrelated = r.0.join(".claude/skills/handwritten/SKILL.md");
    fs::create_dir_all(unrelated.parent().unwrap()).unwrap();
    fs::write(
        &unrelated,
        b"\xff Example <!-- skillstencil:skill:v1 1234567890abcdef -->\n",
    )
    .unwrap();
    let expected = snapshot(&r.0);
    fs::remove_file(r.0.join(INDEX)).unwrap();
    let missing = snapshot(&r.0);
    r.run(&["doctor"], 1);
    r.run(&["sync"], 0);
    assert_eq!(snapshot(&r.0), missing);
    r.run(&["sync", "--apply"], 0);
    r.run(&["doctor"], 0);
    assert_eq!(snapshot(&r.0), expected);
}

#[test]
fn stale_valid_inventory_cannot_hide_unlisted_managed_skills() {
    const INDEX: &str = ".skillstencil/generated.tsv";
    const COPIES: &[&str] = &[
        ".agents/skills/review-patch/SKILL.md",
        ".claude/skills/review-patch/SKILL.md",
    ];
    for catalog in ["# No skills enabled.\n", "keep-check\tCheck our release.\n"] {
        for remaining in ["both", ".agents", ".claude"] {
            let r = Repo::new();
            r.run(&["init", "--apply"], 0);
            if catalog.starts_with("keep-check") {
                fs::write(
                    r.0.join(".skillstencil/skills/keep-check.md"),
                    "Check our release.\n",
                )
                .unwrap();
            }
            fs::write(r.0.join(CATALOG), catalog).unwrap();
            r.run(&["sync", "--apply"], 0);
            let previous_index = fs::read(r.0.join(INDEX)).unwrap();

            // Generate a newer skill, then restore the older (valid) catalog
            // and inventory together. Their agreement is not evidence that
            // newer managed copies were removed from the checkout.
            fs::write(
                r.0.join(CATALOG),
                format!("{catalog}review-patch\tReview a patch.\n"),
            )
            .unwrap();
            r.run(&["sync", "--apply"], 0);
            fs::write(r.0.join(CATALOG), catalog).unwrap();
            fs::write(r.0.join(INDEX), &previous_index).unwrap();
            for path in COPIES {
                if remaining != "both" && !path.starts_with(remaining) {
                    fs::remove_file(r.0.join(path)).unwrap();
                }
            }
            let unrelated = r.0.join(".claude/skills/handwritten/SKILL.md");
            fs::create_dir_all(unrelated.parent().unwrap()).unwrap();
            fs::write(
                unrelated,
                b"\xff Example <!-- skillstencil:skill:v1 1234567890abcdef -->\n",
            )
            .unwrap();

            let before = snapshot(&r.0);
            for args in [&["doctor"][..], &["sync"], &["sync", "--apply"]] {
                let msg = r.run(args, 2);
                assert!(msg.contains("skill removed from allowlist"));
                assert!(msg.contains("not recorded in the generated inventory"));
                assert!(COPIES.iter().any(|path| msg.contains(*path)));
                assert_eq!(snapshot(&r.0), before);
            }

            // Explicitly removing the managed copies resolves the conflict;
            // the unlisted handmade skill and valid inventory stay intact.
            for path in COPIES {
                let target = r.0.join(path);
                if target.exists() {
                    fs::remove_file(target).unwrap();
                }
            }
            let recovered = snapshot(&r.0);
            r.run(&["doctor"], 0);
            r.run(&["sync", "--apply"], 0);
            assert_eq!(snapshot(&r.0), recovered);
        }
    }
}

#[test]
fn extra_final_blank_line_cannot_hide_unlisted_managed_skills() {
    const INDEX: &str = ".skillstencil/generated.tsv";
    const EMPTY_INDEX: &[u8] =
        b"# SkillStencil inventory v1; managed, one emitted name per line.\n";
    for adapter in [".agents", ".claude"] {
        for eol in ["\n", "\r\n"] {
            for index in ["missing", "stale", "old"] {
                let r = Repo::managed();
                let relative = format!("{adapter}/skills/review-patch/SKILL.md");
                let target = r.0.join(&relative);
                let mut body = fs::read_to_string(&target).unwrap().replace('\n', eol);
                body.push_str(eol);
                fs::write(&target, &body).unwrap();
                let other = if adapter == ".agents" {
                    ".claude"
                } else {
                    ".agents"
                };
                fs::remove_file(r.0.join(format!("{other}/skills/review-patch/SKILL.md"))).unwrap();
                fs::write(r.0.join(CATALOG), "# No skills enabled.\n").unwrap();
                fs::write(r.0.join(RULES), "Use our restored catalog.\n").unwrap();
                match index {
                    "missing" => fs::remove_file(r.0.join(INDEX)).unwrap(),
                    "stale" => fs::write(r.0.join(INDEX), EMPTY_INDEX).unwrap(),
                    _ => (), // The older direct inventory protection also remains.
                }
                let before = snapshot(&r.0);
                for args in [&["doctor"][..], &["sync"], &["sync", "--apply"]] {
                    let msg = r.run(args, 2);
                    assert!(msg.contains("skill removed from allowlist"), "{msg}");
                    assert!(msg.contains(&relative), "{msg}");
                    assert_eq!(snapshot(&r.0), before);
                }
                // Only the owner moves/removes an obsolete generated copy.
                fs::remove_file(target).unwrap();
                r.run(&["sync", "--apply"], 0);
                r.run(&["doctor"], 0);
                assert_eq!(fs::read(r.0.join(INDEX)).unwrap(), EMPTY_INDEX);
            }
        }
    }
}

#[test]
fn managed_copy_scan_limit_fails_closed_even_with_valid_inventory() {
    let r = Repo::new();
    r.run(&["init", "--apply"], 0);
    fs::write(r.0.join(CATALOG), "# No skills enabled.\n").unwrap();
    r.run(&["sync", "--apply"], 0);
    let skills = r.0.join(".agents/skills");
    fs::create_dir_all(&skills).unwrap();
    for i in 0..1024 {
        fs::create_dir(skills.join(format!("manual-{i}"))).unwrap();
    }
    let before = snapshot(&r.0);
    r.run(&["doctor"], 0);
    r.run(&["sync", "--apply"], 0);
    assert_eq!(snapshot(&r.0), before);
    fs::create_dir(skills.join("manual-extra")).unwrap();
    let before = snapshot(&r.0);
    for args in [&["doctor"][..], &["sync"], &["sync", "--apply"]] {
        let msg = r.run(args, 2);
        assert!(msg.contains("Too many project skill entries") && msg.contains("1,024"));
        assert_eq!(snapshot(&r.0), before);
    }
}

#[cfg(unix)]
#[test]
fn valid_inventory_scan_does_not_follow_unlisted_skill_links() {
    use std::os::unix::fs::{symlink, MetadataExt};

    let outside = Repo::managed();
    let actual = outside.0.join(".agents/skills/review-patch/SKILL.md");
    let original = fs::read(&actual).unwrap();
    let r = Repo::managed();
    let skills = r.0.join(".agents/skills");
    symlink(actual.parent().unwrap(), skills.join("linked-dir")).unwrap();

    for name in ["linked-file", "hardlinked-file"] {
        fs::create_dir(skills.join(name)).unwrap();
    }
    let linked = skills.join("linked-file/SKILL.md");
    let hardlinked = skills.join("hardlinked-file/SKILL.md");
    symlink(&actual, &linked).unwrap();
    fs::hard_link(&actual, &hardlinked).unwrap();

    for args in [&["doctor"][..], &["sync"], &["sync", "--apply"]] {
        r.run(args, 0);
        assert_eq!(fs::read(&actual).unwrap(), original);
        assert_eq!(fs::read_link(&linked).unwrap(), actual);
        assert!(fs::symlink_metadata(skills.join("linked-dir"))
            .unwrap()
            .file_type()
            .is_symlink());
        assert_eq!(
            fs::metadata(&hardlinked).unwrap().ino(),
            fs::metadata(&actual).unwrap().ino()
        );
    }
}

#[test]
fn malformed_inventory_cannot_authorize_recreating_missing_sample() {
    const INDEX: &str = ".skillstencil/generated.tsv";
    for (corruption, ending) in [
        ("space", "\n"),
        ("space", "\r\n"),
        ("case", "\n"),
        ("header", "\n"),
        ("bom", "\r\n"),
        ("duplicate", "\n"),
        ("blank", "\n"),
        ("too-many", "\n"),
    ] {
        let r = Repo::managed();
        let original = fs::read(r.0.join(SKILL)).unwrap();
        let inventory = fs::read_to_string(r.0.join(INDEX)).unwrap();
        fs::remove_file(r.0.join(SKILL)).unwrap();
        for dir in [".agents", ".claude"] {
            fs::remove_file(r.0.join(format!("{dir}/skills/review-patch/SKILL.md"))).unwrap();
        }
        let malformed = match corruption {
            "space" => inventory.replace("review-patch\n", "review-patch \n"),
            "case" => inventory.replace("review-patch\n", "Review-patch\n"),
            "header" => inventory.replace("inventory v1", "inventory v2"),
            "bom" => format!("\u{feff}{inventory}"),
            "duplicate" => format!("{inventory}review-patch\n"),
            "too-many" => (0..64).fold(inventory.clone(), |mut text, n| {
                text.push_str(&format!("skill-{n}\n"));
                text
            }),
            _ => format!("{inventory}\n"),
        };
        fs::write(r.0.join(INDEX), malformed.replace('\n', ending)).unwrap();
        let before = snapshot(&r.0);
        let expected = if matches!(corruption, "header" | "bom") {
            "unrecognized inventory"
        } else {
            "invalid generated inventory"
        };
        for args in [
            &["init"][..],
            &["init", "--apply"],
            &["doctor"],
            &["sync"],
            &["sync", "--apply"],
        ] {
            let msg = r.run(args, 2);
            assert!(msg.contains(expected), "{corruption}: {msg}");
            assert!(msg.contains(INDEX) && msg.contains("Restore"));
            assert_eq!(snapshot(&r.0), before);
        }
        assert!(!r.0.join(SKILL).exists());

        // Restoring only the inventory still requires the actual custom source.
        for ending in ["\n", "\r\n"] {
            let restored_inventory = inventory.replace('\n', ending);
            fs::write(r.0.join(INDEX), restored_inventory).unwrap();
            let before = snapshot(&r.0);
            for args in [&["init"][..], &["init", "--apply"]] {
                let msg = r.run(args, 2);
                assert!(msg.contains(SKILL) && msg.contains("Restore"));
                assert_eq!(snapshot(&r.0), before);
            }
        }
        fs::write(r.0.join(SKILL), original).unwrap();
        r.run(&["sync", "--apply"], 0);
        r.run(&["doctor"], 0);
    }
}

#[test]
fn valid_unrelated_inventory_allows_a_never_rendered_sample_to_be_initialized() {
    const INDEX: &str = ".skillstencil/generated.tsv";
    for ending in ["\n", "\r\n"] {
        let r = Repo::new();
        fs::create_dir_all(r.0.join(".skillstencil/skills")).unwrap();
        fs::write(r.0.join(RULES), "Keep our release checklist.\n").unwrap();
        let catalog = "keep-check\tCheck our release.\n";
        fs::write(r.0.join(CATALOG), catalog).unwrap();
        fs::write(
            r.0.join(".skillstencil/skills/keep-check.md"),
            "Check our release.\n",
        )
        .unwrap();
        r.run(&["sync", "--apply"], 0);
        let inventory = fs::read_to_string(r.0.join(INDEX))
            .unwrap()
            .replace('\n', ending);
        fs::write(r.0.join(INDEX), &inventory).unwrap();
        fs::write(
            r.0.join(CATALOG),
            format!("{catalog}review-patch\tReview a patch.\n"),
        )
        .unwrap();
        let before = snapshot(&r.0);
        assert!(r.run(&["init"], 0).contains(SKILL));
        assert_eq!(snapshot(&r.0), before);
        r.run(&["init", "--apply"], 0);
        assert!(r.0.join(SKILL).is_file());
        assert_eq!(fs::read(r.0.join(INDEX)).unwrap(), inventory.as_bytes());
        r.run(&["sync", "--apply"], 0);
        r.run(&["doctor"], 0);
    }
}

#[test]
fn init_does_not_read_inventory_for_a_sample_that_already_exists() {
    const INDEX: &str = ".skillstencil/generated.tsv";
    let r = Repo::managed();
    fs::write(r.0.join(INDEX), "Invalid inventory.\n").unwrap();
    let before = snapshot(&r.0);
    r.run(&["init"], 0);
    r.run(&["init", "--apply"], 0);
    assert_eq!(snapshot(&r.0), before);
    assert!(r.run(&["doctor"], 2).contains("unrecognized inventory"));
}
