//! Render deterministic, reviewable documents; protect handwritten instructions.
// An editor may put this encoding prefix at byte zero, before any Markdown.
const UTF8_BOM: &str = "\u{feff}";
const TAG: &str = "<!-- skillstencil:";
const BEGIN: &str = "<!-- skillstencil:rules:v1 ";
const END: &str = "<!-- skillstencil:end -->";
const STAMP: &str = "<!-- skillstencil:skill:v1 ";

/// Byte offsets in a validated rendered AGENTS.md (including any CRLF).
pub(crate) fn rules_block_bounds(rendered: &str) -> Option<(usize, usize)> {
    let (before, block) = rendered.split_once(BEGIN)?;
    let (until_end, _) = block.split_once(END)?;
    Some((
        before.len(),
        before.len() + BEGIN.len() + until_end.len() + END.len(),
    ))
}

// FNV-1a detects ordinary manual edits. It authenticates neither content nor author.
fn checksum(text: &str) -> String {
    let hash = text.bytes().fold(0xcbf29ce484222325_u64, |n, b| {
        (n ^ u64::from(b)).wrapping_mul(0x100000001b3)
    });
    format!("{hash:016x}")
}

fn ensure_root_block_closed(before: &str) -> Result<(), String> {
    use crate::markdown::OpenRootBlock;
    match crate::markdown::open_root_block(before) {
        Some(OpenRootBlock::Fence(line)) => Err(format!(
            "close the handwritten Markdown code fence opened at line {line} before syncing rules. Nothing written."
        )),
        Some(OpenRootBlock::RawTag { line, closing }) => Err(format!(
            "close the handwritten HTML block opened at line {line} with {closing} before syncing rules. Finish an incomplete opening tag first. Nothing written."
        )),
        None => Ok(()),
    }
}

pub fn rules(old: &str, rules: &str) -> Result<String, String> {
    let body = format!("{}\n", rules.trim_end_matches('\n'));
    let block = format!("{BEGIN}{} -->\n{body}{END}", checksum(&body));
    if !old.contains(TAG) {
        ensure_root_block_closed(old)?;
        let sep = if matches!(old, "" | UTF8_BOM) {
            ""
        } else if old.ends_with('\n') {
            "\n"
        } else {
            "\n\n"
        };
        return Ok(format!("{old}{sep}{block}\n"));
    }
    if old.matches(TAG).count() != 2 {
        return Err("unexpected or duplicate managed markers".into());
    }
    let (before, rest) = old
        .split_once(BEGIN)
        .ok_or("invalid managed rules marker")?;
    let (contents, after) = rest.split_once(END).ok_or("missing managed rules end")?;
    // Handwritten notes can use different line endings from the managed block.
    // Recognize CRLF only when every managed line (including the header) uses it.
    let crlf = contents.ends_with("\r\n")
        && contents
            .split_inclusive('\n')
            .all(|line| line.ends_with("\r\n"));
    let normalized = crlf.then(|| contents.replace("\r\n", "\n"));
    let (stamp, previous) = normalized
        .as_deref()
        .unwrap_or(contents)
        .split_once(" -->\n")
        .ok_or("invalid managed rules header")?;
    if !(matches!(before, "" | UTF8_BOM) || before.ends_with('\n'))
        || !(after.is_empty() || after.starts_with('\n') || after.starts_with("\r\n"))
        || stamp != checksum(previous)
    {
        return Err(
            "managed rules changed; reconcile edits with .skillstencil/rules.md first".into(),
        );
    }
    ensure_root_block_closed(before)?;
    let block = if crlf {
        block.replace('\n', "\r\n")
    } else {
        block
    };
    Ok(format!("{before}{block}{after}"))
}

pub fn skill(
    old: Option<&str>,
    name: &str,
    description: &str,
    body: &str,
) -> Result<String, String> {
    if let Some(old) = old {
        let (previous, last) = old
            .rsplit_once(STAMP)
            .ok_or("unmanaged skill already exists")?;
        if previous.contains(TAG) || last != format!("{} -->\n", checksum(previous)) {
            return Err(format!(
                "managed skill changed.\n\
                 Move this edited SKILL.md outside its skill folder to keep a backup.\n\
                 Copy any body edits you want into .skillstencil/skills/{name}.md; \
                 update its description in .skillstencil/skills.tsv if needed.\n\
                 Then preview with skillstencil sync from the same directory as before. Keep any --root argument."
            ));
        }
    }
    // Wrapping in single quotes and doubling internal quotes keeps descriptions scalar YAML.
    let payload = format!(
        "---\nname: '{name}'\ndescription: '{}'\n---\n\n{}\n\n",
        description.replace('\'', "''"),
        body.trim_end_matches('\n')
    );
    Ok(format!("{payload}{STAMP}{} -->\n", checksum(&payload)))
}

pub fn validate_prose(raw: &str) -> Result<(), String> {
    if raw.trim().is_empty() {
        return Err("empty instructions".into());
    }
    // Keep sources text-only; no imports, shell interpolation or embedded metadata.
    if raw.contains(TAG)
        || raw.contains('@')
        || raw.contains("!`")
        || raw.lines().any(|l| {
            let s = l.trim_start();
            let fence = s.trim_start_matches(['`', '~']);
            (fence.len() != s.len() && fence.trim_start().starts_with('!'))
                || s.trim_end() == "---"
                || s.trim_end() == "..."
        })
    {
        return Err(
            "reserved marker, @ import, YAML delimiter, or dynamic shell syntax in source".into(),
        );
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::rules;

    #[test]
    fn managed_rules_keep_their_line_endings_independently_of_handwritten_notes() {
        let original = rules("", "List tests.\n").unwrap();
        let updated = rules("", "List test results.\n").unwrap();
        for (managed, notes) in [("\r\n", "\n"), ("\n", "\r\n")] {
            let surround = |block: &str| {
                format!(
                    "Team notes{notes}{}Local notes{notes}Last line",
                    block.replace('\n', managed)
                )
            };
            let old = surround(&original);
            assert_eq!(rules(&old, "List tests.\n").unwrap(), old);
            assert_eq!(
                rules(&old, "List test results.\n").unwrap(),
                surround(&updated)
            );
            assert!(rules(&old.replace("List tests.", "My edited rule."), "New rule.").is_err());
        }
    }

    #[test]
    fn one_leading_utf8_bom_is_preserved_before_a_valid_rules_block() {
        let bom = "\u{feff}";
        let first = rules("", "List tests.\n").unwrap();
        let updated = rules("", "List results.\n").unwrap();
        assert_eq!(
            rules(bom, "List tests.\n").unwrap(),
            format!("{bom}{first}")
        );
        for nl in ["\n", "\r\n"] {
            let wrap = |block: &str| format!("{bom}{}Local notes", block.replace('\n', nl));
            let original = wrap(&first);
            assert_eq!(rules(&original, "List tests.\n").unwrap(), original);
            assert_eq!(rules(&original, "List results.\n").unwrap(), wrap(&updated));
        }
    }

    #[test]
    fn a_bom_does_not_allow_mid_line_headers_or_edited_rules() {
        let bom = "\u{feff}";
        let valid = rules("", "List tests.\n").unwrap();
        for bad in [
            format!("{bom}{bom}{valid}"),
            format!(" {bom}{valid}"),
            format!("{bom}prefix{valid}"),
            format!("{bom}{}", valid.replace("List tests.", "Other text.")),
        ] {
            assert!(rules(&bad, "Next rule.\n").is_err());
        }
    }

    #[test]
    fn inconsistent_line_endings_inside_the_managed_block_still_conflict() {
        let crlf = rules("", "List tests.\nReport results.\n")
            .unwrap()
            .replace('\n', "\r\n");
        let mixed = crlf.replace("List tests.\r\n", "List tests.\n");
        assert!(rules(&mixed, "New rule.").is_err());
    }
}
