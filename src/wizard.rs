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
    matches!(marker, b'-' | b'*' | b'_')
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

fn atx_heading(text: &str) -> bool {
    let rest = text.trim_start_matches('#');
    (1..=6).contains(&(text.len() - rest.len()))
        && (rest.is_empty() || rest.starts_with([' ', '\t']))
}

struct ShallowList {
    col: usize,
    opening_atx: bool,
}

// Only shallow list items can make a 0–3-space fence non-root. Track
// the content column for those, rather than trying to parse nested Markdown.
fn shallow_list(text: &str, indent: usize) -> Option<ShallowList> {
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
    let padded_col = after_padding(marker_end, &tail[..tail.len() - content.len()]);
    let padding = padded_col - marker_end;
    let col = if content.is_empty() || padding > 4 {
        marker_end + 1
    } else {
        padded_col
    };
    (col <= 3).then_some(ShallowList {
        col,
        opening_atx: padding <= 4 && atx_heading(content),
    })
}

// Extra padding after a marker is structural only through the fourth column.
// In particular, do not equate an indented code example with plain prose.
fn matching_item_column(text: &str, indent: usize, exact: &str, body: &str) -> Option<usize> {
    let saved = rule_body(text);
    if saved.len() == text.len() {
        return None; // No unordered marker, or a thematic break.
    }
    let content = saved.trim_start_matches([' ', '\t']);
    let end = indent + 1;
    let col = after_padding(end, &text[1..text.len() - content.len()]);
    let prose = |s: &str| s.trim_end_matches([' ', '\t']) == body;
    // Only older wizards wrote a literal "- " before an already-marked input.
    let legacy = indent == 0 && text.strip_prefix("- ") == Some(exact);
    (legacy || prose(saved) || (col - end <= 4 && prose(content))).then_some(if col - end <= 4 {
        col
    } else {
        end + 1
    })
}

// Raw HTML can contain list-looking text too. Be conservative for stand-alone
// tags not in CommonMark's block-tag table: don't count ambiguous text as a rule.
#[derive(Clone, Copy)]
enum HtmlEnd {
    Blank,
    Delimiter(&'static str),
}

impl HtmlEnd {
    fn starts(text: &str, allow_standalone: bool) -> Option<Self> {
        let after = text.strip_prefix('<')?;
        if after.starts_with("!--") {
            return None; // The scanner tracks HTML comments and their opening lines.
        }
        if after.starts_with("![CDATA[") {
            return Some(Self::Delimiter("]]>"));
        }
        if after.starts_with('?') {
            return Some(Self::Delimiter("?>"));
        }
        if after
            .strip_prefix('!')
            .is_some_and(|s| s.starts_with(|c: char| c.is_ascii_uppercase()))
        {
            return Some(Self::Delimiter(">"));
        }
        let name = after.strip_prefix('/').unwrap_or(after);
        let n = name
            .bytes()
            .take_while(|b| b.is_ascii_alphanumeric() || *b == b'-')
            .count();
        if n == 0
            || !name.as_bytes()[0].is_ascii_alphabetic()
            || !(name[n..].is_empty()
                || name[n..].starts_with([' ', '\t', '>'])
                || name[n..].starts_with("/>"))
        {
            return None;
        }
        for (tag, end) in [
            ("pre", "</pre>"),
            ("script", "</script>"),
            ("style", "</style>"),
            ("textarea", "</textarea>"),
        ] {
            if !after.starts_with('/')
                && !name[n..].starts_with("/>")
                && name[..n].eq_ignore_ascii_case(tag)
            {
                return Some(Self::Delimiter(end));
            }
        }
        let rest = &name[n..];
        let block_tag = "address article aside base basefont blockquote body caption center col colgroup dd details dialog dir div dl dt fieldset figcaption figure footer form frame frameset h1 h2 h3 h4 h5 h6 head header hr html iframe legend li link main menu menuitem nav noframes ol optgroup option p param search section summary table tbody td tfoot th thead title tr track ul";
        let name = &name[..n];
        let standalone_tag = || {
            // Type 7 only starts with a tag on its own line, not e.g.
            // "<span>Intro</span>". Ignore quoted '>' in HTML attributes.
            let mut quote = None;
            for (i, ch) in rest.char_indices() {
                if let Some(open) = quote {
                    if ch == open {
                        quote = None;
                    }
                } else if ch == '\'' || ch == '"' {
                    quote = Some(ch);
                } else if ch == '>' {
                    return rest[i + 1..].trim_matches([' ', '\t']).is_empty();
                }
            }
            false
        };
        (block_tag
            .split_ascii_whitespace()
            .any(|tag| name.eq_ignore_ascii_case(tag))
            || (allow_standalone && standalone_tag()))
        .then_some(Self::Blank)
    }

    fn ends(self, text: &str) -> bool {
        match self {
            Self::Blank => text.is_empty(),
            Self::Delimiter(end) => text
                .as_bytes()
                .windows(end.len())
                .any(|s| s.eq_ignore_ascii_case(end.as_bytes())),
        }
    }
}

// A sibling list can start at any number after an existing list item. A plain
// line at the same indentation can still be a lazy continuation of its paragraph.
fn starts_block(text: &str, allow_standalone_tag: bool) -> bool {
    atx_heading(text)
        || text.starts_with('>')
        || text.starts_with("<!--")
        || HtmlEnd::starts(text, allow_standalone_tag).is_some()
        || fence(text).is_some_and(|(ch, _, info)| ch == b'~' || !info.contains('\x60'))
        || text
            .as_bytes()
            .first()
            .is_some_and(|&ch| thematic_break(text, ch))
        || rule_body(text).len() != text.len()
        || matches!(text, "-" | "+" | "*")
        || {
            let digits = text.bytes().take_while(|b| b.is_ascii_digit()).count();
            (1..=9).contains(&digits)
                && text[digits..]
                    .strip_prefix(['.', ')'])
                    .is_some_and(|tail| tail.is_empty() || tail.starts_with([' ', '\t']))
        }
}

// A rule qualified by a continuation or a child is not the same standalone
// instruction as its first line. Blanks alone don't end a loose list item.
fn whole_item(mut following: std::str::Lines<'_>, col: usize) -> bool {
    let mut blank = false;
    for line in &mut following {
        let text = line.trim_start_matches([' ', '\t']);
        if text.is_empty() {
            blank = true;
            continue;
        }
        let indent = after_padding(0, &line[..line.len() - text.len()]);
        return indent < col && (blank || starts_block(text, true));
    }
    true
}

// Markdown emits the rest of a comment block's closing line as raw HTML.
// A comment reopened there needs a same-line close: a plain --> on a later
// Markdown line can be escaped instead. Only track adjacent comments, not
// comment-like text inside arbitrary markup (e.g. a tag attribute).
fn comment_after_line(text: &str, opened: usize, line: usize) -> Result<Option<usize>, String> {
    let Some((_, after)) = text.split_once("-->") else {
        return Ok(Some(opened));
    };
    let mut tail = after.trim_start_matches([' ', '\t']);
    while tail.starts_with("<!--") {
        let Some((_, after)) = tail.split_once("-->") else {
            return Err(format!(
                "{}:{line}: close the reopened HTML comment with --> on the same line \
                 or move its opener to its own line before adding a rule. Nothing written.",
                profile::RULES
            ));
        };
        tail = after.trim_start_matches([' ', '\t']);
    }
    Ok(None)
}

// Only check a terminal child after a simple column-zero prose item.
// Blank lines can separate blocks inside a loose list item. Raw HTML can
// interrupt the root paragraph (up to three spaces) or the item's paragraph
// (up to three spaces beyond its content column).
fn terminal_child_comment_offset(
    following: std::str::Lines<'_>,
    content_col: Option<usize>,
) -> Option<usize> {
    let mut following = following.enumerate();
    let (offset, line) = following.find(|(_, line)| !line.trim_matches([' ', '\t']).is_empty())?;
    let text = line.trim_start_matches(' ');
    let indent = line.len() - text.len();
    (((2..=3).contains(&indent)
        || content_col.is_some_and(|col| (col..=col + 3).contains(&indent)))
        && text.starts_with("<!--")
        && !text.contains("-->")
        && !text.contains("--!>")
        && following.all(|(_, line)| line.trim_matches([' ', '\t']).is_empty()))
    .then_some(offset + 1)
}

fn has_rule(source: &str, exact: &str, body: &str) -> Result<bool, String> {
    let mut html: Option<HtmlEnd> = None;
    let mut last_blank = true;
    let mut root_paragraph = false;
    let mut root_atx = false;
    let mut following = source.lines();
    let mut open = None;
    let mut comment_line = None;
    let mut list: Option<ShallowList> = None;
    // A single leading UTF-8 BOM is an encoding signature, not Markdown content.
    // Ignore it while scanning; build() still uses the untouched source for writes.
    let markdown = source.strip_prefix('\u{feff}').unwrap_or(source);
    for (index, line) in markdown.lines().enumerate() {
        let text = line.trim_start_matches([' ', '\t']);
        let indent = after_padding(0, &line[..line.len() - text.len()]);
        let delimiter = if indent <= 3 { fence(text) } else { None };
        following.next();
        let was_blank = std::mem::replace(&mut last_blank, text.is_empty());
        let in_paragraph = std::mem::take(&mut root_paragraph);
        let after_root_atx = std::mem::take(&mut root_atx);
        // An opening ATX heading has no paragraph to continue lazily. Only
        // use that guarantee on the next line: an indented child can start one.
        let after_list_atx = list
            .as_mut()
            .is_some_and(|item| std::mem::take(&mut item.opening_atx));
        if let Some(end) = html {
            if end.ends(text) {
                html = None;
            }
            continue;
        }
        if let Some((marker, min)) = open {
            if delimiter.is_some_and(|(ch, len, tail)| {
                ch == marker && len >= min && tail.trim_matches([' ', '\t']).is_empty()
            }) {
                open = None;
            }
            continue; // Literal code, not a saved rule.
        }
        if let Some(opened) = comment_line {
            comment_line = comment_after_line(line, opened, index + 1)?;
            continue;
        }
        if text.is_empty() || indent > 3 || list.as_ref().is_some_and(|item| indent >= item.col) {
            // Indented text cannot interrupt an ordinary paragraph already in progress.
            root_paragraph = in_paragraph && !text.is_empty() && list.is_none();
            continue;
        }
        if list.is_some() && !after_list_atx && !was_blank && !starts_block(text, true) {
            continue; // A lazily continued list paragraph still owns its nested examples.
        }
        list = shallow_list(text, indent);
        // After the generated header, a leading source BOM is content;
        // it prevents a first-line ATX heading just as it prevents a list marker.
        root_atx = atx_heading(text) && (index != 0 || !source.starts_with('\u{feff}'));
        if text.starts_with("<!--") {
            comment_line = comment_after_line(text, index + 1, index + 1)?;
            continue;
        }
        if let Some((ch, len, tail)) = delimiter {
            if ch == b'~' || !tail.contains('`') {
                open = Some((ch, len));
                continue;
            }
        }
        if let Some(end) = HtmlEnd::starts(text, !in_paragraph) {
            if !end.ends(text) {
                html = Some(end);
            }
            continue;
        }
        // A new root bullet ends the Markdown list item, but it does not
        // close the child's raw comment in the rendered HTML. After the
        // generated header, a source BOM is plain text before the first
        // bullet, so only root indentation (up to three spaces) is raw there.
        let prose_column = |tail: &str, marker_width| {
            tail.strip_prefix(' ')
                .filter(|prose| prose.starts_with(char::is_alphabetic))
                .map(|_| marker_width + 1)
        };
        let unordered_col = text
            .strip_prefix(['-', '+', '*'])
            .and_then(|tail| prose_column(tail, 1));
        let digits = text.bytes().take_while(|b| b.is_ascii_digit()).count();
        let ordered_col = (1..=9)
            .contains(&digits)
            .then(|| {
                text[digits..]
                    .strip_prefix(['.', ')'])
                    .and_then(|tail| prose_column(tail, digits + 1))
            })
            .flatten();
        // An ATX heading or blank line ends a block. Only a list
        // starting at numeric 1 can also interrupt a paragraph.
        // Keep this bounded to those clear cases rather than guessing
        // whether an arbitrary previous line was a full Markdown block.
        let ordered_starts_list =
            was_blank || after_root_atx || text[..digits].trim_start_matches('0') == "1";
        let content_col = unordered_col.or(ordered_col.filter(|_| ordered_starts_list));
        let child_col = content_col.filter(|_| index != 0 || !source.starts_with('\u{feff}'));
        // If an ordered-looking line is just prose, the comment still
        // can be a raw root block with two or three spaces, but cannot
        // use a list item's deeper content indentation.
        if indent == 0 && (unordered_col.is_some() || ordered_col.is_some()) {
            if let Some(offset) = terminal_child_comment_offset(following.clone(), child_col) {
                let line = index + offset + 1;
                return Err(format!(
                    "{}:{line}: close the nested HTML comment with --> on the same line \
                     before adding a rule. Nothing written.",
                    profile::RULES
                ));
            }
        }
        root_paragraph = !starts_block(text, !in_paragraph);
        if matching_item_column(text, indent, exact, body)
            .is_some_and(|col| whole_item(following.clone(), col))
        {
            return Ok(true);
        }
    }
    if let Some(end) = html {
        let remedy = match end {
            HtmlEnd::Blank => "add a blank line after the HTML block".to_string(),
            HtmlEnd::Delimiter(close) => format!("close the HTML block with {close}"),
        };
        return Err(format!(
            "{}: {remedy} before adding a rule. Nothing written.",
            profile::RULES
        ));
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

        list_files(out, changes, None)?;
        loop {
            show(
                out,
                format_args!("f TEXT: find; l: list; n: cancel\nFile number (Enter: back): "),
            )?;
            let Some(entry) = answer(input)? else {
                return Ok(None);
            };
            if entry.is_empty() {
                break;
            }
            if entry.eq_ignore_ascii_case("n") || entry.eq_ignore_ascii_case("no") {
                return Ok(None);
            }
            if entry.eq_ignore_ascii_case("l") || entry.eq_ignore_ascii_case("list") {
                list_files(out, changes, None)?;
                continue;
            }
            let mut words = entry.splitn(2, char::is_whitespace);
            if words.next().is_some_and(|word| {
                word.eq_ignore_ascii_case("f") || word.eq_ignore_ascii_case("find")
            }) {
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
        show_change(&mut out, t)?;
    }
    if changes
        .iter()
        .any(|t| t.path == profile::RULES && t.old.is_none())
    {
        show(
            &mut out,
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
    show_notes(&mut out)?;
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
