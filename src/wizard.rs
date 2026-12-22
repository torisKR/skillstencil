//! The no-argument terminal path: collect one rule, show the actual patch, confirm once.
use crate::{diff, doctor, fs_guard, onboarding, profile, render, Target};
use std::{
    io::{BufRead, Read, Write},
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

// A copied unordered checklist item already has a marker. Remove only that
// marker and one separator; keep checkboxes, punctuation and further indentation.
fn rule_body(entered: &str) -> &str {
    let Some(body) = entered
        .strip_prefix(['-', '*', '+'])
        .and_then(|rest| rest.strip_prefix([' ', '\t']))
    else {
        return entered;
    };
    // A spaced thematic break such as "* * *" is not a copied list item.
    if thematic_break(entered, entered.as_bytes()[0]) {
        entered
    } else {
        body
    }
}

fn thematic_break(text: &str, marker: u8) -> bool {
    matches!(marker, b'-' | b'*')
        && text
            .bytes()
            .all(|b| b == marker || matches!(b, b' ' | b'\t'))
        && text.bytes().filter(|&b| b == marker).count() >= 3
}

// Recognize ordinary top-level fenced examples without rewriting their contents.
// CommonMark: https://spec.commonmark.org/0.31.2/#fenced-code-blocks
fn fence(text: &str) -> Option<(u8, usize, &str)> {
    let marker = *text.as_bytes().first()?;
    if !matches!(marker, b'`' | b'~') {
        return None;
    }
    let len = text.bytes().take_while(|&b| b == marker).count();
    (len >= 3).then_some((marker, len, &text[len..]))
}

fn after_padding(col: usize, padding: &str) -> usize {
    padding.bytes().fold(col, |col, b| match b {
        b'\t' => col + 4 - col % 4,
        _ => col + 1,
    })
}

// Only shallow list items can make a 0–3-space fence non-root. Track
// the content column for those, rather than trying to parse nested Markdown.
fn shallow_list_column(text: &str, indent: usize) -> Option<usize> {
    let marker_width = match text.as_bytes() {
        [ch @ (b'-' | b'+' | b'*'), ..] if !thematic_break(text, *ch) => 1,
        [digit, b'.' | b')', ..] if digit.is_ascii_digit() => 2,
        _ => return None,
    };
    let tail = &text[marker_width..];
    let content = tail.trim_start_matches([' ', '\t']);
    if !tail.is_empty() && tail.len() == content.len() {
        return None;
    }
    let marker_end = indent + marker_width;
    let col = after_padding(marker_end, &tail[..tail.len() - content.len()]);
    let col = if content.is_empty() || col - marker_end > 4 {
        marker_end + 1
    } else {
        col
    };
    (col <= 3).then_some(col)
}

fn has_rule(source: &str, exact: &str, body: &str) -> Result<bool, String> {
    let mut open = None;
    let mut comment_line = None;
    let mut list_col = None;
    // A single leading UTF-8 BOM is an encoding signature, not Markdown content.
    // Ignore it while scanning; build() still uses the untouched source for writes.
    let markdown = source.strip_prefix('\u{feff}').unwrap_or(source);
    for (index, line) in markdown.lines().enumerate() {
        let text = line.trim_start_matches([' ', '\t']);
        let indent = after_padding(0, &line[..line.len() - text.len()]);
        let delimiter = if indent <= 3 { fence(text) } else { None };
        if let Some((marker, min)) = open {
            if delimiter.is_some_and(|(ch, len, tail)| {
                ch == marker && len >= min && tail.trim_matches([' ', '\t']).is_empty()
            }) {
                open = None;
            }
            continue; // Literal code, not a saved rule.
        }
        if comment_line.is_some() {
            if line.contains("-->") {
                comment_line = None;
            }
            continue;
        }
        if text.is_empty() || indent > 3 || list_col.is_some_and(|col| indent >= col) {
            continue;
        }
        list_col = shallow_list_column(text, indent);
        if text.starts_with("<!--") {
            comment_line = (!text.contains("-->")).then_some(index + 1);
            continue;
        }
        if let Some((ch, len, tail)) = delimiter {
            if ch == b'~' || !tail.contains('`') {
                open = Some((ch, len));
                continue;
            }
        }
        // Exact legacy spelling or the normalized spelling. Never normalize
        // existing text: nested rules can be intentional.
        if line
            .strip_prefix("- ")
            .is_some_and(|s| s == exact || s == body)
        {
            return Ok(true);
        }
    }
    if open.is_some() {
        return Err(format!(
            "{}: close the Markdown code fence before adding a rule. Nothing written.",
            profile::RULES
        ));
    }
    if let Some(line) = comment_line {
        return Err(format!(
            "{}:{line}: close the HTML comment with --> before adding a rule. Nothing written.",
            profile::RULES
        ));
    }
    Ok(false)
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
    let show_notes = |out: &mut _| doctor::codex_notes(root, &plan, out).map_err(|e| e.to_string());
    if changes.is_empty() {
        show_notes(&mut out)?;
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
    for t in &changes {
        show(
            &mut out,
            format_args!(
                "{}  {}\n",
                if t.old.is_none() { "create" } else { "update" },
                t.path
            ),
        )?;
        diff(&mut out, t.old.as_deref().unwrap_or(""), &t.new).map_err(|e| e.to_string())?;
    }
    if changes
        .iter()
        .any(|t| t.path == profile::RULES && t.old.is_none())
    {
        show(
            &mut out,
            format_args!(
                "\nYour shared rule: {rules} (source) -> AGENTS.md (Codex) and CLAUDE.md (Claude Code).\n\
                 The two .tsv files track skills; no skills are installed by this first step.\n",
                rules = profile::RULES
            ),
        )?;
    }
    show_notes(&mut out)?;
    show(
        &mut out,
        format_args!(
            "\nType e to edit the rule, or press Enter to cancel.\nApply these changes to this project? [y/N] "
        ),
    )?;
    let choice = answer(&mut input)?.unwrap_or_default();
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
            "Applied {} file change(s). Shared rules are saved in AGENTS.md and CLAUDE.md.\n\
             To add another rule, reopen the wizard in this project folder.\n",
            changes.len()
        ),
    )?;
    Ok(Review::Finished)
}

#[cfg(test)]
mod tests {
    use super::{answer, has_rule, rule_body};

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
    fn only_an_unclosed_top_level_comment_blocks_appending() {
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
            "- A parent list item\n  <!-- nested note",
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
