//! Optional compatibility notes for files in the chosen project root.
use crate::{fs_guard, render, Target};
use std::{
    fs,
    io::{self, ErrorKind, Write},
    path::Path,
};

// An advisory comparison, not a read of the user's actual Codex limit.
// https://learn.chatgpt.com/docs/agent-configuration/agents-md#how-codex-discovers-guidance
const DEFAULT_CODEX_BYTES: usize = 32 * 1024;

pub(crate) fn codex_notes(root: &Path, plan: &[Target], out: &mut impl Write) -> io::Result<()> {
    match fs::symlink_metadata(root.join("AGENTS.override.md")) {
        Ok(md) if fs_guard::linked(&md) => writeln!(
            out,
            "Codex note: AGENTS.override.md is linked. SkillStencil did not follow it; check whether Codex uses it instead of AGENTS.md."
        )?,
        Ok(md) if md.is_file() && md.len() > 0 => writeln!(
            out,
            "Codex note: AGENTS.override.md is nonempty on disk and may take precedence over AGENTS.md in this folder. SkillStencil did not read or change the override."
        )?,
        Ok(_) => (),
        Err(e) if e.kind() == ErrorKind::NotFound => (),
        Err(_) => writeln!(
            out,
            "Codex note: could not check for AGENTS.override.md. Verify which root instruction file Codex uses."
        )?,
    }
    let Some(target) = plan.iter().find(|target| target.path == "AGENTS.md") else {
        return Ok(());
    };
    if let Some((start, end)) = render::rules_block_bounds(&target.new) {
        if end > DEFAULT_CODEX_BYTES {
            let issue = if start >= DEFAULT_CODEX_BYTES {
                "starts beyond"
            } else {
                "extends past"
            };
            writeln!(
                out,
                "Codex note: the planned AGENTS.md managed block {issue} the default 32 KiB project-instruction budget. Check Codex's project_doc_max_bytes and keep critical rules short."
            )?;
        }
    }
    Ok(())
}

/// Write a versioned, local-only drift inventory after the entire plan has
/// been validated. Never include source text, generated content or the user's
/// absolute project path; byte counts serve CI and review tooling.
pub(crate) fn json_report(plan: &[Target], out: &mut impl Write) -> io::Result<u8> {
    let state = |t: &Target| match t.old.as_deref() {
        None => "create",
        Some(old) if old == t.new.as_str() => "current",
        Some(_) => "update",
    };
    let changes = plan.iter().filter(|t| state(t) != "current").count();
    let status = if changes == 0 { "current" } else { "drift" };
    write!(
        out,
        "{{\"schema_version\":1,\"status\":\"{status}\",\"changes\":{changes},\"files\":["
    )?;
    for (i, target) in plan.iter().enumerate() {
        if i != 0 {
            out.write_all(b",")?;
        }
        out.write_all(b"{\"path\":")?;
        json_string(out, &target.path)?;
        write!(out, ",\"status\":\"{}\",\"old_bytes\":", state(target))?;
        match &target.old {
            Some(old) => write!(out, "{}", old.len())?,
            None => out.write_all(b"null")?,
        }
        write!(out, ",\"new_bytes\":{}}}", target.new.len())?;
    }
    writeln!(out, "]}}")?;
    Ok(u8::from(changes != 0))
}

fn json_string(out: &mut impl Write, text: &str) -> io::Result<()> {
    // Paths are currently limited to fixed relative prefixes and ASCII IDs.
    // Still encode a general JSON string rather than depending on that detail.
    out.write_all(b"\"")?;
    for c in text.chars() {
        match c {
            '"' => out.write_all(b"\\\"")?,
            '\\' => out.write_all(b"\\\\")?,
            '\u{0000}'..='\u{001f}' => write!(out, "\\u{:04x}", c as u32)?,
            _ => write!(out, "{c}")?,
        }
    }
    out.write_all(b"\"")
}

#[cfg(test)]
mod json_tests {
    use super::*;

    #[test]
    fn json_string_escapes_quotes_backslashes_and_all_control_characters() {
        let mut out = Vec::new();
        let controls: String = (0..32).map(|c| char::from_u32(c).unwrap()).collect();
        let text = format!("\"\\{controls}한글🙂");
        json_string(&mut out, &text).unwrap();
        let escaped = concat!(
            r"\u0000\u0001\u0002\u0003\u0004\u0005\u0006\u0007",
            r"\u0008\u0009\u000a\u000b\u000c\u000d\u000e\u000f",
            r"\u0010\u0011\u0012\u0013\u0014\u0015\u0016\u0017",
            r"\u0018\u0019\u001a\u001b\u001c\u001d\u001e\u001f"
        );
        assert_eq!(
            String::from_utf8(out).unwrap(),
            format!("\"\\\"\\\\{escaped}한글🙂\"")
        );
    }

    #[test]
    fn json_report_propagates_output_errors() {
        struct Failed;
        impl Write for Failed {
            fn write(&mut self, _: &[u8]) -> io::Result<usize> {
                Err(io::Error::new(ErrorKind::BrokenPipe, "fixture"))
            }

            fn flush(&mut self) -> io::Result<()> {
                Ok(())
            }
        }
        let error = json_report(&[], &mut Failed).unwrap_err();
        assert_eq!(error.kind(), ErrorKind::BrokenPipe);
    }
}
