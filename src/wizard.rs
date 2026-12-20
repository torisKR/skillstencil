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

fn build(root: &Path, rule: &str) -> Result<Vec<Target>, String> {
    onboarding::check_root(root)?;
    let old_rules = fs_guard::read(root, profile::RULES)?;
    let old_catalog = fs_guard::read(root, profile::MANIFEST)?;
    if old_rules.is_none() && rule.is_empty() {
        return Err("no shared rules yet; enter a rule to start".into());
    }
    if (old_rules.is_none() || old_catalog.is_none())
        && (old_rules.is_some() || old_catalog.is_some() || profile::has_managed_profile(root)?)
    {
        return Err("incomplete profile; restore the original .skillstencil sources from version control or a backup before continuing".into());
    }
    if let Some(old) = &old_rules {
        profile::validate_source(profile::RULES, &old.replace("\r\n", "\n"))?;
    }
    let mut new_rules = old_rules
        .clone()
        .unwrap_or_else(|| "# Project rules\n".into());
    if !rule.is_empty() {
        render::validate_prose(rule)?;
        let line = format!("- {rule}");
        if !new_rules.lines().any(|s| s == line) {
            let nl = if new_rules.contains("\r\n") && !new_rules.replace("\r\n", "").contains('\n')
            {
                "\r\n"
            } else {
                "\n"
            };
            if !new_rules.ends_with('\n') {
                new_rules.push_str(nl);
            }
            new_rules.push_str(&line);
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
    let existing = fs_guard::read(root, profile::RULES)?.is_some();
    show(
        &mut out,
        format_args!(
            "SkillStencil · Shared rules for Codex and Claude Code\nProject: {root:?}\n\n"
        ),
    )?;
    show(&mut out, format_args!("Rules are saved as project files. Do not paste credentials.\nWhat should both agents do? Example: List the tests you ran.\nRule (one line; Enter to {}): ", if existing { "keep current rules" } else { "cancel" }))?;
    let rule = answer(&mut input)?;
    if rule.is_none() || (!existing && rule.as_deref() == Some("")) {
        show(&mut out, format_args!("Cancelled. Nothing written.\n"))?;
        return Ok(0);
    }
    let rule = rule.unwrap();
    let plan = build(root, &rule)?;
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
        return Ok(0);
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
    if !existing {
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
        format_args!("\nApply these changes to this project? [y/N] "),
    )?;
    let yes = answer(&mut input)?
        .is_some_and(|s| s.eq_ignore_ascii_case("y") || s.eq_ignore_ascii_case("yes"));
    if !yes {
        show(&mut out, format_args!("Cancelled. Nothing written.\n"))?;
        return Ok(0);
    }
    // Recheck all inputs, sidecars and destinations, not just the next file to write.
    if build(root, &rule)? != plan {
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
    Ok(0)
}

#[cfg(test)]
mod tests {
    use super::answer;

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
