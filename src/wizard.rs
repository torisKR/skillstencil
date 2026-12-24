//! The no-argument terminal path: collect rules, show the actual patch, confirm once.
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
const MAX_DRAFT_RULES: usize = 64;
const MAX_DRAFT_BYTES: usize = 16 * 1024;
const UNDO_MENU: &str = "Undo last draft: type u, Enter.\nRemove entry: u N; list: u ?.\n";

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

// Run both the first and every additional draft through exactly the same
// append/deduplication rules against the evolving canonical source.
fn append_rule(new_rules: &mut String, rule: &str) -> Result<(), String> {
    if !rule.is_empty() {
        render::validate_prose(rule)?;
        let body = rule_body(rule);
        if !has_rule(new_rules, rule, body)? {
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
    Ok(())
}

fn can_add(draft: &[String], additional: &str) -> bool {
    draft.len() < MAX_DRAFT_RULES
        && draft
            .iter()
            .map(String::len)
            .sum::<usize>()
            .saturating_add(additional.len())
            <= MAX_DRAFT_BYTES
}

fn build(root: &Path, draft: &[String]) -> Result<Vec<Target>, String> {
    onboarding::check_root(root)?;
    let (old_rules, old_catalog) = profile::read_sources(root)?.unzip();
    if old_rules.is_none() && draft.is_empty() {
        return Err("no shared rules yet; enter a rule to start".into());
    }
    if let Some(old) = &old_rules {
        profile::validate_source(profile::RULES, &old.replace("\r\n", "\n"))?;
    }
    let mut new_rules = old_rules
        .clone()
        .unwrap_or_else(|| "# Project rules\n".into());
    for rule in draft {
        append_rule(&mut new_rules, rule)?;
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
    let first = answer(&mut input)?.filter(|s| existing || !s.is_empty());
    let mut draft = first.map(|s| if s.is_empty() { Vec::new() } else { vec![s] });
    let mut pending_additional = false;
    while let Some(rules) = &mut draft {
        // Build each new review once. A valid source addition can still
        // exceed a destination's output limit or fail other plan checks.
        let plan = match build(root, rules) {
            Ok(plan) => plan,
            Err(error) if pending_additional => {
                rules.pop();
                // Keep the prior draft only if it still produces a valid
                // plan from the CURRENT project. Never reuse the old plan
                // or hide a changed project that also invalidates it.
                let prior = build(root, rules)?;
                show(
                    &mut out,
                    format_args!("Additional rule not added: {error}\nPrevious draft retained. Nothing written.\n"),
                )?;
                prior
            }
            Err(error) => return Err(error),
        };
        pending_additional = false;
        match review_rule(root, rules, plan, &mut input, &mut out)? {
            Review::Finished => return Ok(0),
            Review::Undo(index) => {
                // The review menus only expose undo for multiple accepted
                // entries. Rebuild from current project files on the next
                // loop, never reuse an earlier approved/disclosed plan.
                debug_assert!(rules.len() > 1 && index < rules.len());
                let last = index + 1 == rules.len();
                rules.remove(index);
                if last {
                    show(
                        &mut out,
                        format_args!("Last draft entry discarded. Nothing written.\n"),
                    )?;
                } else {
                    show(
                        &mut out,
                        format_args!("Draft entry {} discarded. Nothing written.\n", index + 1),
                    )?;
                }
            }
            Review::Edit => {
                let discarded = if rules.len() > 1 {
                    "Draft batch discarded."
                } else {
                    "Draft discarded."
                };
                show(
                    &mut out,
                    format_args!("{discarded} Nothing written.\nReplacement rule (one line; Enter to cancel): "),
                )?;
                // A replacement discards the entire draft, not just its
                // last item. Blank still cancels the whole pending sync.
                draft = answer(&mut input)?
                    .filter(|s| !s.is_empty())
                    .map(|s| vec![s]);
            }
            Review::More(mut proposed_source) => {
                show(
                    &mut out,
                    format_args!("Additional rule (one line; Enter to keep draft): "),
                )?;
                let Some(additional) = answer(&mut input)? else {
                    break;
                };
                if additional.is_empty() {
                    show(
                        &mut out,
                        format_args!("Draft unchanged. Nothing written.\n"),
                    )?;
                    continue;
                }
                // Consume a complete additional rule even at the limit;
                // it must never be mistaken for a write answer.
                if !can_add(rules, &additional) {
                    show(
                        &mut out,
                        format_args!("Draft limit reached (64 rules or 16 KiB of input). Review the current draft or replace it with e. Nothing written.\n"),
                    )?;
                    continue;
                }
                // Validate the additional item against the last proposed
                // source so a bad item does not discard a good draft.
                // The next preview still builds from current project files.
                if let Err(error) = append_rule(&mut proposed_source, &additional).and_then(|()| {
                    profile::validate_source(profile::RULES, &proposed_source.replace("\r\n", "\n"))
                }) {
                    show(
                        &mut out,
                        format_args!("Additional rule not added: {error}\nPrevious draft retained. Nothing written.\n"),
                    )?;
                    continue;
                }
                rules.push(additional);
                pending_additional = true;
            }
        }
    }
    show(&mut out, format_args!("Cancelled. Nothing written.\n"))?;
    Ok(0)
}

enum Review {
    Finished,
    Edit,
    More(String),
    Undo(usize),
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

const PAGE_LINES: usize = 12;
const PAGE_BYTES: usize = 2048;
const PAGE_CAPTURE_BYTES: usize = 8 * 1024 * 1024;
const PAGE_COUNT: usize = 8192;

// Paging is optional. Capture the same frozen per-file diff as the full
// preview once; never buffer an arbitrarily large plan just to paginate it.
#[derive(Default)]
struct PageCapture {
    bytes: Vec<u8>,
    unavailable: bool,
}

impl Write for PageCapture {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        let length = self.bytes.len().saturating_add(bytes.len());
        if length > PAGE_CAPTURE_BYTES {
            self.unavailable = true;
            return Err(io::Error::other("paged preview byte limit"));
        }
        if length > self.bytes.capacity() {
            let capacity = length
                .max(self.bytes.capacity().saturating_mul(2))
                .max(PAGE_BYTES)
                .min(PAGE_CAPTURE_BYTES);
            if self
                .bytes
                .try_reserve_exact(capacity - self.bytes.len())
                .is_err()
            {
                self.unavailable = true;
                return Err(io::Error::other("paged preview allocation unavailable"));
            }
        }
        self.bytes.extend_from_slice(bytes);
        Ok(bytes.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

// Logical rows and bytes, not terminal display columns. Bound a very long
// line too, but never split a UTF-8 character. Store only page end offsets;
// back/next can reuse the same exact bytes without regenerating any diff.
fn page_ends(text: &str) -> Option<Vec<usize>> {
    let mut ends = Vec::new();
    ends.try_reserve_exact(PAGE_COUNT).ok()?;
    let mut start = 0;
    while start < text.len() {
        if ends.len() == PAGE_COUNT {
            return None;
        }
        let mut end = (start + PAGE_BYTES).min(text.len());
        while !text.is_char_boundary(end) {
            end -= 1;
        }
        if let Some((offset, _)) = text.as_bytes()[start..end]
            .iter()
            .enumerate()
            .filter(|(_, byte)| **byte == b'\n')
            .nth(PAGE_LINES - 1)
        {
            end = start + offset + 1;
        }
        ends.push(end);
        start = end;
    }
    Some(ends)
}

fn capture_pages(changes: &[&Target]) -> Result<Option<(String, Vec<usize>)>, String> {
    let mut capture = PageCapture::default();
    for t in changes {
        if let Err(error) = show_change(&mut capture, t) {
            if capture.unavailable {
                return Ok(None);
            }
            return Err(error);
        }
    }
    let text = String::from_utf8(capture.bytes).map_err(|e| e.to_string())?;
    Ok(page_ends(&text).map(|ends| (text, ends)))
}

enum SummaryChoice {
    Reveal,
    ReviewedPages,
    More,
    Undo(usize),
    Edit,
    Cancel,
}

enum PageResult {
    Unavailable,
    ReturnToMenu,
    Complete(SummaryChoice),
}

// The ordinary full preview remains available if the optional pager could
// not buffer/index this preview. Returning to the summary discards the
// paging position; no partial page counts as review or write consent.
fn paged_preview(
    changes: &[&Target],
    input: &mut impl BufRead,
    out: &mut impl Write,
) -> Result<PageResult, String> {
    let Some((text, ends)) = capture_pages(changes)? else {
        return Ok(PageResult::Unavailable);
    };
    let mut page = 0;
    // Enter is the only way to advance beyond the contiguous range of
    // pages already emitted. A jump can revisit but never skip disclosure.
    let mut last_seen = 0;
    loop {
        let start = if page == 0 { 0 } else { ends[page - 1] };
        let end = ends[page];
        let payload = &text[start..end];
        let continued_from = if start > 0 && text.as_bytes()[start - 1] != b'\n' {
            ", continued from previous page"
        } else {
            ""
        };
        let continues_to = if end < text.len() && !payload.ends_with('\n') {
            ", continues on next page"
        } else {
            ""
        };
        show(
            out,
            format_args!(
                "\nPage {}/{} ({} bytes{continued_from}{continues_to}):\n",
                page + 1,
                ends.len(),
                payload.len(),
            ),
        )?;
        out.write_all(payload.as_bytes())
            .map_err(|e| e.to_string())?;
        if !payload.ends_with('\n') {
            // Visual separator only, not part of the diff page payload.
            out.write_all(b"\n").map_err(|e| e.to_string())?;
        }
        out.flush().map_err(|e| e.to_string())?;
        last_seen = last_seen.max(page + 1);
        let last = page + 1 == ends.len();
        let next = if last { "finish" } else { "next" };
        loop {
            show(
                out,
                format_args!(
                    "\nPage review [Enter: {next}, b: back, g N: seen, a: all, r: review menu, e: edit, q: cancel]: "
                ),
            )?;
            let Some(choice) = answer(input)? else {
                return Ok(PageResult::Complete(SummaryChoice::Cancel));
            };
            let choice = choice.to_ascii_lowercase();
            let mut words = choice.split_whitespace();
            if matches!(words.next(), Some("g" | "go")) {
                let requested = words
                    .next()
                    .filter(|s| s.bytes().all(|b| b.is_ascii_digit()))
                    .and_then(|s| s.parse::<usize>().ok())
                    .filter(|&n| (1..=last_seen).contains(&n));
                if let Some(number) = requested.filter(|_| words.next().is_none()) {
                    page = number - 1;
                    break;
                }
                show(
                    out,
                    format_args!("Choose a seen page with g 1 through g {last_seen}.\n"),
                )?;
                continue;
            }
            match choice.as_str() {
                "" => {
                    if last {
                        // The contiguous disclosed range includes every page.
                        // Enter is only a review action, not write consent.
                        debug_assert_eq!(last_seen, ends.len());
                        return Ok(PageResult::Complete(SummaryChoice::ReviewedPages));
                    }
                    page += 1;
                    break;
                }
                "b" | "back" if page > 0 => {
                    page -= 1;
                    break;
                }
                "b" | "back" => show(out, format_args!("Already at the first page.\n"))?,
                "a" | "all" | "show all" => return Ok(PageResult::Complete(SummaryChoice::Reveal)),
                "r" | "review" | "menu" => return Ok(PageResult::ReturnToMenu),
                "e" | "edit" => return Ok(PageResult::Complete(SummaryChoice::Edit)),
                "q" | "quit" | "n" | "no" | "cancel" => {
                    return Ok(PageResult::Complete(SummaryChoice::Cancel));
                }
                "y" | "yes" => show(
                    out,
                    format_args!("Finish paging with Enter, or show all diffs with a first.\n"),
                )?,
                _ => show(out, format_args!("Use Enter, b, g N, a, r, e or q.\n"))?,
            }
        }
    }
}

enum UndoAction {
    NotUndo,
    Handled,
    Remove(usize),
}

// Only review menus interpret u/undo. Draft input remains literal text, and
// the raw draft numbering is independent of the changed-file numbering.
fn review_undo(choice: &str, draft: &[String], out: &mut impl Write) -> Result<UndoAction, String> {
    let mut words = choice.splitn(2, char::is_whitespace);
    let command = words.next().unwrap_or_default();
    if !(command.eq_ignore_ascii_case("u") || command.eq_ignore_ascii_case("undo")) {
        return Ok(UndoAction::NotUndo);
    }
    let argument = words.next().unwrap_or_default().trim();
    if argument.is_empty() {
        // Preserve ordinary undo and its existing minimum-entry behavior.
        return Ok(if draft.len() > 1 {
            UndoAction::Remove(draft.len() - 1)
        } else {
            UndoAction::NotUndo
        });
    }
    if draft.len() <= 1 {
        show(
            out,
            format_args!("Need multiple draft entries to remove one. Nothing written.\n"),
        )?;
        return Ok(UndoAction::Handled);
    }
    if argument == "?" || argument.eq_ignore_ascii_case("list") {
        show(out, format_args!("\nDraft entry numbers (not files):\n"))?;
        for (index, rule) in draft.iter().enumerate() {
            writeln!(out, "{}. {rule}", index + 1).map_err(|e| e.to_string())?;
        }
        show(
            out,
            format_args!("u N removes that draft entry.\nNothing written.\n"),
        )?;
        return Ok(UndoAction::Handled);
    }
    // Use positive decimal digits only, not changed-file IDs, ranges, or
    // signed numbers. An invalid index stays at the current review menu.
    if argument.bytes().all(|byte| byte.is_ascii_digit()) {
        if let Some(index) = argument
            .parse::<usize>()
            .ok()
            .and_then(|number| number.checked_sub(1))
            .filter(|&index| index < draft.len())
        {
            return Ok(UndoAction::Remove(index));
        }
    }
    show(
        out,
        format_args!(
            "Choose draft entry 1-{} (not files). Nothing written.\n",
            draft.len()
        ),
    )?;
    Ok(UndoAction::Handled)
}

// There is deliberately no write action here. A large summary is not the
// actual patch, even when the user has inspected selected files.
fn summary_choice(
    changes: &[&Target],
    draft: &[String],
    input: &mut impl BufRead,
    out: &mut impl Write,
) -> Result<SummaryChoice, String> {
    let can_undo = draft.len() > 1;
    let mut paging_available = true;
    let undo = if can_undo { UNDO_MENU } else { "" };
    loop {
        let (paging, options) = match (paging_available, can_undo) {
            (true, true) => ("Paged diffs: type p, then Enter.\n", "a/p/v/m/u/e/N"),
            (true, false) => ("Paged diffs: type p, then Enter.\n", "a/p/v/m/e/N"),
            (false, true) => ("", "a/v/m/u/e/N"),
            (false, false) => ("", "a/v/m/e/N"),
        };
        show(
            out,
            format_args!(
                "\nAll diffs: type a, then Enter.\n{paging}View files: v; find: v TEXT.\nAdd rule: type m, then Enter.\n{undo}New draft: type e, then Enter.\nCancel: press Enter alone.\nReview first [{options}]: "
            ),
        )?;
        let choice = answer(input)?.unwrap_or_default();
        match review_undo(&choice, draft, out)? {
            UndoAction::Remove(index) => return Ok(SummaryChoice::Undo(index)),
            UndoAction::Handled => continue,
            UndoAction::NotUndo => {}
        }
        if let Some(filter) = view_filter(&choice) {
            if !view_files(changes, filter, input, out)? {
                return Ok(SummaryChoice::Cancel);
            }
            continue;
        }
        match choice.to_ascii_lowercase().as_str() {
            "a" | "all" | "show all" => return Ok(SummaryChoice::Reveal),
            "p" | "page" | "pages" if paging_available => {
                match paged_preview(changes, input, out)? {
                    PageResult::ReturnToMenu => {
                        show(
                            out,
                            format_args!("Back to review menu. Paging restarts at page 1. Nothing written.\n"),
                        )?;
                        continue;
                    }
                    PageResult::Complete(choice) => return Ok(choice),
                    PageResult::Unavailable => {}
                }
                paging_available = false;
                show(
                    out,
                    format_args!("Paged preview unavailable within its memory and page limits. Use a for all diffs, or v to inspect files.\n"),
                )?;
            }
            "m" | "more" => return Ok(SummaryChoice::More),
            "e" | "edit" => return Ok(SummaryChoice::Edit),
            "y" | "yes" => {
                show(out, format_args!("Show all diffs with a first.\n"))?;
                if paging_available {
                    show(out, format_args!("Or review every page with p.\n"))?;
                }
            }
            _ => return Ok(SummaryChoice::Cancel),
        }
    }
}

// Keep the ordinary v/view entry, and accept an optional initial path filter.
// This only changes which frozen paths are displayed, not selection or consent.
fn view_filter(choice: &str) -> Option<Option<&str>> {
    let mut words = choice.splitn(2, char::is_whitespace);
    let command = words.next()?;
    if !(command.eq_ignore_ascii_case("v") || command.eq_ignore_ascii_case("view")) {
        return None;
    }
    Some(words.next().map(str::trim).filter(|text| !text.is_empty()))
}

// Return true for Back, false for cancellation (including EOF).
fn view_files(
    changes: &[&Target],
    initial_filter: Option<&str>,
    input: &mut impl BufRead,
    out: &mut impl Write,
) -> Result<bool, String> {
    list_files(out, changes, initial_filter)?;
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

enum WriteChoice {
    Answer(Option<String>),
    Undo(usize),
}

fn write_choice(
    changes: &[&Target],
    draft: &[String],
    input: &mut impl BufRead,
    out: &mut impl Write,
) -> Result<WriteChoice, String> {
    let can_undo = draft.len() > 1;
    let count = changes.len();
    let files = if count == 1 { "file" } else { "files" };
    let undo = if can_undo { UNDO_MENU } else { "" };
    loop {
        show(
            out,
            format_args!(
                "\nView files: v; find: v TEXT.\nAdd rule: type m, then Enter.\n{undo}New draft: type e, then Enter.\nWrite: type y, then Enter.\nCancel: press Enter alone.\nWrite {count} {files}? [y/N] "
            ),
        )?;
        let choice = answer(input)?;
        if let Some(ref choice) = choice {
            match review_undo(choice, draft, out)? {
                UndoAction::Remove(index) => return Ok(WriteChoice::Undo(index)),
                UndoAction::Handled => continue,
                UndoAction::NotUndo => {}
            }
        }
        let Some(filter) = choice.as_deref().and_then(view_filter) else {
            return Ok(WriteChoice::Answer(choice));
        };
        if !view_files(changes, filter, input, out)? {
            return Ok(WriteChoice::Answer(None));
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
    draft: &[String],
    plan: Vec<Target>,
    mut input: impl BufRead,
    mut out: impl Write,
) -> Result<Review, String> {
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
    let can_undo = draft.len() > 1;
    if can_undo {
        show(
            &mut out,
            format_args!(
                "Draft entries: {}. Repeated/saved rules are not added twice.\n",
                draft.len()
            ),
        )?;
    }
    show(
        &mut out,
        format_args!(
            "\nPreview: {} file change(s). Nothing written.\n",
            changes.len()
        ),
    )?;
    let reveal_all = if large_preview(&changes)? {
        let creates = changes.iter().filter(|t| t.old.is_none()).count();
        let updates = changes.len() - creates;
        show(
            &mut out,
            format_args!("Large preview: summary only.\nCreate: {creates}  Update: {updates}\n"),
        )?;
        review_notes(root, &plan, &changes, &mut out)?;
        match summary_choice(&changes, draft, &mut input, &mut out)? {
            SummaryChoice::Undo(index) => return Ok(Review::Undo(index)),
            SummaryChoice::More => return Ok(Review::More(plan[0].new.clone())),
            SummaryChoice::Edit => return Ok(Review::Edit),
            SummaryChoice::Cancel => {
                show(&mut out, format_args!("Cancelled. Nothing written.\n"))?;
                return Ok(Review::Finished);
            }
            SummaryChoice::ReviewedPages => false,
            SummaryChoice::Reveal => {
                show(
                    &mut out,
                    format_args!(
                        "\nFull preview: {} file change(s). Nothing written.\n",
                        changes.len()
                    ),
                )?;
                true
            }
        }
    } else {
        true
    };
    if reveal_all {
        for t in &changes {
            show_change(&mut out, t)?;
        }
    }
    review_notes(root, &plan, &changes, &mut out)?;
    let choice = match write_choice(&changes, draft, &mut input, &mut out)? {
        WriteChoice::Undo(index) => return Ok(Review::Undo(index)),
        WriteChoice::Answer(choice) => choice.unwrap_or_default(),
    };
    if choice.eq_ignore_ascii_case("m") || choice.eq_ignore_ascii_case("more") {
        // Rebuilding and reviewing the whole plan also invalidates any
        // previous full or paged disclosure before a later write answer.
        return Ok(Review::More(plan[0].new.clone()));
    }
    if choice.eq_ignore_ascii_case("e") || choice.eq_ignore_ascii_case("edit") {
        return Ok(Review::Edit);
    }
    if !choice.eq_ignore_ascii_case("y") && !choice.eq_ignore_ascii_case("yes") {
        show(&mut out, format_args!("Cancelled. Nothing written.\n"))?;
        return Ok(Review::Finished);
    }
    // Recheck all inputs, sidecars and destinations, not just the next file to write.
    if build(root, draft)? != plan {
        return Err(
            "project changed since preview; run skillstencil again. Nothing written".into(),
        );
    }
    fs_guard::apply_plan(root, &plan)?;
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
    use super::{
        answer, append_rule, can_add, capture_pages, has_rule, large_preview, page_ends, rule_body,
        show_change, PageCapture, LARGE_DIFF_BYTES, MAX_DRAFT_BYTES, MAX_DRAFT_RULES, PAGE_BYTES,
        PAGE_CAPTURE_BYTES, PAGE_COUNT, PAGE_LINES,
    };
    use crate::Target;
    use std::io::Write;

    #[test]
    fn draft_budget_counts_raw_entries_and_utf8_bytes() {
        let full = vec!["x".to_owned(); MAX_DRAFT_RULES];
        assert!(!can_add(&full, "y"));
        assert!(can_add(&full[..MAX_DRAFT_RULES - 1], "y"));
        let near = vec!["한".repeat((MAX_DRAFT_BYTES - 1) / 3)];
        assert_eq!(near[0].len(), MAX_DRAFT_BYTES - 1);
        assert!(can_add(&near, "y"));
        assert!(!can_add(&near, "한"));
    }

    #[test]
    fn sequential_rule_appends_reuse_deduplication_and_eol() {
        let mut source = "\u{feff}# Notes\r\n- Existing.".to_string();
        for rule in [
            "- Existing.",
            "한글 규칙.",
            "* 한글 규칙.",
            "Last.",
            "last.",
        ] {
            append_rule(&mut source, rule).unwrap();
        }
        assert_eq!(
            source,
            "\u{feff}# Notes\r\n- Existing.\r\n- 한글 규칙.\r\n- Last.\r\n- last.\r\n"
        );
    }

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
    fn paged_diff_bytes_reconstruct_the_original_preview() {
        let one = Target {
            path: "AGENTS.md".into(),
            old: Some("unchanged\r\nOld.\r\nNo final newline".into()),
            new: format!(
                "unchanged\r\n{}한글🙂e\u{0301}\r\n{}last",
                "x".repeat(PAGE_BYTES - 1),
                "next\n".repeat(PAGE_LINES * 2)
            ),
        };
        let two = Target {
            path: ".claude/skills/example/SKILL.md".into(),
            old: None,
            new: "code\n".repeat(PAGE_LINES * 3),
        };
        let targets = [&one, &two];
        let mut full = Vec::new();
        for target in targets {
            show_change(&mut full, target).unwrap();
        }
        let (text, ends) = capture_pages(&targets).unwrap().unwrap();
        assert_eq!(text.as_bytes(), full);
        let mut start = 0;
        let mut assembled = String::new();
        for end in ends {
            let payload = &text[start..end];
            assert!(!payload.is_empty());
            assert!(payload.len() <= PAGE_BYTES);
            assert!(payload.split_inclusive('\n').count() <= PAGE_LINES);
            assembled.push_str(payload);
            start = end;
        }
        assert_eq!(start, full.len());
        assert_eq!(assembled, text);
    }

    #[test]
    fn page_limits_hold_for_long_utf8_lines_and_many_short_rows() {
        let line = format!("{}한🙂", "x".repeat(PAGE_BYTES - 1));
        let ends = page_ends(&line).unwrap();
        assert_eq!(ends, [PAGE_BYTES - 1, line.len()]);
        let rows = "\n".repeat(PAGE_LINES * PAGE_COUNT);
        let ends = page_ends(&rows).unwrap();
        assert_eq!(ends.len(), PAGE_COUNT);
        assert_eq!(ends.last(), Some(&rows.len()));
        assert!(page_ends(&(rows + "\n")).is_none());
    }

    #[test]
    fn paging_capture_cap_does_not_accept_partial_bytes() {
        let mut capture = PageCapture::default();
        let chunk = [b'x'; PAGE_BYTES];
        for _ in 0..PAGE_CAPTURE_BYTES / PAGE_BYTES {
            capture.write_all(&chunk).unwrap();
        }
        assert_eq!(capture.bytes.len(), PAGE_CAPTURE_BYTES);
        assert!(!capture.unavailable);
        assert!(capture.write_all(b"x").is_err());
        assert!(capture.unavailable);
        assert_eq!(capture.bytes.len(), PAGE_CAPTURE_BYTES);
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
