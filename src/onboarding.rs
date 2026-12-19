//! Install one manually invoked skill in the chosen local working tree.
use crate::{fs_guard, Target};
use std::{
    env, fs,
    io::ErrorKind,
    path::{Component, Path, PathBuf},
};

const CODEX: &str = ".agents/skills/skillstencil-setup/SKILL.md";
const CODEX_META: &str = ".agents/skills/skillstencil-setup/agents/openai.yaml";
const LEGACY_CLAUDE: &str = ".claude/commands/skillstencil-setup.md";
const CLAUDE: &str = ".claude/skills/skillstencil-setup/SKILL.md";
const SKILL: &str = include_str!("onboarding/SKILL.md");
const CODEX_POLICY: &str =
    "interface:\n  display_name: SkillStencil Setup\npolicy:\n  allow_implicit_invocation: false\n";

fn check_entries(dir: &Path, allowed: &[&str], context: &str) -> Result<(), String> {
    match fs::read_dir(dir) {
        Ok(dir) => {
            for entry in dir {
                let entry = entry.map_err(|e| format!("{context}: {e}"))?;
                if !allowed.iter().any(|&name| entry.file_name() == name) {
                    return Err(format!("{context}: the skill folder contains other files. SkillStencil leaves it untouched."));
                }
            }
        }
        Err(e) if e.kind() == ErrorKind::NotFound => (),
        Err(e) => return Err(format!("{context}: {e}")),
    }
    Ok(())
}

fn bundled_skills(template: &str) -> Result<(String, String), String> {
    let codex = template.replace("\r\n", "\n");
    let (header, body) = codex
        .strip_prefix("---\n")
        .and_then(|s| s.split_once("\n---\n"))
        .filter(|(header, _)| !header.is_empty() && !header.contains("disable-model-invocation:"))
        .ok_or("invalid bundled onboarding skill header; nothing written")?;
    let claude = format!("---\n{header}\ndisable-model-invocation: true\n---\n{body}");
    Ok((codex, claude))
}

/// Do not resolve a caller-provided symlink alias (including an ancestor) into
/// an unintended project. The CLI still assumes a trusted, idle working tree.
pub fn check_root(requested: &Path) -> Result<(), String> {
    // A join onto a Windows verbatim working path can fold away "..".
    // Inspect the requested spelling before performing any join.
    if requested
        .components()
        .any(|part| part == Component::ParentDir)
    {
        return Err("choose a direct project path without ..".into());
    }
    #[cfg(windows)]
    if let Some(Component::Prefix(prefix)) = requested.components().next() {
        use std::os::windows::ffi::OsStrExt;
        if prefix.kind().is_verbatim()
            && requested
                .as_os_str()
                .encode_wide()
                .any(|c| c == u16::from(b'/'))
        {
            return Err("choose a Windows verbatim project path with backslashes only".into());
        }
    }
    let absolute = if requested.is_absolute() {
        requested.to_path_buf()
    } else {
        if matches!(
            requested.components().next(),
            Some(Component::Prefix(_) | Component::RootDir)
        ) {
            return Err("choose a direct project path, not a drive-relative path".into());
        }
        env::current_dir()
            .map_err(|e| e.to_string())?
            .join(requested)
    };
    let mut path = PathBuf::new();
    for part in absolute.components() {
        match part {
            Component::ParentDir => return Err("choose a direct project path without ..".into()),
            Component::CurDir => continue,
            Component::RootDir | Component::Prefix(_) => path.push(part.as_os_str()),
            Component::Normal(name) => {
                path.push(name);
                let metadata = fs::symlink_metadata(&path)
                    .map_err(|e| format!("project path component {path:?}: {e}"))?;
                if fs_guard::linked(&metadata) {
                    return Err(format!(
                        "project path component {path:?} is linked; choose the real project folder"
                    ));
                }
                if !metadata.is_dir() {
                    return Err(format!(
                        "project path component {path:?} is not a directory"
                    ));
                }
            }
        }
    }
    Ok(())
}

pub fn connect(root: &Path) -> Result<Vec<Target>, String> {
    // Claude Code gives skills precedence over legacy project commands of the
    // same name. Do not mask one, and never read its command text.
    let legacy = fs_guard::validate(root, LEGACY_CLAUDE)?;
    match fs::symlink_metadata(legacy) {
        Ok(_) => return Err(format!("{LEGACY_CLAUDE}: a same-named project command already exists. SkillStencil leaves it untouched.")),
        Err(e) if e.kind() == ErrorKind::NotFound => (),
        Err(e) => return Err(format!("{LEGACY_CLAUDE}: {e}")),
    }

    // Validate all directories and destinations before adopting any bundled file.
    let codex = fs_guard::validate(root, CODEX)?;
    let codex_meta = fs_guard::validate(root, CODEX_META)?;
    let claude = fs_guard::validate(root, CLAUDE)?;
    check_entries(codex.parent().unwrap(), &["SKILL.md", "agents"], CODEX)?;
    check_entries(codex_meta.parent().unwrap(), &["openai.yaml"], CODEX_META)?;
    check_entries(claude.parent().unwrap(), &["SKILL.md"], CLAUDE)?;

    let (codex_skill, claude_skill) = bundled_skills(SKILL)?;
    // Publish Codex's explicit-only policy before its Markdown in case an I/O
    // error interrupts apply. The Claude skill carries the policy inline.
    [(CODEX_META, CODEX_POLICY), (CODEX, &codex_skill), (CLAUDE, &claude_skill)]
        .into_iter()
        .map(|(path, bundled)| {
            let old = fs_guard::read(root, path)?;
            if let Some(current) = &old {
                if current.replace("\r\n", "\n") != bundled {
                    return Err(format!("{path}: an existing skill or policy differs. SkillStencil leaves it untouched."));
                }
            }
            let new = old.as_deref().unwrap_or(bundled).to_string();
            Ok(Target { path: path.into(), old, new })
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::bundled_skills;

    #[test]
    fn bundled_crlf_and_lf_skills_have_the_same_explicit_only_policy() {
        let template = "---\nname: skillstencil-setup\ndescription: Set up local project rules.\n---\n\nInstructions.\n";
        let lf = bundled_skills(template).unwrap();
        let crlf = bundled_skills(&template.replace('\n', "\r\n")).unwrap();
        assert_eq!(lf, crlf);
        assert_eq!(lf.0, template);
        assert!(lf.1.starts_with("---\nname: skillstencil-setup\ndescription: Set up local project rules.\ndisable-model-invocation: true\n---\n"));
    }

    #[test]
    fn malformed_or_conflicting_bundled_frontmatter_is_not_installed() {
        for template in [
            "No header.\n---\n",
            "---\nname: missing-closing-delimiter\n",
            "---\nname: duplicate-policy\ndisable-model-invocation: false\n---\n",
        ] {
            assert!(bundled_skills(template).is_err());
        }
    }
}
