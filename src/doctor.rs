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
