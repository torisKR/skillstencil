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
const SAMPLE_BODY: &str = ".skillstencil/skills/review-patch.md";
const STARTER_RULES: &str = "# Working agreements\n\n- Keep behavior changes small and explain how to verify them.\n- Treat examples as public: use fictional data, never credentials.\n";
const STARTER_CATALOG: &str = "# id<TAB>description; only explicitly listed skills are rendered.\nreview-patch\tReview a proposed patch for behavior changes and missing tests.\n";
const SAMPLE_TEXT: &str = "# Review a patch\n\n1. Identify the change the author intends.\n2. Compare the changed behavior with the tests.\n3. Report concrete gaps, then list what remains unverified.\n";

fn starter(root: &Path, path: &str, fallback: &str) -> Result<Target, String> {
    let old = fs_guard::read(root, path)?;
    let new = old.as_deref().unwrap_or(fallback).to_owned();
    Ok(Target {
        path: path.to_owned(),
        old,
        new,
    })
}

pub fn init(root: &Path) -> Result<Vec<Target>, String> {
    let rules = starter(root, RULES, STARTER_RULES)?;
    let catalog = starter(root, MANIFEST, STARTER_CATALOG)?;
    let include_sample = catalog_lines(&catalog.new).any(|row| row.starts_with("review-patch\t"));
    let mut plan = vec![rules, catalog];
    if let Some(missing) = plan.iter().find(|t| t.old.is_none()) {
        if has_managed_profile(root)? {
            return Err(restore(&missing.path));
        }
    }
    if !include_sample {
        return Ok(plan);
    }
    let sample = starter(root, SAMPLE_BODY, SAMPLE_TEXT)?;
    // A generated sample can also have a customized source. Never assume that
    // a file previously rendered for this ID still contained the starter text.
    if sample.old.is_none() {
        if let Some(index) = fs_guard::read(root, INDEX)? {
            // A malformed inventory cannot prove that the sample was never
            // rendered. Refuse to substitute starter text until it is restored.
            if inventory_ids(&index)?.iter().any(|id| id == "review-patch") {
                return Err(restore(SAMPLE_BODY));
            }
        }
        for adapter in ADAPTERS {
            let path = format!("{}/review-patch/SKILL.md", adapter.skills);
            if fs_guard::read(root, &path)?
                .is_some_and(|s| s.contains("<!-- skillstencil:skill:v1 "))
            {
                return Err(restore(SAMPLE_BODY));
            }
        }
    }
    plan.push(sample);
    Ok(plan)
}

fn restore(path: &str) -> String {
    format!("{path}: missing from an existing profile. Restore the original from version control or a backup, then preview skillstencil sync in the project folder.")
}

// Handwritten files alone do not indicate an existing managed profile.
fn has_managed_profile(root: &Path) -> Result<bool, String> {
    if fs_guard::read(root, INDEX)?.is_some() {
        return Ok(true);
    }
    for adapter in ADAPTERS {
        if fs_guard::read(root, adapter.rules)?.is_some_and(|s| s.contains("<!-- skillstencil:")) {
            return Ok(true);
        }
    }
    Ok(find_managed_skill(root, |_| true, &mut BTreeMap::new())?.is_some())
}

// An incomplete checkout or stale inventory may retain unrecorded rendered
// skills. Inspect fixed adapter directories, direct ASCII case variants of
// eligible IDs and a fixed-size suffix only; never recurse or load whole skill
// bodies. Fold case only for discovery, not catalog validation or adoption.
// A listed case variant also requires review if its retained managed copy
// would otherwise be duplicated by creating a genuinely absent canonical file.
// Existing-canonical variants are only candidates when both actual spellings
// occur in this one directory scan. Defer positive stamp checks until the
// ordinary canonical plan has passed validation.
// As with the other I/O, these filesystem checks assume a trusted, idle tree.
fn find_managed_skill(
    root: &Path,
    matches_id: impl Fn(&str) -> bool,
    existing_aliases: &mut BTreeMap<String, Vec<String>>,
) -> Result<Option<String>, String> {
    let mut considered = 0;
    for adapter in ADAPTERS {
        let mut dir = root.to_path_buf();
        let mut usable = true;
        for part in Path::new(adapter.skills).components() {
            dir.push(part);
            if !plain_dir(&dir)? {
                usable = false;
                break;
            }
        }
        if !usable {
            continue;
        }
        let mut canonical_names = BTreeSet::new();
        let mut pending_aliases = Vec::new();
        for item in fs::read_dir(&dir).map_err(|e| format!("{}: {e}", adapter.skills))? {
            considered += 1;
            if considered > 1024 {
                return Err("Too many project skill entries to safely check for managed copies (limit: 1,024 across both project skill folders). Review which skills are still needed before reducing the number of entries and retrying. No files changed.".into());
            }
            let item = item.map_err(|e| e.to_string())?;
            let name = item.file_name();
            let Some(actual) = name.to_str().filter(|name| name.is_ascii()) else {
                continue;
            };
            let id = actual.to_ascii_lowercase();
            if !id_ok(&id) {
                continue;
            }
            let matched = matches_id(&id);
            if !matched && actual == id {
                canonical_names.insert(id);
                continue;
            }
            let missing_canonical = if matched {
                None
            } else {
                let canonical = format!("{}/{id}/SKILL.md", adapter.skills);
                let dest = fs_guard::validate(root, &canonical)?;
                // Existing canonical lookup can also resolve the same
                // case-variant entry on a case-insensitive volume. Record
                // spellings only; don't infer identity or inspect the alias.
                match fs::symlink_metadata(dest) {
                    Ok(_) => {
                        pending_aliases.push((
                            id,
                            canonical,
                            format!("{}/{actual}/SKILL.md", adapter.skills),
                        ));
                        continue;
                    }
                    Err(e) if e.kind() == std::io::ErrorKind::NotFound => Some(canonical),
                    Err(e) => return Err(format!("{canonical}: {e}")),
                }
            };
            if !plain_dir(&item.path())? {
                continue;
            }
            if managed_skill_trailer(&item.path().join("SKILL.md"))? {
                // Diagnostics must name the real entry, not its folded ID.
                let actual_path = format!("{}/{actual}/SKILL.md", adapter.skills);
                if let Some(canonical) = missing_canonical {
                    return Err(format!("{actual_path}: retained managed skill uses a case-variant folder and canonical destination {canonical} is missing. Move the retained copy outside project skill folders or restore its canonical folder spelling before syncing. No files changed."));
                }
                return Ok(Some(actual_path));
            }
        }
        // Every name recorded here has already counted against the global
        // directory-entry bound. No second listing or case identity guess.
        for (id, canonical, actual) in pending_aliases {
            if canonical_names.contains(&id) {
                existing_aliases.entry(canonical).or_default().push(actual);
            }
        }
    }
    Ok(None)
}

fn plain_dir(path: &Path) -> Result<bool, String> {
    match fs::symlink_metadata(path) {
        Ok(md) => Ok(md.is_dir() && !fs_guard::linked(&md)),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(false),
        Err(e) => Err(format!("{path:?}: {e}")),
    }
}

fn managed_skill_trailer(path: &Path) -> Result<bool, String> {
    use std::io::{Read, Seek, SeekFrom};
    const PREFIX: &[u8] = b"<!-- skillstencil:skill:v1 ";
    // A complete trailer can survive an editor removing its final newline or
    // adding blank lines. Recognize zero through eight final LF/CRLF sequences
    // (up to seven extra blank lines), not arbitrary trailing text/whitespace.
    // Keep one preceding byte to verify the marker's line boundary, even at
    // the maximum suffix size. Never read more than this fixed-size tail.
    const MIN: usize = PREFIX.len() + 16 + b" -->".len();
    const TRAILING_EOL_LIMIT: usize = 8;
    const MAX: usize = 1 + MIN + TRAILING_EOL_LIMIT * b"\r\n".len();
    let md = match fs::symlink_metadata(path) {
        Ok(md) => md,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(false),
        Err(e) => return Err(format!("{path:?}: {e}")),
    };
    if !md.is_file() || fs_guard::linked(&md) || md.len() < MIN as u64 {
        return Ok(false);
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        if md.nlink() != 1 {
            return Ok(false);
        }
    }
    #[cfg(windows)]
    if fs_guard::windows_hard_linked(path)
        .map_err(|e| format!("{path:?}: could not verify hard-link count: {e}"))?
    {
        return Ok(false);
    }
    let amount = md.len().min(MAX as u64) as usize;
    let mut tail = [0; MAX];
    let mut file = fs::File::open(path).map_err(|e| format!("{path:?}: {e}"))?;
    file.seek(SeekFrom::End(-(amount as i64)))
        .and_then(|_| file.read_exact(&mut tail[..amount]))
        .map_err(|e| format!("{path:?}: {e}"))?;
    let mut tail = &tail[..amount];
    for _ in 0..TRAILING_EOL_LIMIT {
        let Some(without_eol) = tail
            .strip_suffix(b"\r\n")
            .or_else(|| tail.strip_suffix(b"\n"))
        else {
            break;
        };
        tail = without_eol;
    }
    let Some(end) = tail.strip_suffix(b" -->") else {
        return Ok(false);
    };
    let line = end.rsplit(|c| *c == b'\n').next().unwrap_or_default();
    let Some(hex) = line.strip_prefix(PREFIX) else {
        return Ok(false);
    };
    Ok(hex.len() == 16
        && hex
            .iter()
            .all(|c| c.is_ascii_digit() || (b'a'..=b'f').contains(c)))
}

fn validate_id(s: &str) -> Result<(), &'static str> {
    if s.is_empty() {
        return Err("enter a skill ID, for example review-patch");
    }
    if !s
        .bytes()
        .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
    {
        return Err("use lowercase ASCII letters, digits, or hyphens, for example review-patch");
    }
    if s.len() > 64 {
        return Err("shorten the skill ID to at most 64 ASCII characters");
    }
    if s.starts_with('-') || s.ends_with('-') || s.contains("--") {
        return Err("use a single hyphen between letters or digits, not at either end");
    }
    let device = matches!(s, "con" | "prn" | "aux" | "nul" | "conin" | "conout")
        || ((s.starts_with("com") || s.starts_with("lpt"))
            && s.len() == 4
            && s.as_bytes()[3].is_ascii_digit());
    if device {
        return Err("this name is blocked for Windows compatibility; choose a different ID");
    }
    Ok(())
}

fn id_ok(s: &str) -> bool {
    validate_id(s).is_ok()
}

fn inventory_ids(text: &str) -> Result<Vec<String>, String> {
    let restore_inventory = |reason: &str| {
        format!("{reason}: {INDEX}. Restore the original inventory from version control or a backup before retrying; no files changed.")
    };
    let normalized = text.replace("\r\n", "\n");
    let previous = normalized
        .strip_prefix(INDEX_HEADER)
        .ok_or_else(|| restore_inventory("unrecognized inventory"))?;
    let mut seen = BTreeSet::new();
    let mut ids = Vec::new();
    for id in previous.lines() {
        if !id_ok(id) || !seen.insert(id) || seen.len() > 64 {
            return Err(restore_inventory("invalid generated inventory"));
        }
        ids.push(id.to_owned());
    }
    Ok(ids)
}

fn source(root: &Path, path: &str) -> Result<String, String> {
    let s = fs_guard::read(root, path)?
        .ok_or_else(|| format!("{path}: listed in {MANIFEST}, but its skill body is missing. For a new skill, create that file; otherwise restore its original content before syncing."))?
        .replace("\r\n", "\n");
    validate_source(path, &s)?;
    Ok(s)
}

pub(crate) fn validate_source(path: &str, s: &str) -> Result<(), String> {
    if s.len() > 16 * 1024 {
        return Err(format!("{path}: exceeds 16 KiB"));
    }
    render::validate_prose(s).map_err(|e| format!("{path}: {e}"))
}

// Some editors prefix a UTF-8 file with a BOM. Ignore it only at byte zero
// while parsing; keep the actual catalog bytes for previews and writes.
fn catalog_lines(manifest: &str) -> std::str::Lines<'_> {
    manifest
        .strip_prefix('\u{feff}')
        .unwrap_or(manifest)
        .lines()
}

fn load(manifest: &str) -> Result<BTreeMap<String, String>, String> {
    let mut entries = BTreeMap::new();
    for (i, line) in catalog_lines(manifest).enumerate() {
        if line.trim().is_empty() || line.starts_with('#') {
            continue;
        }
        let row = i + 1;
        let (id, desc) = line.split_once('\t').ok_or_else(|| {
            format!(
                "{MANIFEST}:{row}: separate the ID and description with one actual tab, not spaces"
            )
        })?;
        validate_id(id)
            .map_err(|reason| format!("{MANIFEST}:{row}: invalid ID (column 1): {reason}"))?;
        let desc_error = if desc.contains('\t') {
            Some("remove the extra tab; use spaces within the description")
        } else if desc.trim().is_empty() {
            Some("enter a short description of when to use this skill")
        } else if desc.trim() != desc {
            Some("remove leading or trailing whitespace")
        } else if desc.len() > 512 {
            Some("shorten the description to at most 512 UTF-8 bytes")
        } else {
            None
        };
        if let Some(reason) = desc_error {
            return Err(format!(
                "{MANIFEST}:{row}: invalid description (column 2): {reason}"
            ));
        }
        render::validate_prose(desc)
            .map_err(|e| format!("{MANIFEST}:{row}: invalid description (column 2): {e}"))?;
        if let Some((_, first_row)) = entries.insert(id, (desc, row)) {
            return Err(format!(
                "{MANIFEST}:{row}: duplicate ID {id} (column 1; first listed on line {first_row}). Keep one row for this skill."
            ));
        }
        if entries.len() > 64 {
            return Err(format!("{MANIFEST}: at most 64 skills"));
        }
    }
    Ok(entries
        .into_iter()
        .map(|(id, (desc, _))| (id.to_owned(), desc.to_owned()))
        .collect())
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

/// Return the original source text, or None when no managed profile is detected.
pub(crate) fn read_sources(root: &Path) -> Result<Option<(String, String)>, String> {
    let rules = fs_guard::read(root, RULES)?;
    let manifest = fs_guard::read(root, MANIFEST)?;
    match (rules, manifest) {
        (Some(body), Some(manifest)) => Ok(Some((body, manifest))),
        (Some(_), None) => Err(restore(MANIFEST)),
        (None, Some(_)) => Err(restore(RULES)),
        (None, None) if has_managed_profile(root)? => {
            Err(restore(&format!("{RULES} and {MANIFEST}")))
        }
        (None, None) => Ok(None),
    }
}

pub fn sync(root: &Path) -> Result<Vec<Target>, String> {
    let Some((body, manifest)) = read_sources(root)? else {
        return Err(format!(
            "No shared profile found ({RULES} and {MANIFEST} are missing). \
             In a new project folder, run skillstencil to enter your first rule or \
             skillstencil init to preview starter files. For an existing setup, restore its sources."
        ));
    };
    sync_sources(
        root,
        &body.replace("\r\n", "\n"),
        &manifest.replace("\r\n", "\n"),
    )
}

/// Render in memory, including when the editable sources have not been saved yet.
pub(crate) fn sync_sources(root: &Path, body: &str, manifest: &str) -> Result<Vec<Target>, String> {
    validate_source(RULES, body)?;
    let entries = load(manifest)?;
    let old_index = fs_guard::read(root, INDEX)?;
    if let Some(ref old) = old_index {
        for id in inventory_ids(old)? {
            if !entries.contains_key(&id) {
                for adapter in ADAPTERS {
                    let path = format!("{}/{id}/SKILL.md", adapter.skills);
                    if fs_guard::read(root, &path)?.is_some() {
                        return Err(format!("{path}: skill removed from allowlist. Review and move or delete old generated copies yourself; no files changed."));
                    }
                }
            }
        }
    }

    // The inventory and catalog may both have been restored from an older
    // revision, leaving newer copies active. Even a well-formed inventory
    // matching the current catalog does not prove that no orphan remains.
    let mut existing_aliases = BTreeMap::new();
    if let Some(path) =
        find_managed_skill(root, |id| !entries.contains_key(id), &mut existing_aliases)?
    {
        let reason = if old_index.is_some() {
            "but not recorded in the generated inventory"
        } else {
            "while the generated inventory is missing"
        };
        return Err(format!("{path}: skill removed from allowlist {reason}. Restore the inventory or review and move or delete old generated copies yourself; no files changed."));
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
        crate::adapters::refuse_legacy_claude_command(root, id)?;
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
    // Existing canonical paths have passed the ordinary read, render/checksum,
    // and size guards. Require separate actual entry spellings and a positive
    // bounded stamp check; unknown/unreadable aliases remain as previously
    // ignored in this existing-canonical branch. Never follow links or adopt.
    if !existing_aliases.is_empty() {
        for target in &targets {
            if target.old.is_none() {
                continue;
            }
            let Some(aliases) = existing_aliases.get(&target.path) else {
                continue;
            };
            for actual in aliases {
                let path = root.join(actual);
                if path
                    .parent()
                    .is_some_and(|dir| plain_dir(dir).unwrap_or(false))
                    && managed_skill_trailer(&path).unwrap_or(false)
                {
                    return Err(format!("{actual}: retained managed skill in a separate case-variant folder alongside existing canonical destination {}. Review and move the retained copy outside project skill folders before syncing. No files changed.", target.path));
                }
            }
        }
    }
    Ok(targets)
}
