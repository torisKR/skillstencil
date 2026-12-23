//! The no-argument terminal path: collect one rule, show the actual patch, confirm once.
use crate::{
    diff, doctor, fs_guard,
    markdown::{has_rule, rule_body},
    onboarding, profile, render, Target,
};
use std::{
    io::{self, BufRead, Read, Write},
    path::Path,
};

const EMPTY_CATALOG: &str = "# id<TAB>description; only explicitly listed skills are rendered.\n";

// Require a complete line. EOF (even after a partial "yes") is not consent.
fn answer(input: &mut impl BufRead) -> Result<Option<String>, String> {
    const MAX: u64 = 16 * 1024 + 2;
    let mut text = String::new();
    let len = input
        .take(MAX + 1)
        .read_line(&mut text)
        .map_err(|e| e.to_string())?;
    if len as u64 > MAX {
        return Err("entry is too long; nothing written".into());
    }
    if !text.ends_with('\n') {
        return Ok(None);
    }
    text.pop();
    if text.ends_with('\r') {
        text.pop();
    }
    if !fs_guard::supported_text(&text) || text.contains('\r') {
        return Err("use plain text without terminal controls; nothing written".into());
    }
    Ok(Some(text.trim().to_owned()))
}

fn build(root: &Path, rule: &str) -> Result<Vec<Target>, String> {
    onboarding::check_root(root)?;
    let (old_rules, old_catalog) = profile::read_sources(root)?.unzip();
    if old_rules.is_none() && rule.is_empty() {
        return Err("no shared rules yet; enter a rule to start".into());
    }
    if let Some(old) = &old_rules {
        profile::validate_source(profile::RULES, &old.replace("\r\n", "\n"))?;
    }
    let mut new_rules = old_rules
        .clone()
        .unwrap_or_else(|| "# Project rules\n".into());
    if !rule.is_empty() {
        render::validate_prose(rule)?;
        let body = rule_body(rule);
        if !has_rule(&new_rules, rule, body)? {
            if body != rule {
                render::validate_prose(body)?;
            }
            let nl = if new_rules.contains("\r\n") && !new_rules.replace("\r\n", "").contains('\n')
            {
                "\r\n"
            } else {
                "\n"
            };
            if !new_rules.ends_with('\n') {
                new_rules.push_str(nl);
            }
            new_rules.push_str("- ");
            new_rules.push_str(body);
            new_rules.push_str(nl);
        }
    }
    let catalog = old_catalog.as_deref().unwrap_or(EMPTY_CATALOG).to_string();
    let outputs = profile::sync_sources(
        root,
        &new_rules.replace("\r\n", "\n"),
        &catalog.replace("\r\n", "\n"),
    )?;
    let mut plan = vec![
        Target {
            path: profile::RULES.into(),
            old: old_rules,
            new: new_rules,
        },
        Target {
            path: profile::MANIFEST.into(),
            old: old_catalog,
            new: catalog,
        },
    ];
    plan.extend(outputs);
    Ok(plan)
}

fn show(out: &mut impl Write, args: std::fmt::Arguments<'_>) -> Result<(), String> {
    out.write_fmt(args)
        .and_then(|()| out.flush())
        .map_err(|e| e.to_string())
}

pub fn run(root: &Path, mut input: impl BufRead, mut out: impl Write) -> Result<u8, String> {
    show(
        &mut out,
        format_args!(
            "SkillStencil · Shared rules for Codex and Claude Code\nProject: {root:?}\n\n"
        ),
    )?;
    let existing = profile::read_sources(root)?.is_some();
    show(&mut out, format_args!("Rules are saved as project files. Do not paste credentials.\nWhat should both agents do? Example: List the tests you ran.\nRule (one line; Enter to {}): ", if existing { "keep current rules" } else { "cancel" }))?;
    let mut draft = answer(&mut input)?.filter(|s| existing || !s.is_empty());
    while let Some(rule) = draft {
        match review_rule(root, &rule, &mut input, &mut out)? {
            Review::Finished => return Ok(0),
            Review::Edit => {
                show(
                    &mut out,
                    format_args!("Draft discarded. Nothing written.\nReplacement rule (one line; Enter to cancel): "),
                )?;
                // A blank replacement cancels, even if the project has pending sync changes.
                draft = answer(&mut input)?.filter(|s| !s.is_empty());
            }
        }
    }
    show(&mut out, format_args!("Cancelled. Nothing written.\n"))?;
    Ok(0)
}

enum Review {
    Finished,
    Edit,
}

// Both the first preview and the file viewer must show the same frozen plan.
fn show_change(out: &mut impl Write, t: &Target) -> Result<(), String> {
    show(
        out,
        format_args!(
            "{}  {}\n",
            if t.old.is_none() { "create" } else { "update" },
            t.path
        ),
    )?;
    diff(out, t.old.as_deref().unwrap_or(""), &t.new).map_err(|e| e.to_string())
}

// All paths in a frozen plan use ASCII and forward slashes, even on Windows.
// A filter is only a display aid; the file numbers remain those of the plan.
fn list_files(
    out: &mut impl Write,
    changes: &[&Target],
    filter: Option<&str>,
) -> Result<(), String> {
    let needle = filter.map(|s| s.replace('\\', "/").to_ascii_lowercase());
    if needle.is_some() {
        show(out, format_args!("\nMatching paths (same numbers):\n"))?;
    } else {
        show(out, format_args!("\nRead-only file review:\n"))?;
    }
    let mut found = false;
    for (index, t) in changes.iter().enumerate() {
        if needle
            .as_ref()
            .is_some_and(|s| !t.path.to_ascii_lowercase().contains(s))
        {
            continue;
        }
        found = true;
        writeln!(out, "{}. {}", index + 1, t.path).map_err(|e| e.to_string())?;
    }
    if !found && needle.is_some() {
        show(
            out,
            format_args!("No matching paths.\nTry f TEXT or l for all.\n"),
        )?;
    }
    Ok(())
}

const LARGE_FILE_COUNT: usize = 16;
const LARGE_DIFF_BYTES: usize = 16 * 1024;

// Count the exact bytes of the per-file preview without storing or printing
// its contents. Stop once the threshold is exceeded.
#[derive(Default)]
struct PreviewBytes(usize);

impl Write for PreviewBytes {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        self.0 = self.0.saturating_add(bytes.len());
        Ok(bytes.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

fn large_preview(changes: &[&Target]) -> Result<bool, String> {
    if changes.len() > LARGE_FILE_COUNT {
        return Ok(true);
    }
    let mut size = PreviewBytes::default();
    for t in changes {
        show_change(&mut size, t)?;
        if size.0 > LARGE_DIFF_BYTES {
            return Ok(true);
        }
    }
    Ok(false)
}

enum SummaryChoice {
    Reveal,
    Edit,
    Cancel,
}

// There is deliberately no write action here. A large summary is not the
// actual patch, even when the user has inspected selected files.
fn summary_choice(
    changes: &[&Target],
    input: &mut impl BufRead,
    out: &mut impl Write,
) -> Result<SummaryChoice, String> {
    loop {
        show(
            out,
            format_args!(
                "\nAll diffs: type a, then Enter.\nView files: type v, then Enter.\nNew draft: type e, then Enter.\nCancel: press Enter alone.\nReview first [a/v/e/N]: "
            ),
        )?;
        let choice = answer(input)?.unwrap_or_default().to_ascii_lowercase();
        match choice.as_str() {
            "a" | "all" | "show all" => return Ok(SummaryChoice::Reveal),
            "e" | "edit" => return Ok(SummaryChoice::Edit),
            "v" | "view" => {
                if !view_files(changes, input, out)? {
                    return Ok(SummaryChoice::Cancel);
                }
            }
            "y" | "yes" => show(out, format_args!("Show all diffs with a first.\n"))?,
            _ => return Ok(SummaryChoice::Cancel),
        }
    }
}

// Return true for Back, false for cancellation (including EOF).
fn view_files(
    changes: &[&Target],
    input: &mut impl BufRead,
    out: &mut impl Write,
) -> Result<bool, String> {
    list_files(out, changes, None)?;
    loop {
        show(
            out,
            format_args!("f TEXT: find; l: list; n: cancel\nFile number (Enter: back): "),
        )?;
        let Some(entry) = answer(input)? else {
            return Ok(false);
        };
        if entry.is_empty() {
            return Ok(true);
        }
        if entry.eq_ignore_ascii_case("n") || entry.eq_ignore_ascii_case("no") {
            return Ok(false);
        }
        if entry.eq_ignore_ascii_case("l") || entry.eq_ignore_ascii_case("list") {
            list_files(out, changes, None)?;
            continue;
        }
        let mut words = entry.splitn(2, char::is_whitespace);
        if words
            .next()
            .is_some_and(|word| word.eq_ignore_ascii_case("f") || word.eq_ignore_ascii_case("find"))
        {
            let filter = words.next().unwrap_or_default().trim();
            if filter.is_empty() {
                show(out, format_args!("Enter f TEXT to find a path.\n"))?;
            } else {
                list_files(out, changes, Some(filter))?;
            }
            continue;
        }
        let selected = entry
            .parse::<usize>()
            .ok()
            .and_then(|n| n.checked_sub(1))
            .and_then(|i| changes.get(i));
        if let Some(t) = selected {
            show_change(out, t)?;
        } else {
            show(out, format_args!("Choose a listed file number.\n"))?;
        }
    }
}

fn write_choice(
    changes: &[&Target],
    input: &mut impl BufRead,
    out: &mut impl Write,
) -> Result<Option<String>, String> {
    let count = changes.len();
    let files = if count == 1 { "file" } else { "files" };
    loop {
        show(
            out,
            format_args!(
                "\nView files: type v, then Enter.\nNew draft: type e, then Enter.\nWrite: type y, then Enter.\nCancel: press Enter alone.\nWrite {count} {files}? [y/N] "
            ),
        )?;
        let choice = answer(input)?;
        if !choice
            .as_deref()
            .is_some_and(|s| s.eq_ignore_ascii_case("v") || s.eq_ignore_ascii_case("view"))
        {
            return Ok(choice);
        }
        if !view_files(changes, input, out)? {
            return Ok(None);
        }
    }
}

fn review_notes(
    root: &Path,
    plan: &[Target],
    changes: &[&Target],
    out: &mut impl Write,
) -> Result<(), String> {
    if changes
        .iter()
        .any(|t| t.path == profile::RULES && t.old.is_none())
    {
        show(
            out,
            format_args!(
                "\nEdit: {rules}\n\
                 For Codex: AGENTS.md\n\
                 For Claude Code: CLAUDE.md\n\
                 Two .tsv files list skills.\n\
                 This step installs no skills.\n",
                rules = profile::RULES
            ),
        )?;
    }
    doctor::codex_notes(root, plan, out).map_err(|e| e.to_string())
}

fn review_rule(
    root: &Path,
    rule: &str,
    mut input: impl BufRead,
    mut out: impl Write,
) -> Result<Review, String> {
    let plan = build(root, rule)?;
    let changes: Vec<_> = plan
        .iter()
        .filter(|t| t.old.as_ref() != Some(&t.new))
        .collect();
    // Visibility notes are advisory, including when the files already match.
    if changes.is_empty() {
        review_notes(root, &plan, &changes, &mut out)?;
        show(
            &mut out,
            format_args!("Already up to date. Nothing written.\n"),
        )?;
        return Ok(Review::Finished);
    }
    show(
        &mut out,
        format_args!(
            "\nPreview: {} file change(s). Nothing written.\n",
            changes.len()
        ),
    )?;
    if large_preview(&changes)? {
        let creates = changes.iter().filter(|t| t.old.is_none()).count();
        let updates = changes.len() - creates;
        show(
            &mut out,
            format_args!("Large preview: summary only.\nCreate: {creates}  Update: {updates}\n"),
        )?;
        review_notes(root, &plan, &changes, &mut out)?;
        match summary_choice(&changes, &mut input, &mut out)? {
            SummaryChoice::Edit => return Ok(Review::Edit),
            SummaryChoice::Cancel => {
                show(&mut out, format_args!("Cancelled. Nothing written.\n"))?;
                return Ok(Review::Finished);
            }
            SummaryChoice::Reveal => show(
                &mut out,
                format_args!(
                    "\nFull preview: {} file change(s). Nothing written.\n",
                    changes.len()
                ),
            )?,
        }
    }
    for t in &changes {
        show_change(&mut out, t)?;
    }
    review_notes(root, &plan, &changes, &mut out)?;
    let choice = write_choice(&changes, &mut input, &mut out)?.unwrap_or_default();
    if choice.eq_ignore_ascii_case("e") || choice.eq_ignore_ascii_case("edit") {
        return Ok(Review::Edit);
    }
    if !choice.eq_ignore_ascii_case("y") && !choice.eq_ignore_ascii_case("yes") {
        show(&mut out, format_args!("Cancelled. Nothing written.\n"))?;
        return Ok(Review::Finished);
    }
    // Recheck all inputs, sidecars and destinations, not just the next file to write.
    if build(root, rule)? != plan {
        return Err(
            "project changed since preview; run skillstencil again. Nothing written".into(),
        );
    }
    for t in &changes {
        fs_guard::write(root, &t.path, t.old.as_deref(), &t.new)?;
    }
    show(
        &mut out,
        format_args!(
            "Applied {} file change(s). Shared rules are synced to the managed sections of AGENTS.md and CLAUDE.md.\n\
             To add another rule, reopen the wizard in this project folder.\n\
             To change a saved rule, edit {rules}. Reopen the wizard here and press Enter at the rule prompt to preview.\n",
            changes.len(),
            rules = profile::RULES
        ),
    )?;
    Ok(Review::Finished)
}

#[cfg(test)]
mod tests {
    use super::{answer, has_rule, large_preview, rule_body, show_change, LARGE_DIFF_BYTES};
    use crate::Target;

    #[test]
    fn large_preview_limits_are_inclusive_and_measure_actual_diff_bytes() {
        let mut target = Target {
            path: "AGENTS.md".into(),
            old: None,
            new: "x\n".into(),
        };
        assert!(!large_preview(&[&target; 16]).unwrap());
        assert!(large_preview(&[&target; 17]).unwrap());

        let mut rendered = Vec::new();
        show_change(&mut rendered, &target).unwrap();
        let overhead = rendered.len() - 1;
        target.new = format!("{}\n", "x".repeat(LARGE_DIFF_BYTES - overhead));
        rendered.clear();
        show_change(&mut rendered, &target).unwrap();
        assert_eq!(rendered.len(), LARGE_DIFF_BYTES);
        assert!(!large_preview(&[&target]).unwrap());
        target.new.insert(0, 'x');
        assert!(large_preview(&[&target]).unwrap());

        // Count the diff, not the size of an unchanged handwritten prefix.
        let prefix = "old note\n".repeat(4096);
        target.old = Some(format!("{prefix}old rule\n"));
        target.new = format!("{prefix}new rule\n");
        assert!(!large_preview(&[&target]).unwrap());
    }

    #[test]
    fn only_a_single_separated_unordered_marker_is_presentation() {
        for (input, expected) in [
            ("- [x] Done.", "[x] Done."),
            ("* **Run** tests.", "**Run** tests."),
            ("+\tRun tests.", "Run tests."),
            ("-     keep indentation", "    keep indentation"),
            ("- - nested item", "- nested item"),
            ("--locked", "--locked"),
            ("*emphasized*", "*emphasized*"),
            ("+1 hour", "+1 hour"),
            ("1. First step", "1. First step"),
            ("* * *", "* * *"),
            ("- \t- -", "- \t- -"),
            ("* **", "* **"),
            ("+ + +", "+ +"),
        ] {
            assert_eq!(rule_body(input), expected);
        }
    }

    #[test]
    fn root_comments_distinguish_raw_blocks_from_literal_examples() {
        let rule = "Test the map.";
        for note in [
            "<!-- closed here -->",
            "\u{feff}<!-- closed here -->",
            "# Notes\n\u{feff}<!-- not a leading encoding signature",
            "<!-- notes\n- Test the map.\n-->",
            "```md\n<!-- literal example\n```",
            "   ~~~~\n<!-- literal example\n   ~~~~",
            "    <!-- indented code",
            r"\<!-- escaped marker",
        ] {
            assert_eq!(has_rule(note, rule, rule), Ok(false), "{note:?}");
        }
        assert!(has_rule("\u{feff}<!-- unfinished", rule, rule)
            .unwrap_err()
            .starts_with(".skillstencil/rules.md:1:"));
        let already_saved = "- Test the map.\n<!-- unfinished note below";
        assert_eq!(has_rule(already_saved, rule, rule), Ok(true));
        for indent in 0..=3 {
            let draft = format!(
                "# Notes\r\n<!-- done -->\r\n\r\n{}<!-- draft\r\n- Test the map.",
                " ".repeat(indent)
            );
            let error = has_rule(&draft, rule, rule).unwrap_err();
            assert!(error.starts_with(".skillstencil/rules.md:4:"));
            assert!(error.contains("close the HTML comment with -->"));
        }
    }

    #[test]
    fn terminal_raw_child_of_plain_unordered_item_blocks_append() {
        let rule = "Test the map.";
        for marker in ['-', '+', '*'] {
            for indent in 2..=5 {
                let draft = format!(
                    "{marker} Existing task.\n{}<!-- note\n \t\n",
                    " ".repeat(indent)
                );
                let error = has_rule(&draft, rule, rule).unwrap_err();
                assert!(
                    error.starts_with(".skillstencil/rules.md:2: close the nested HTML comment"),
                    "{draft:?}: {error}"
                );
                let prefixed = has_rule(&format!("\u{feff}{draft}"), rule, rule);
                if indent <= 3 {
                    assert!(prefixed
                        .unwrap_err()
                        .starts_with(".skillstencil/rules.md:2:"));
                } else {
                    assert_eq!(prefixed, Ok(false), "{draft:?} with a leading BOM");
                }
            }
        }

        let already_saved = "- Test the map.\n# Notes\n- Existing task.\n  <!-- note";
        assert_eq!(has_rule(already_saved, rule, rule), Ok(true));
        let root_fence = "```md\n- Not a list.\n  <!-- literal";
        let error = has_rule(root_fence, rule, rule).unwrap_err();
        assert!(error.contains("close the Markdown code fence"), "{error}");
    }

    #[test]
    fn terminal_raw_child_after_blank_lines_reports_the_opening_line() {
        let rule = "Test the map.";
        for (marker, col) in [("-", 2), ("+", 2), ("*", 2), ("1.", 3), ("123)", 5)] {
            for (nl, gap, offset) in [("\n", "", 2), ("\r\n", " \t\r\n", 3)] {
                for prefix in ["", "\u{feff}"] {
                    for indent in 2..=col + 4 {
                        let source = format!(
                            "{prefix}{marker} Existing task.{nl}{nl}{gap}{}<!-- note{nl}",
                            " ".repeat(indent)
                        );
                        let result = has_rule(&source, rule, rule);
                        let raw =
                            indent <= 3 || (prefix.is_empty() && (col..=col + 3).contains(&indent));
                        assert_eq!(result.is_err(), raw, "{source:?}: {result:?}");
                        if raw {
                            let line = offset + 1;
                            assert!(result.unwrap_err().starts_with(&format!(
                                ".skillstencil/rules.md:{line}: close the nested HTML comment"
                            )));
                        }
                    }
                }
            }
        }
    }

    #[test]
    fn terminal_ordered_child_respects_heading_and_paragraph_boundaries() {
        let rule = "Test the map.";
        for (prefix, marker, hidden) in [
            ("# Notes\n", "1.", true),
            ("# Notes\n", "2.", true),
            ("# Notes\n", "123)", true),
            ("Paragraph.\n", "1.", true),
            ("Paragraph.\n", "01.", true),
            ("Paragraph.\n", "2.", false),
            ("Paragraph.\n", "123)", false),
            ("Paragraph.\n2. Not a list.\n", "3.", false),
            (
                "\u{feff}# Not a heading in generated section.\n",
                "2.",
                false,
            ),
            (
                "\u{feff}# Not a heading in generated section.\n",
                "1.",
                true,
            ),
            ("\u{feff}# Initial prose.\n# Actual heading.\n", "2.", true),
        ] {
            for nl in ["\n", "\r\n"] {
                let source = format!(
                    "{prefix}{marker} Existing task.\n\n{}<!-- note\n",
                    " ".repeat(marker.len() + 2)
                )
                .replace('\n', nl);
                let actual = has_rule(&source, rule, rule);
                assert_eq!(actual.is_err(), hidden, "{source:?}: {actual:?}");
                if hidden {
                    let line = prefix.lines().count() + 3;
                    assert!(actual.unwrap_err().starts_with(&format!(
                        ".skillstencil/rules.md:{line}: close the nested HTML comment"
                    )));
                }
            }
        }
    }

    #[test]
    fn non_interrupting_ordered_marker_can_still_precede_a_root_comment() {
        let rule = "Test the map.";
        for prefix in [
            "Paragraph.\n",
            "Paragraph.\n2. Still prose.\n",
            "\u{feff}# Not a heading in generated section.\n",
        ] {
            for indent in 2..=5 {
                let source = format!(
                    "{prefix}2. Not a list.\n\n{}<!-- note\n",
                    " ".repeat(indent)
                );
                let result = has_rule(&source, rule, rule);
                assert_eq!(result.is_err(), indent <= 3, "{source:?}: {result:?}");
            }
        }
    }

    #[test]
    fn terminal_raw_child_of_ordered_item_preserves_indentation_gaps() {
        let rule = "Test the map.";
        for (marker, col) in [("1.", 3), ("23)", 4), ("987654321.", 11)] {
            for indent in 2..=15 {
                let item = format!("{marker} Existing task.\n{}<!-- note", " ".repeat(indent));
                for prefix in ["", "# Notes\n\n", "4. Earlier item.\n\n"] {
                    let result = has_rule(&format!("{prefix}{item}"), rule, rule);
                    assert_eq!(
                        result.is_err(),
                        indent <= 3 || (col..=col + 3).contains(&indent),
                        "{prefix:?}{item:?}: {result:?}"
                    );
                }
                let bom = has_rule(&format!("\u{feff}{item}"), rule, rule);
                assert_eq!(bom.is_err(), indent <= 3, "{item:?} with BOM: {bom:?}");
            }
        }
        for allowed in [
            "Standalone paragraph.\n2. Not a list.\n    <!-- literal",
            "1234567890. Not a list.\n           <!-- literal",
            "1. Existing task.\n    <!-- closed -->",
            "```md\n1. Not a list.\n    <!-- literal\n```",
        ] {
            assert_eq!(has_rule(allowed, rule, rule), Ok(false), "{allowed:?}");
        }
    }

    #[test]
    fn answer_requires_a_complete_line() {
        for partial in ["", "yes", "y\r"] {
            assert_eq!(answer(&mut partial.as_bytes()).unwrap(), None);
        }
        assert_eq!(
            answer(&mut " yes\r\n".as_bytes()).unwrap().as_deref(),
            Some("yes")
        );
    }

    #[test]
    fn a_standalone_item_uses_marker_tab_stops_and_ignores_only_presentation() {
        let rule = "Test the map.";
        for saved in [
            "*   Test the map.  ",
            "+\t Test the map.",
            " -\t\tTest the map.",
            "   *\tTest the map.",
        ] {
            // In the third spelling the second tab advances beyond four columns.
            let expected = !saved.starts_with(" -\t\t");
            assert_eq!(
                super::has_rule(saved, rule, rule),
                Ok(expected),
                "{saved:?}"
            );
        }
        for saved in [
            "+     Test the map.",
            "    * Test the map.",
            "*Test the map.",
            "- Parent\ncontinued here\n  + Test the map.",
            "* + Test the map.",
            "* Test the map.\n  only on the simulator.",
            "* Test the map.\nunless offline.",
            "+ Test the map.\n\n  except on the simulator.",
            "~~~\n* Test the map.\n~~~",
            "<!-- example\n* Test the map.\n-->",
            "<PrE>\n* Test the map.\n</pRe>",
            "<div>\n* Test the map.\n</div>\n\n",
            "<![CDATA[\n* Test the map.\n]]>",
        ] {
            assert_eq!(
                super::has_rule(saved, "+ Test the map.", rule),
                Ok(false),
                "{saved:?}"
            );
        }
        for saved in [
            "* Test the map.\n2. Another item.",
            "   + Test the map.\n# Next section",
            "<span>Intro</span>\n* Test the map.",
            "Follow the checklist.\n<br>\n* Test the map.",
            "Follow the checklist.\n<span>\n* Test the map.",
            "- Parent\n___\n  * Test the map.",
            "- Parent\n\noutside a list\n  + Test the map.",
        ] {
            assert_eq!(super::has_rule(saved, rule, rule), Ok(true), "{saved:?}");
        }
        assert!(super::has_rule("<pre>\n* Test the map.", rule, rule).is_err());
        assert!(super::has_rule(
            "An ordinary paragraph.\n\n<br>\n* Test the map.",
            rule,
            rule
        )
        .is_err());
        assert!(super::has_rule("\u{feff}<!-- unfinished\n+ Test the map.", rule, rule).is_err());
        assert_eq!(super::has_rule("* * *", "* *", "*"), Ok(false));
    }

    #[test]
    fn rejects_oversized_and_non_plain_text_entries_before_trimming() {
        for invalid in [
            "a".repeat(20_000),
            "\x1b[1mY".into(),
            "\u{202e}yes".into(),
            "A\rB".into(),
        ] {
            assert!(answer(&mut format!("{invalid}\n").as_bytes()).is_err());
        }
    }
}
