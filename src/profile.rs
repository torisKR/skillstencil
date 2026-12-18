use crate::{adapters::ADAPTERS, fs_guard, render, Target};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    path::Path,
};

pub(crate) const RULES: &str = ".skillstencil/rules.md";
pub(crate) const MANIFEST: &str = ".skillstencil/skills.tsv";
const INDEX: &str = ".skillstencil/generated.tsv";
const INDEX_HEADER: &str = "# SkillStencil inventory v1; managed, one emitted name per line.\n";
const SAMPLE: &[(&str,&str)] = &[
    (RULES,"# Working agreements\n\n- Keep behavior changes small and explain how to verify them.\n- Treat examples as public: use fictional data, never credentials.\n"),
    (MANIFEST,"# id<TAB>description; only explicitly listed skills are rendered.\nreview-patch\tReview a proposed patch for behavior changes and missing tests.\n"),
    (".skillstencil/skills/review-patch.md","# Review a patch\n\n1. Identify the change the author intends.\n2. Compare the changed behavior with the tests.\n3. Report concrete gaps, then list what remains unverified.\n")
];

pub fn init(root: &Path) -> Result<Vec<Target>, String> {
    SAMPLE
        .iter()
        .map(|(key, sample)| {
            let old = fs_guard::read(root, key)?;
            let new = old.as_deref().unwrap_or(sample).to_string();
            Ok(Target {
                path: key.to_string(),
                old,
                new,
            })
        })
        .collect()
}

fn id_ok(s: &str) -> bool {
    let device = matches!(s, "con" | "prn" | "aux" | "nul" | "conin" | "conout")
        || ((s.starts_with("com") || s.starts_with("lpt"))
            && s.len() == 4
            && s.as_bytes()[3].is_ascii_digit());
    !device
        && !s.is_empty()
        && s.len() <= 64
        && s.bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
        && !s.starts_with('-')
        && !s.ends_with('-')
        && !s.contains("--")
}

fn required(root: &Path, path: &str) -> Result<String, String> {
    fs_guard::read(root, path)?
        .map(|s| s.replace("\r\n", "\n"))
        .ok_or_else(|| format!("{path}: missing; start with init --apply or restore it"))
}

fn source(root: &Path, path: &str) -> Result<String, String> {
    let s = required(root, path)?;
    validate_source(path, &s)?;
    Ok(s)
}

pub(crate) fn validate_source(path: &str, s: &str) -> Result<(), String> {
    if s.len() > 16 * 1024 {
        return Err(format!("{path}: exceeds 16 KiB"));
    }
    render::validate_prose(s).map_err(|e| format!("{path}: {e}"))
}

fn load(manifest: &str) -> Result<BTreeMap<String, String>, String> {
    let mut entries = BTreeMap::new();
    for (i, line) in manifest.lines().enumerate() {
        if line.trim().is_empty() || line.starts_with('#') {
            continue;
        }
        let (id, desc) = line
            .split_once('\t')
            .ok_or_else(|| format!("{MANIFEST}:{}: use id<TAB>description", i + 1))?;
        if !id_ok(id)
            || desc.trim() != desc
            || desc.is_empty()
            || desc.len() > 512
            || desc.contains('\t')
        {
            return Err(format!("{MANIFEST}:{}: invalid ID or description", i + 1));
        }
        render::validate_prose(desc).map_err(|e| format!("{MANIFEST}:{}: {e}", i + 1))?;
        if entries.insert(id.to_owned(), desc.to_owned()).is_some() {
            return Err(format!("{MANIFEST}:{}: duplicate ID {id}", i + 1));
        }
        if entries.len() > 64 {
            return Err(format!("{MANIFEST}: at most 64 skills"));
        }
    }
    Ok(entries)
}

// Never implicitly adopt an existing folder of scripts, hooks or supporting files as a new skill.
fn check_skill_dir(root: &Path, path: &str) -> Result<(), String> {
    let dest = fs_guard::validate(root, path)?;
    let parent = dest.parent().unwrap();
    match fs::read_dir(parent) {
        Ok(dir) => {
            for item in dir {
                if item.map_err(|e| e.to_string())?.file_name() != "SKILL.md" {
                    return Err(format!(
                        "{path}: skill folder contains other files; choose a different ID"
                    ));
                }
            }
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => (),
        Err(e) => return Err(format!("{path}: {e}")),
    }
    Ok(())
}

// Respect a checkout converted by Git's autocrlf. Leave mixed existing prose alone.
fn uses_crlf(s: &str) -> bool {
    s.contains("\r\n") && !s.replace("\r\n", "").contains('\n')
}

fn render_with_eol<F>(old: Option<&str>, f: F) -> Result<String, String>
where
    F: FnOnce(Option<&str>) -> Result<String, String>,
{
    if let Some(s) = old.filter(|s| uses_crlf(s)) {
        Ok(f(Some(&s.replace("\r\n", "\n")))?.replace('\n', "\r\n"))
    } else {
        f(old)
    }
}

pub fn sync(root: &Path) -> Result<Vec<Target>, String> {
    let body = required(root, RULES)?;
    sync_sources(root, &body, &required(root, MANIFEST)?)
}

/// Render in memory, including when the editable sources have not been saved yet.
pub(crate) fn sync_sources(root: &Path, body: &str, manifest: &str) -> Result<Vec<Target>, String> {
    validate_source(RULES, body)?;
    let entries = load(manifest)?;
    let old_index = fs_guard::read(root, INDEX)?;
    if let Some(ref old) = old_index {
        let normalized = old.replace("\r\n", "\n");
        let previous = normalized
            .strip_prefix(INDEX_HEADER)
            .ok_or("unrecognized inventory: .skillstencil/generated.tsv")?;
        let mut seen = BTreeSet::new();
        for id in previous.lines() {
            if !id_ok(id) || !seen.insert(id) || seen.len() > 64 {
                return Err("invalid generated inventory".into());
            }
            if !entries.contains_key(id) {
                for adapter in ADAPTERS {
                    let path = format!("{}/{id}/SKILL.md", adapter.skills);
                    if fs_guard::read(root, &path)?.is_some() {
                        return Err(format!("{path}: skill removed from allowlist. Review and move or delete old generated copies yourself; no files changed."));
                    }
                }
            }
        }
    }
    let mut targets = Vec::new();
    for a in ADAPTERS {
        let old = fs_guard::read(root, a.rules)?;
        let new = render_with_eol(old.as_deref(), |s| render::rules(s.unwrap_or(""), body))
            .map_err(|e| format!("{}: {e}", a.rules))?;
        targets.push(Target {
            path: a.rules.into(),
            old,
            new,
        });
    }
    let mut new_index = INDEX_HEADER.to_owned();
    for (id, desc) in &entries {
        let src = source(root, &format!(".skillstencil/skills/{id}.md"))?;
        for a in ADAPTERS {
            let path = format!("{}/{id}/SKILL.md", a.skills);
            check_skill_dir(root, &path)?;
            let old = fs_guard::read(root, &path)?;
            let new = render_with_eol(old.as_deref(), |s| render::skill(s, id, desc, &src))
                .map_err(|e| format!("{path}: {e}"))?;
            targets.push(Target { path, old, new });
        }
        new_index.push_str(id);
        new_index.push('\n');
    }
    targets.push(Target {
        path: INDEX.into(),
        old: old_index.clone(),
        new: if old_index.as_deref().is_some_and(uses_crlf) {
            new_index.replace('\n', "\r\n")
        } else {
            new_index
        },
    });
    if let Some(t) = targets.iter().find(|t| t.new.len() > 256 * 1024) {
        return Err(format!("{}: output exceeds 256 KiB", t.path));
    }
    Ok(targets)
}
