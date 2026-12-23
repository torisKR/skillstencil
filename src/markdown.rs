//! Scan ordinary top-level Markdown blocks for safe rule handling.
use crate::profile;

// A copied unordered checklist item already has a marker. Remove only that
// marker and one separator; keep checkboxes, punctuation and further indentation.
pub(crate) fn rule_body(entered: &str) -> &str {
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
    RawTag(&'static str),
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
                return Some(Self::RawTag(end));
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
            Self::Delimiter(end) | Self::RawTag(end) => text
                .as_bytes()
                .windows(end.len())
                .any(|s| s.eq_ignore_ascii_case(end.as_bytes())),
        }
    }
}

// A contiguous '=' or '-' underline can turn a paragraph into a heading.
fn setext_underline(text: &str) -> bool {
    let line = text.trim_end_matches([' ', '\t']);
    line.as_bytes()
        .first()
        .is_some_and(|&marker| matches!(marker, b'=' | b'-') && line.bytes().all(|b| b == marker))
}

// A nonempty unordered item or an ordered item numbered 1 can interrupt
// ordinary prose. Empty markers and other ordered starts cannot. In a
// handwritten prefix, mistaking one of those for a list could hide a root fence.
fn cannot_interrupt_paragraph(text: &str) -> bool {
    if matches!(text.trim_end_matches([' ', '\t']), "-" | "+" | "*") {
        return true;
    }
    let digits = text.bytes().take_while(|b| b.is_ascii_digit()).count();
    (1..=9).contains(&digits)
        && text[digits..]
            .strip_prefix(['.', ')'])
            .filter(|tail| tail.is_empty() || tail.starts_with([' ', '\t']))
            .is_some_and(|tail| {
                text[..digits].trim_start_matches('0') != "1"
                    || tail.trim_matches([' ', '\t']).is_empty()
            })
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

// This intentionally recognizes only an ordinary, unambiguous prose
// line, not a general Markdown paragraph or inline markup parser.
fn clear_prose_line(text: &str) -> bool {
    text.starts_with(char::is_alphabetic) && !text.contains(['<', '>', '|', '`', '[', ']', '\\'])
}

// Only simple root headings and plain single-space list items can
// precede the extra dedup context. Once the source contains another
// structure, leave later paragraphs to the existing shallow scan.
fn clear_prefix_line(text: &str) -> bool {
    if atx_heading(text) {
        return clear_prose_line(text.trim_start_matches('#').trim_start_matches([' ', '\t']));
    }
    text.strip_prefix(['-', '+', '*'])
        .and_then(|tail| tail.strip_prefix(' '))
        .is_some_and(clear_prose_line)
}

// Without a blank or EOF, only a clearly interrupting plain sibling
// or heading can terminate this extra dedup item. In particular an
// over-indented heading-looking line may be a lazy continuation.
fn clear_rule_boundary(mut following: std::str::Lines<'_>) -> bool {
    let Some(line) = following.next() else {
        return true;
    };
    let text = line.trim_start_matches([' ', '\t']);
    text.is_empty()
        || (after_padding(0, &line[..line.len() - text.len()]) <= 3 && clear_prefix_line(text))
}

// A single-digit ordered-looking line numbered other than 1 cannot
// interrupt a paragraph. In the narrow clear-prose case, its apparent
// shallow content column (three spaces) does not own the immediate
// following root item. This is only a dedup check, not a change to the
// scanner's HTML/fence/comment or general list ownership rules.
fn root_rule_after_ordered_prose(
    mut following: std::str::Lines<'_>,
    exact: &str,
    body: &str,
) -> bool {
    let Some(line) = following.find(|line| !line.trim_matches([' ', '\t']).is_empty()) else {
        return false;
    };
    let Some(text) = line.strip_prefix("   ") else {
        return false;
    };
    let Some(tail) = text.strip_prefix(['-', '+', '*']) else {
        return false;
    };
    let content = tail.trim_start_matches([' ', '\t']);
    let padding = after_padding(4, &tail[..tail.len() - content.len()]) - 4;
    (1..=4).contains(&padding)
        && clear_prose_line(content)
        && clear_rule_boundary(following.clone())
        && matching_item_column(text, 3, exact, body).is_some_and(|col| whole_item(following, col))
}

pub(crate) enum OpenRootBlock {
    Fence(usize),
    RawTag { line: usize, closing: &'static str },
}

enum ScanError {
    OpenRoot(OpenRootBlock),
    Other(String),
}

impl From<String> for ScanError {
    fn from(message: String) -> Self {
        Self::Other(message)
    }
}

pub(crate) fn has_rule(source: &str, exact: &str, body: &str) -> Result<bool, String> {
    scan(source, Some((exact, body))).map_err(|e| match e {
        ScanError::OpenRoot(OpenRootBlock::Fence(_)) => format!(
            "{}: close the Markdown code fence before adding a rule. Nothing written.",
            profile::RULES
        ),
        ScanError::OpenRoot(OpenRootBlock::RawTag { closing, .. }) => format!(
            "{}: close the HTML block with {closing} before adding a rule. Nothing written.",
            profile::RULES
        ),
        ScanError::Other(message) => message,
    })
}

// The generated section starts at the root. Reject an open root fence or
// existing scanner-recognized type-1 HTML block (pre/script/style/textarea)
// with no literal closing delimiter before the section. Other HTML/Markdown
// structures, including same-line reopenings, are outside this shallow check.
pub(crate) fn open_root_block(source: &str) -> Option<OpenRootBlock> {
    match scan(source, None) {
        Err(ScanError::OpenRoot(block)) => Some(block),
        _ => None,
    }
}

fn scan(source: &str, wanted: Option<(&str, &str)>) -> Result<bool, ScanError> {
    let mut html: Option<(HtmlEnd, usize)> = None;
    let mut last_blank = true;
    let mut root_paragraph = false;
    let mut root_atx = false;
    let mut found_special = false;
    let mut previous_clear_root_prose = false;
    let mut clear_prefix = true;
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
        let after_clear_root_prose = std::mem::take(&mut previous_clear_root_prose);
        let before_clear_prefix = clear_prefix;
        if wanted.is_some() && !text.is_empty() {
            clear_prefix &= indent == 0 && clear_prefix_line(text);
        }
        // An opening ATX heading has no paragraph to continue lazily. Only
        // use that guarantee on the next line: an indented child can start one.
        let after_list_atx = list
            .as_mut()
            .is_some_and(|item| std::mem::take(&mut item.opening_atx));
        if let Some((end, _)) = html {
            if end.ends(text) {
                html = None;
            }
            continue;
        }
        if let Some((marker, min, _)) = open {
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
        if wanted.is_none() && in_paragraph && !was_blank {
            if setext_underline(text) {
                continue; // A completed root heading ends the paragraph.
            }
            if cannot_interrupt_paragraph(text) {
                root_paragraph = true;
                continue;
            }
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
                open = Some((ch, len, index + 1));
                continue;
            }
        }
        if let Some(end) = HtmlEnd::starts(text, !in_paragraph) {
            if !end.ends(text) {
                html = Some((end, index + 1));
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
        if wanted.is_some() && indent == 0 && (unordered_col.is_some() || ordered_col.is_some()) {
            if let Some(offset) = terminal_child_comment_offset(following.clone(), child_col) {
                let line = index + offset + 1;
                return Err(format!(
                    "{}:{line}: close the nested HTML comment with --> on the same line \
                     before adding a rule. Nothing written.",
                    profile::RULES
                )
                .into());
            }
        }
        root_paragraph = !starts_block(text, !in_paragraph);
        if let Some((exact, body)) = wanted {
            // Only a new column-zero clear paragraph after an explicitly
            // simple prefix qualifies. A real blank ends a prior plain
            // list; an ATX heading can also start a fresh paragraph.
            // Do not infer root context after tables, lazy continuations,
            // quoted/HTML/fenced blocks or other ambiguous structures.
            previous_clear_root_prose = before_clear_prefix
                && (was_blank || after_root_atx)
                && indent == 0
                && root_paragraph
                && clear_prose_line(text);
            if after_clear_root_prose
                && in_paragraph
                && !was_blank
                && indent == 0
                && list.as_ref().is_some_and(|item| item.col == 3)
                && matches!(text.as_bytes(), [b'0' | b'2'..=b'9', b'.' | b')', b' ', ..])
                && clear_prose_line(text[2..].trim_start_matches([' ', '\t']))
                && root_rule_after_ordered_prose(following.clone(), exact, body)
            {
                // Keep scanning for existing append guards in later source.
                // Only ordinary matches recognized by the old scanner
                // retain their original early-return behavior.
                found_special = true;
            }
            if matching_item_column(text, indent, exact, body)
                .is_some_and(|col| whole_item(following.clone(), col))
            {
                return Ok(true);
            }
        }
    }
    if let Some((end, line)) = html {
        let remedy = match end {
            HtmlEnd::Blank => "add a blank line after the HTML block".to_string(),
            HtmlEnd::Delimiter(close) => format!("close the HTML block with {close}"),
            HtmlEnd::RawTag(closing) => {
                return Err(ScanError::OpenRoot(OpenRootBlock::RawTag { line, closing }));
            }
        };
        return Err(format!(
            "{}: {remedy} before adding a rule. Nothing written.",
            profile::RULES
        )
        .into());
    }
    if let Some((_, _, line)) = open {
        return Err(ScanError::OpenRoot(OpenRootBlock::Fence(line)));
    }
    if let Some(line) = comment_line {
        return Err(format!(
            "{}:{line}: close the HTML comment with --> before adding a rule. Nothing written.",
            profile::RULES
        )
        .into());
    }
    Ok(found_special)
}

#[cfg(test)]
mod root_block_tests {
    use super::{has_rule, open_root_block, OpenRootBlock};
    use crate::profile;

    #[test]
    fn plain_root_ordered_looking_prose_does_not_own_the_next_rule() {
        const RULE: &str = "Record the tested device.";
        for prefix in [
            "Introductory paragraph.\n2. Not an ordered list.\n   - ",
            "Introductory paragraph.\n2. Not an ordered list.\n\n   - ",
            "Introductory paragraph.\n2) Not an ordered list.\n   * ",
            "Introductory paragraph.\n2. Not an ordered list.\n  - ",
            "# Project rules\nIntroductory paragraph.\n2. Not an ordered list.\n   - ",
            "# Project rules\n\nIntroductory paragraph.\n2. Not an ordered list.\n   - ",
            "# Project rules\n- Earlier rule.\n\nIntroductory paragraph.\n2. Not an ordered list.\n   - ",
        ] {
            let source = format!("{prefix}{RULE}\n");
            assert!(has_rule(&source, RULE, RULE).unwrap(), "{source:?}");
        }
        for prefix in [
            "Introductory paragraph.\n1. Ordered item.\n   - ",
            "# Heading\n2. Ordered item.\n   - ",
            "Title\n===\n2. Ordered item.\n   - ",
            "Introductory paragraph.\n\n2. Ordered item.\n   - ",
            "| Column | Value |\n| --- | --- |\n2. Possible ordered item.\n   - ",
            "> Quoted paragraph.\nLazy continuation.\n2. Not an ordered list.\n   - ",
            "- Parent paragraph.\nLazy continuation.\n2. Not an ordered list.\n   - ",
            "Introductory paragraph.\n2. Not an ordered list.\n   -     ",
            "> Quote.\n\nIntroductory paragraph.\n2. Not an ordered list.\n   - ",
            "<script></script><script>\n\nIntroductory paragraph.\n2. Not an ordered list.\n   - ",
            "# Project rules\n- Parent paragraph.\nLazy continuation.\n2. Not an ordered list.\n   - ",
        ] {
            let source = format!("{prefix}{RULE}\n");
            assert!(!has_rule(&source, RULE, RULE).unwrap(), "{source:?}");
        }
        let qualified = format!("Introductory paragraph.\n2. Not an ordered list.\n   - {RULE}\n     Only this context.\n");
        assert!(!has_rule(&qualified, RULE, RULE).unwrap());
        for continuation in [
            "    # Heading-looking continuation.",
            "<span>Continuation.</span>",
            "2. Not a clear sibling.",
        ] {
            let source = format!(
                "Introductory paragraph.\n2. Not an ordered list.\n   - {RULE}\n{continuation}\n"
            );
            assert!(!has_rule(&source, RULE, RULE).unwrap(), "{source:?}");
        }
        for clear_boundary in ["   - Another rule.", "\nAfter item notes."] {
            let source = format!(
                "Introductory paragraph.\n2. Not an ordered list.\n   - {RULE}\n{clear_boundary}\n"
            );
            assert!(has_rule(&source, RULE, RULE).unwrap(), "{source:?}");
        }
        let fence = format!(
            "Introductory paragraph.\n2. Not an ordered list.\n   ```md\n   - {RULE}\n   ```\n"
        );
        assert!(!has_rule(&fence, RULE, RULE).unwrap());
        for marker in ["2.", "2)"] {
            for spaces in ["  ", "   "] {
                let source = format!("Introductory paragraph.\n{marker} Not an ordered list.\n\n{spaces}<!-- unfinished synthetic note\n");
                assert_eq!(has_rule(&source, RULE, RULE).unwrap_err(),
                    format!("{}:4: close the nested HTML comment with --> on the same line before adding a rule. Nothing written.", profile::RULES));
            }
        }
    }

    #[test]
    fn newly_recognized_rule_does_not_bypass_later_append_guards() {
        const RULE: &str = "Record the tested device.";
        let prefix = format!("Introductory paragraph.\n2. Not an ordered list.\n   - {RULE}\n\n");
        for (suffix, remedy) in [
            (
                "```md\nExample.\n",
                "close the Markdown code fence before adding a rule.",
            ),
            (
                "<pre>\nExample.\n",
                "close the HTML block with </pre> before adding a rule.",
            ),
            (
                "<script>\nExample.\n",
                "close the HTML block with </script> before adding a rule.",
            ),
            (
                "<style>\nExample.\n",
                "close the HTML block with </style> before adding a rule.",
            ),
            (
                "<textarea>\nExample.\n",
                "close the HTML block with </textarea> before adding a rule.",
            ),
        ] {
            assert_eq!(
                has_rule(&format!("{prefix}{suffix}"), RULE, RULE).unwrap_err(),
                format!("{}: {remedy} Nothing written.", profile::RULES)
            );
        }
        for (suffix, line, remedy) in [
            (
                "<!-- unfinished note\n",
                5,
                "close the HTML comment with --> before adding a rule.",
            ),
            (
                "- Later item.\n\n  <!-- unfinished note\n",
                7,
                "close the nested HTML comment with --> on the same line before adding a rule.",
            ),
        ] {
            assert_eq!(
                has_rule(&format!("{prefix}{suffix}"), RULE, RULE).unwrap_err(),
                format!("{}:{line}: {remedy} Nothing written.", profile::RULES)
            );
        }
        // An ordinary exact match found by the old scan still has its
        // original early-return behavior.
        let old_match = format!("- {RULE}\n\n```md\nExample.\n");
        assert!(has_rule(&old_match, RULE, RULE).unwrap());
        // A later closed example doesn't negate a valid earlier match.
        let closed = format!("{prefix}```md\nExample.\n```\n");
        assert!(has_rule(&closed, RULE, RULE).unwrap());
    }

    #[test]
    fn unclosed_root_type_one_html_tracks_physical_opener_line() {
        for tag in ["pre", "script", "style", "textarea"] {
            let upper = tag.to_ascii_uppercase();
            let closing = format!("</{tag}>");
            let open = format!("\u{feff}# Notes\r\n\r\n  <{upper}>\r\nExample.\r\n");
            assert!(matches!(
                open_root_block(&open),
                Some(OpenRootBlock::RawTag { line: 3, closing: close }) if close == closing
            ));
            assert!(open_root_block(&format!("{open}</{upper}>\r\n")).is_none());
            assert!(open_root_block(&format!("    <{tag}>\n")).is_none());
            assert!(open_root_block(&format!("```html\n<{tag}>\n```\n")).is_none());
            assert_eq!(
                has_rule(&open, "New rule.", "New rule.").unwrap_err(),
                format!("{}: close the HTML block with {closing} before adding a rule. Nothing written.", profile::RULES)
            );
        }
        assert!(open_root_block("<div>\n").is_none());
        assert!(open_root_block("Example <script>\n").is_none());
    }
}
