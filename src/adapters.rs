//! Fork point for new adapters. Output locations are constants, not paths supplied by profiles.
use crate::fs_guard;
use std::{fs, io::ErrorKind, path::Path};

pub struct Adapter {
    pub rules: &'static str,
    pub skills: &'static str,
}
pub const ADAPTERS: &[Adapter] = &[
    Adapter {
        rules: "AGENTS.md",
        skills: ".agents/skills",
    },
    Adapter {
        rules: "CLAUDE.md",
        skills: ".claude/skills",
    },
];

// A Claude skill wins over a same-named legacy project command. Check only
// this exact local path by metadata; never read command text.
pub(crate) fn refuse_legacy_claude_command(root: &Path, id: &str) -> Result<(), String> {
    let path = format!(".claude/commands/{id}.md");
    let legacy = fs_guard::validate(root, &path)?;
    match fs::symlink_metadata(legacy) {
        Ok(_) => Err(format!("{path}: a same-named project command already exists. SkillStencil leaves it untouched.")),
        Err(e) if e.kind() == ErrorKind::NotFound => Ok(()),
        Err(e) => Err(format!("{path}: {e}")),
    }
}
