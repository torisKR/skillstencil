mod adapters;
mod doctor;
mod fs_guard;
mod markdown;
mod onboarding;
mod profile;
mod render;
mod wizard;
use std::{
    env, fs,
    io::{self, IsTerminal, Write},
    path::{Path, PathBuf},
    process::ExitCode,
};

const HELP: &str = "SkillStencil | share project rules across Codex and Claude Code

Getting started: open your project folder in a terminal and run
  skillstencil    Enter a shared rule, preview the changes, then choose whether to write.

Optional commands for choosing a project or automating setup:
Usage: skillstencil <connect|init|sync> [--root DIR] [--apply]
       skillstencil wizard [--root DIR]
       skillstencil init [--root DIR] --empty [--apply]
       skillstencil sync [--root DIR] --print PATH
       skillstencil sync [--root DIR] --diff PATH
       skillstencil sync [--root DIR] --changes-only
       skillstencil doctor [--root DIR]
       skillstencil validate [--root DIR]
       skillstencil validate [--root DIR] --list

  wizard   Open the interactive rule review in the chosen project folder.
  connect  Preview project-local setup skill files.
  init     Preview editable starter files in .skillstencil/.
  sync     Preview generated rules and skills.
  doctor   Check for drift without writing. Exit 1 means drift.
  validate Check shared sources without planning generated files.

Run skillstencil <command> --help for details. Commands use the current
directory unless --root is specified. Preview commands write only with --apply;
the interactive wizard requires a separate yes answer after showing the diff.
Conflicts or invalid inputs exit 2. SkillStencil does not launch agents, sign in,
use the network, or access user-wide settings.";

fn print_subcommand_help(command: &str, can_apply: bool) {
    let detail = match command {
        "wizard" => {
            "Open the interactive rule review without changing your shell's directory.\n\
             Both stdin and stdout must be terminals. Review the actual diff,\n\
             then answer y to write. Enter alone cancels at the write prompt.\n\
             Choose a direct project path without .. or linked aliases."
        }
        "connect" => {
            "Preview the project-local setup skill for Codex and Claude Code.\n\
                      Applying adds missing setup files; it does not launch either agent."
        }
        "init" => {
            "Preview editable starter files in .skillstencil/.\n\
                   Applying creates missing sources; it does not generate agent files.\n\
                   After editing the sources, use sync to preview generated files."
        }
        "sync" => {
            "Preview changes to AGENTS.md and CLAUDE.md and to explicitly listed skills\n\
                   from .skillstencil/."
        }
        "doctor" => {
            "Check whether generated rules and skills are up to date, without writing.\n\
                     Exit codes: 0 = current, 1 = drift, 2 = error or conflict."
        }
        "validate" => {
            "Check shared rules and catalog-listed skill sources without writing.\n\
                     Generated output drift is not checked; use doctor for that.\n\
                     Exit codes: 0 = valid sources, 2 = error."
        }
        _ => unreachable!("subcommand was validated before parsing its options"),
    };
    let apply_usage = if can_apply { " [--apply]" } else { "" };
    let extra_usage = match command {
        "init" => "\n       skillstencil init [--root DIR] --empty [--apply]",
        "sync" => "\n       skillstencil sync [--root DIR] --print PATH\n       skillstencil sync [--root DIR] --diff PATH\n       skillstencil sync [--root DIR] --changes-only",
        "validate" => "\n       skillstencil validate [--root DIR] --list",
        _ => "",
    };
    println!(
        "Usage: skillstencil {command} [--root DIR]{apply_usage}{extra_usage}\n\n{detail}\n\n\
         Options:\n  --root DIR  Use this project folder instead of the current directory."
    );
    if can_apply {
        println!("  --apply     Write planned changes. Omit to preview without writing.");
    }
    if command == "init" {
        println!("  --empty     Start with a rules heading and an empty skill catalog, no demo.");
        println!("              Existing sources stay intact; restore missing profile sources.");
    }
    if command == "sync" {
        println!("  --print PATH  Print one complete planned file to stdout, without writing.");
        println!("                Use an exact path listed by sync, e.g. AGENTS.md.");
        println!("                Cannot combine with --apply.");
        println!("                Shell redirection can overwrite files; redirect only to a");
        println!("                separate file, never to a project source or output.");
        println!(
            "  --diff PATH   Show one exact planned output's status and diff, without writing."
        );
        println!(
            "                Validates the full plan; cannot combine with --print or --apply."
        );
        println!("                Run sync for the full preview before applying changes.");
        println!("  --changes-only  Preview every changed file and omit current file rows.");
        println!("                  Shows the omitted count; validates the full plan.");
        println!("                  Cannot combine with --apply, --print or --diff.");
    }
    if command == "validate" {
        println!("  --list      Show validated skill IDs after all source checks succeed.");
        println!("              IDs only, in sorted order; no descriptions or bodies.");
    }
    println!("  -h, --help  Show help for this command.");
}

#[derive(PartialEq, Eq)]
struct Target {
    path: String,
    old: Option<String>,
    new: String,
}

// Keep focused and full previews aligned, including their status spacing.
fn target_label(target: &Target) -> &'static str {
    match target.old.as_deref() {
        None => "create ",
        Some(old) if old == target.new.as_str() => "current",
        Some(_) => "update ",
    }
}

// A short local lookahead handles common inserted/deleted lines without
// a quadratic full-file diff. Only exact full-line equality is an anchor.
// Repeated anchors are allowed: the result is deterministic, not minimal.
const DIFF_LOOKAHEAD: usize = 32;
const DIFF_ANCHOR_LINES: usize = 2;

fn diff_step(old: &[&str], new: &[&str]) -> (usize, usize) {
    // Prefer a same-position replacement if both sides immediately regain
    // an exact two-line alignment. Repeated text can otherwise tempt the
    // lookahead into a needless insertion/deletion pair.
    if let Some(aligned) = old.get(1..1 + DIFF_ANCHOR_LINES) {
        if new.get(1..1 + DIFF_ANCHOR_LINES) == Some(aligned) {
            return (1, 1);
        }
    }
    if let (Some(left), Some(right)) = (old.get(..DIFF_ANCHOR_LINES), new.get(..DIFF_ANCHOR_LINES))
    {
        for offset in 1..=DIFF_LOOKAHEAD {
            if new.get(offset..offset + DIFF_ANCHOR_LINES) == Some(left) {
                return (0, offset); // Short insertion, then an exact equal run.
            }
            if old.get(offset..offset + DIFF_ANCHOR_LINES) == Some(right) {
                return (offset, 0); // Short deletion.
            }
        }
    }
    // No bounded anchor: advance as the original aligned-line diff did.
    (1, 1)
}

fn diff_hunks(
    old: &str,
    new: &str,
    mut hunk: impl FnMut(usize, &[&str], &[&str]) -> io::Result<()>,
) -> io::Result<()> {
    // Preserve final-newline changes rather than comparing str::lines() alone.
    let a: Vec<_> = old.split_inclusive('\n').collect();
    let b: Vec<_> = new.split_inclusive('\n').collect();
    let p = a.iter().zip(&b).take_while(|(x, y)| x == y).count();
    let s = a[p..]
        .iter()
        .rev()
        .zip(b[p..].iter().rev())
        .take_while(|(x, y)| x == y)
        .count();
    let a = &a[p..a.len() - s];
    let b = &b[p..b.len() - s];

    let (mut i, mut j) = (0, 0);
    let (mut start_i, mut start_j) = (0, 0);
    while i < a.len() && j < b.len() {
        if a[i] == b[j] {
            if start_i != i || start_j != j {
                hunk(p + start_i + 1, &a[start_i..i], &b[start_j..j])?;
            }
            i += 1;
            j += 1;
            start_i = i;
            start_j = j;
        } else {
            // Skipped lines remain in the pending hunk. Only the equality
            // branch can omit a line from its old/new ranges.
            let (advance_i, advance_j) = diff_step(&a[i..], &b[j..]);
            i += advance_i;
            j += advance_j;
        }
    }
    if start_i < a.len() || start_j < b.len() {
        hunk(p + start_i + 1, &a[start_i..], &b[start_j..])?;
    }
    Ok(())
}

fn diff(out: &mut impl Write, old: &str, new: &str) -> io::Result<()> {
    diff_hunks(old, new, |line, removed, added| {
        diff_hunk(out, line, removed, added)
    })
}

fn diff_hunk(out: &mut impl Write, line: usize, old: &[&str], new: &[&str]) -> io::Result<()> {
    writeln!(out, "  @@ from line {line} @@")?;
    // The terminal preview always emits LF. In a hunk containing both
    // LF and CRLF, identical-looking +/- lines could otherwise hide a
    // real line-ending change. Label both endings only in such hunks;
    // ordinary LF-only and CRLF-only hunks keep their compact output.
    let mixed_endings = old.iter().chain(new).any(|line| line.ends_with("\r\n"))
        && old
            .iter()
            .chain(new)
            .any(|line| line.ends_with('\n') && !line.ends_with("\r\n"));
    for (prefix, lines) in [('-', old), ('+', new)] {
        for line in lines {
            let body = line.trim_end_matches('\n').trim_end_matches('\r');
            writeln!(out, "{prefix}{body}")?;
            if !line.ends_with('\n') {
                writeln!(out, "  (no final newline)")?;
            } else if mixed_endings {
                let eol = if line.ends_with("\r\n") { "CRLF" } else { "LF" };
                writeln!(out, "  (line ending: {eol})")?;
            }
            // Trailing spaces and tabs may change Markdown rendering even
            // though the terminal makes them nearly invisible. Keep the raw
            // diff text and show their counts on a separate review-only row.
            let (mut spaces, mut tabs) = (0, 0);
            for byte in body.bytes().rev() {
                match byte {
                    b' ' => spaces += 1,
                    b'\t' => tabs += 1,
                    _ => break,
                }
            }
            match (spaces, tabs) {
                (0, 0) => (),
                (_, 0) => writeln!(out, "  (trailing spaces: {spaces})")?,
                (0, _) => writeln!(out, "  (trailing tabs: {tabs})")?,
                _ => writeln!(out, "  (trailing spaces: {spaces}, tabs: {tabs})")?,
            }
        }
    }
    Ok(())
}

fn project(dir: &Path) -> Result<PathBuf, String> {
    // Trailing separators and "." can cause symlink_metadata to follow a
    // final directory symlink. Check the terminal component without them.
    // Components::as_path keeps the original spelling of the other
    // components (including ".."), unlike rebuilding a verbatim Windows path.
    let mut components = dir.components();
    let checked = loop {
        let path = components.as_path();
        // Verbatim Windows paths can retain trailing CurDir components.
        if matches!(components.next_back(), Some(std::path::Component::CurDir))
            && !components.as_path().as_os_str().is_empty()
        {
            continue;
        }
        break path;
    };
    let md = fs::symlink_metadata(checked).map_err(|e| format!("project directory: {e}"))?;
    if !md.is_dir() || fs_guard::linked(&md) {
        return Err("choose a real project directory, not a symlink or reparse point".into());
    }
    // Resolve the original path, so valid path traversal and existing path
    // validation semantics do not change.
    let root = fs::canonicalize(dir).map_err(|e| e.to_string())?;
    let home = env::var_os("HOME")
        .or_else(|| env::var_os("USERPROFILE"))
        .and_then(|p| fs::canonicalize(p).ok());
    if root.parent().is_none() || home.as_ref() == Some(&root) {
        return Err("choose a project directory, not your home or filesystem root".into());
    }
    Ok(root)
}

fn run_wizard(requested: &Path) -> Result<u8, String> {
    // Validate the caller's requested spelling before canonicalizing it,
    // just as the original bare wizard did for the current folder.
    onboarding::check_root(requested)?;
    let root = project(requested)?;
    wizard::run(&root, io::stdin().lock(), io::stdout().lock())
}

fn run() -> Result<u8, String> {
    let mut args = env::args_os().skip(1);
    let Some(command) = args.next() else {
        if io::stdin().is_terminal() && io::stdout().is_terminal() {
            return run_wizard(Path::new("."));
        }
        println!("{HELP}");
        return Ok(0);
    };
    let command = command.to_str().ok_or("invalid command")?;
    if matches!(command, "help" | "--help" | "-h") {
        println!("{HELP}");
        return Ok(0);
    }
    if matches!(command, "--version" | "-V") {
        println!("skillstencil {}", env!("CARGO_PKG_VERSION"));
        return Ok(0);
    }
    if !matches!(
        command,
        "wizard" | "connect" | "init" | "sync" | "doctor" | "validate"
    ) {
        return Err("expected wizard, connect, init, sync, doctor or validate (see --help)".into());
    }
    let can_apply = matches!(command, "connect" | "init" | "sync");
    let mut dir = None;
    let mut apply = false;
    let mut empty = false;
    let mut list_sources = false;
    let mut print_path = None;
    let mut diff_path = None;
    let mut changes_only = false;
    while let Some(arg) = args.next() {
        match arg.to_str() {
            Some("--apply") if !apply && can_apply => apply = true,
            Some("--empty") if command == "init" && !empty => empty = true,
            Some("--list") if command == "validate" && !list_sources => list_sources = true,
            Some("--changes-only") if command == "sync" && !changes_only => changes_only = true,
            Some("--print") if command == "sync" && print_path.is_none() => {
                let value = args
                    .next()
                    .and_then(|arg| arg.into_string().ok())
                    .filter(|path| !path.is_empty() && !path.starts_with('-'))
                    .ok_or("--print needs an exact planned output path (e.g. AGENTS.md)")?;
                print_path = Some(value);
            }
            Some("--diff") if command == "sync" && diff_path.is_none() => {
                let value = args
                    .next()
                    .and_then(|arg| arg.into_string().ok())
                    .filter(|path| !path.is_empty() && !path.starts_with('-'))
                    .ok_or("--diff needs an exact planned output path (e.g. AGENTS.md)")?;
                diff_path = Some(value);
            }
            Some("--root") if dir.is_none() => {
                let value = args
                    .next()
                    .filter(|arg| {
                        !arg.is_empty()
                            && !matches!(
                                arg.to_str(),
                                Some("--root" | "--apply" | "--print" | "--help" | "-h")
                            )
                            // Reserve each new option only for its own command.
                            // Other commands retain that literal root value.
                            && !matches!(
                                (command, arg.to_str()),
                                ("init", Some("--empty"))
                                    | ("sync", Some("--diff" | "--changes-only"))
                                    | ("validate", Some("--list"))
                            )
                    })
                    .ok_or(
                        "--root needs a directory (e.g. --root ./project). \
                         For a folder named like an option, use a path like ./--apply.",
                    )?;
                dir = Some(PathBuf::from(value));
            }
            Some("--help" | "-h") => {
                print_subcommand_help(command, can_apply);
                return Ok(0);
            }
            _ => return Err("unknown, duplicate, or unsupported option (see --help)".into()),
        }
    }
    if changes_only && (apply || print_path.is_some() || diff_path.is_some()) {
        return Err("--changes-only cannot combine with --apply, --print or --diff; run sync --apply separately after review".into());
    }
    if apply && print_path.is_some() {
        return Err("--print cannot combine with --apply; use sync --apply separately".into());
    }
    if diff_path.is_some() && (apply || print_path.is_some()) {
        return Err("--diff cannot combine with --print or --apply; run sync for the full preview before applying".into());
    }
    let requested = dir.unwrap_or_else(|| PathBuf::from("."));
    if command == "wizard" {
        // An explicit wizard command must not turn redirected input
        // into write consent, even when a valid root was supplied.
        if !io::stdin().is_terminal() || !io::stdout().is_terminal() {
            return Err("wizard requires interactive terminals for stdin and stdout; use skillstencil sync to preview an existing profile without interaction (keep any --root argument)".into());
        }
        return run_wizard(&requested);
    }
    if command == "connect" {
        onboarding::check_root(&requested)?;
    }
    let root = project(&requested)?;
    if command == "validate" {
        let ids = profile::validate_sources(&root)?;
        let count = ids.len();
        let mut out = io::stdout().lock();
        if list_sources {
            for id in &ids {
                writeln!(out, "skill  {id}").map_err(|e| e.to_string())?;
            }
        }
        writeln!(out, "Source profile valid: {count} listed skill(s). Generated file drift was not checked; use skillstencil doctor (keep any --root argument).")
            .and_then(|_| out.flush())
            .map_err(|e| e.to_string())?;
        return Ok(0);
    }
    if command == "connect" {
        println!("Project folder: {root:?}");
    }
    let plan = match command {
        "connect" => onboarding::connect(&root)?,
        "init" if empty => profile::init_empty(&root)?,
        "init" => profile::init(&root)?,
        _ => profile::sync(&root)?,
    };
    if let Some(path) = print_path {
        // Select from the already validated sync plan, never read an arbitrary
        // file supplied by the caller. Include no diff or status text on stdout.
        let target = plan.iter().find(|target| target.path == path).ok_or(
            "--print path is not a planned output; run skillstencil sync to list output paths",
        )?;
        let mut out = io::stdout().lock();
        out.write_all(target.new.as_bytes())
            .and_then(|_| out.flush())
            .map_err(|e| e.to_string())?;
        return Ok(0);
    }
    if let Some(path) = diff_path {
        // The entire sync plan has already been validated, including targets
        // not displayed here; the path is a selector, not a filesystem read.
        let target = plan.iter().find(|target| target.path == path).ok_or(
            "--diff path is not a planned output; run skillstencil sync to list output paths",
        )?;
        let mut out = io::stdout().lock();
        let result = (|| -> io::Result<()> {
            let label = target_label(target);
            writeln!(out, "{label}  {}", target.path)?;
            if label != "current" {
                diff(&mut out, target.old.as_deref().unwrap_or(""), &target.new)?;
            }
            writeln!(out, "Focused preview: nothing written. Run skillstencil sync (keep any --root argument) to review the full plan before using --apply.")?;
            out.flush()
        })();
        result.map_err(|e| e.to_string())?;
        return Ok(0);
    }
    if command == "doctor" {
        // The status remains a drift check; advisory compatibility notes are not failures.
        let _ = doctor::codex_notes(&root, &plan, &mut io::stderr().lock());
    }
    let mut changes = 0;
    let mut omitted = 0;
    for t in &plan {
        let label = target_label(t);
        if changes_only && label == "current" {
            omitted += 1;
            continue;
        }
        println!("{label}  {}", t.path);
        if label == "current" {
            continue;
        }
        changes += 1;
        if command != "doctor" && !apply {
            diff(
                &mut io::stdout().lock(),
                t.old.as_deref().unwrap_or(""),
                &t.new,
            )
            .map_err(|e| e.to_string())?;
        }
    }
    if changes_only {
        println!("Current files omitted: {omitted}.");
    }
    if apply {
        fs_guard::apply_plan(&root, &plan)?;
        println!("Applied {changes} file change(s).");
    } else if changes == 0 {
        if command == "init" {
            println!("No starter files to create.");
        } else {
            println!("Up to date.");
        }
    } else if command == "doctor" {
        println!("Drift: {changes} file(s). To preview, change `doctor` to `sync` in your command (e.g. `skillstencil sync`). Keep any --root argument.");
        return Ok(1);
    } else {
        println!("Preview: {changes} change(s); nothing written. Repeat with --apply to write.");
    }
    if command == "init" && (apply || changes == 0) {
        println!("Init prepares editable .skillstencil/ sources only.");
        if empty {
            println!("Edit .skillstencil/rules.md and optionally list your own skills in .skillstencil/skills.tsv before syncing.");
        }
        println!("Next: run skillstencil sync to preview AGENTS.md and CLAUDE.md. Keep any --root argument and omit --apply.");
    }
    if command == "connect" && (apply || changes == 0) {
        println!("Start a message in your agent session for this project:");
        println!("  Codex:       $skillstencil-setup Help me set up my project rules.");
        println!("  Claude Code: /skillstencil-setup Help me set up my project rules.");
    }
    Ok(0)
}

fn main() -> ExitCode {
    match run() {
        Ok(code) => ExitCode::from(code),
        Err(e) => {
            eprintln!("skillstencil: {e}");
            ExitCode::from(2)
        }
    }
}

#[cfg(test)]
mod diff_tests {
    use super::{diff, diff_hunks, DIFF_LOOKAHEAD};
    use std::io::{self, Write};

    #[test]
    fn shifted_lines_are_not_repeated_in_the_review() {
        for (old, new, expected) in [
            (
                "Top\nA\nB\nC\nOld stamp\n",
                "Top\nAdded\nA\nB\nC\nNew stamp\n",
                "  @@ from line 2 @@\n+Added\n  @@ from line 5 @@\n-Old stamp\n+New stamp\n",
            ),
            (
                "Top\nRemoved\nA\nB\nC\nOld stamp\n",
                "Top\nA\nB\nC\nNew stamp\n",
                "  @@ from line 2 @@\n-Removed\n  @@ from line 6 @@\n-Old stamp\n+New stamp\n",
            ),
            ("A\n", "A\nAdded\n", "  @@ from line 2 @@\n+Added\n"),
            ("", "New\n", "  @@ from line 1 @@\n+New\n"),
        ] {
            let mut out = Vec::new();
            diff(&mut out, old, new).unwrap();
            assert_eq!(String::from_utf8(out).unwrap(), expected);
        }
    }

    #[test]
    fn repeated_anchor_does_not_displace_an_immediate_aligned_replacement() {
        let mut out = Vec::new();
        diff(
            &mut out,
            "Top\nOld\nRepeat\nOld\nRepeat\nOld stamp\n",
            "Top\nNew\nRepeat\nOld\nRepeat\nNew stamp\n",
        )
        .unwrap();
        assert_eq!(
            String::from_utf8(out).unwrap(),
            "  @@ from line 2 @@\n-Old\n+New\n  @@ from line 6 @@\n-Old stamp\n+New stamp\n"
        );
    }

    // Independently reconstruct the new text from original-coordinate hunks
    // and the old text. This tests exact bytes, not just displayed line text.
    fn assert_reconstructs(old: &str, new: &str) {
        let old_lines: Vec<_> = old.split_inclusive('\n').collect();
        let mut cursor = 0;
        let mut rebuilt = String::new();
        diff_hunks(old, new, |line, removed, added| {
            let start = line - 1;
            assert!(start >= cursor && start + removed.len() <= old_lines.len());
            assert_eq!(removed, &old_lines[start..start + removed.len()]);
            for equal in &old_lines[cursor..start] {
                rebuilt.push_str(equal);
            }
            for changed in added {
                rebuilt.push_str(changed);
            }
            cursor = start + removed.len();
            Ok(())
        })
        .unwrap();
        for equal in &old_lines[cursor..] {
            rebuilt.push_str(equal);
        }
        assert_eq!(rebuilt, new);
    }

    #[test]
    fn bounded_diff_hunks_reconstruct_random_and_repeated_lines() {
        fn next(seed: &mut u64) -> usize {
            *seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1);
            (*seed >> 32) as usize
        }
        fn text(seed: &mut u64) -> String {
            let lines = ["", "a", "b", "same", "한글", "🙂", "same"];
            let count = next(seed) % 45;
            let mut output = String::new();
            for index in 0..count {
                output.push_str(lines[next(seed) % lines.len()]);
                if index + 1 != count || next(seed) % 3 != 0 {
                    output.push_str(if next(seed) % 2 == 0 { "\n" } else { "\r\n" });
                }
            }
            output
        }
        let mut seed = 23;
        for _ in 0..1600 {
            let old = text(&mut seed);
            let new = text(&mut seed);
            assert_reconstructs(&old, &new);
        }

        let anchors = "one\ntwo\nthree\none\ntwo\nthree\n";
        for n in [1, DIFF_LOOKAHEAD, DIFF_LOOKAHEAD + 1] {
            let shifted = format!("{}{}stamp new\n", "inserted\n".repeat(n), anchors);
            let normal = format!("{anchors}stamp old\n");
            assert_reconstructs(&normal, &shifted);
            assert_reconstructs(&shifted, &normal);
        }
        // Maximum-sized ordinary files, no anchors in one pair; repeated
        // anchors and changed final line in another.
        let old = "a\n".repeat(128 * 1024);
        let new = "b\n".repeat(128 * 1024);
        assert_reconstructs(&old, &new);
        let repeated = "same\r\n".repeat(40000);
        assert_reconstructs(
            &format!("old start\n{repeated}old end"),
            &format!("insert\nold start\n{repeated}new end\n"),
        );
    }

    #[test]
    fn bounded_diff_propagates_output_failure() {
        struct Limited(usize);
        impl Write for Limited {
            fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
                if self.0 == 0 {
                    return Err(io::Error::new(io::ErrorKind::BrokenPipe, "fixture"));
                }
                let len = bytes.len().min(self.0);
                self.0 -= len;
                Ok(len)
            }

            fn flush(&mut self) -> io::Result<()> {
                Ok(())
            }
        }
        let error = diff(
            &mut Limited(30),
            "Top\nA\nB\nC\nOld stamp\n",
            "Top\nAdded\nA\nB\nC\nNew stamp\n",
        )
        .unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::BrokenPipe);
    }

    #[test]
    fn mixed_line_endings_are_visible_without_printing_carriage_returns() {
        for (old, new, expected) in [
            (
                "keep\nDemo\r\n",
                "keep\nDemo\n",
                "  @@ from line 2 @@\n-Demo\n  (line ending: CRLF)\n+Demo\n  (line ending: LF)\n",
            ),
            (
                "keep\nDemo\n",
                "keep\nDemo\r\n",
                "  @@ from line 2 @@\n-Demo\n  (line ending: LF)\n+Demo\n  (line ending: CRLF)\n",
            ),
            (
                "\u{feff}한글  \r\nlast\t",
                "\u{feff}한글  \nlast\t\r\n",
                "  @@ from line 1 @@\n-\u{feff}한글  \n  (line ending: CRLF)\n  (trailing spaces: 2)\n-last\t\n  (no final newline)\n  (trailing tabs: 1)\n+\u{feff}한글  \n  (line ending: LF)\n  (trailing spaces: 2)\n+last\t\n  (line ending: CRLF)\n  (trailing tabs: 1)\n",
            ),
            (
                "old\r\n",
                "new\r\n",
                "  @@ from line 1 @@\n-old\n+new\n",
            ),
            (
                "old\n",
                "new\n",
                "  @@ from line 1 @@\n-old\n+new\n",
            ),
        ] {
            let mut out = Vec::new();
            diff(&mut out, old, new).unwrap();
            assert_eq!(String::from_utf8(out).unwrap(), expected);
        }
    }

    #[test]
    fn trailing_whitespace_counts_are_visible_in_changed_rows_only() {
        for (old, new, expected) in [
            (
                "keep  \nRun tests.  \nRecord results.\n",
                "keep  \nRun tests.\nRecord results.\n",
                "  @@ from line 2 @@\n-Run tests.  \n  (trailing spaces: 2)\n+Run tests.\n",
            ),
            (
                "\tword and  text\t",
                "\tword and  text \t \r\n",
                "  @@ from line 1 @@\n-\tword and  text\t\n  (no final newline)\n  (trailing tabs: 1)\n+\tword and  text \t \n  (trailing spaces: 2, tabs: 1)\n",
            ),
            (
                "a\tb\n", "  c  d\n",
                "  @@ from line 1 @@\n-a\tb\n+  c  d\n",
            ),
            (
                "x \t\n", "x\t \n",
                "  @@ from line 1 @@\n-x \t\n  (trailing spaces: 1, tabs: 1)\n+x\t \n  (trailing spaces: 1, tabs: 1)\n",
            ),
            (
                " \t\n", "\n",
                "  @@ from line 1 @@\n- \t\n  (trailing spaces: 1, tabs: 1)\n+\n",
            ),
        ] {
            let mut out = Vec::new();
            diff(&mut out, old, new).unwrap();
            assert_eq!(String::from_utf8(out).unwrap(), expected);
        }

        // Count even a long trailing suffix without an extra byte per space
        // or tab, and preserve the exact raw diff row.
        let suffix = " \t".repeat(32 * 1024);
        let old = format!("x{suffix}\n");
        let mut out = Vec::new();
        diff(&mut out, &old, "x\n").unwrap();
        assert_eq!(
            String::from_utf8(out).unwrap(),
            format!(
                "  @@ from line 1 @@\n-x{suffix}\n  (trailing spaces: 32768, tabs: 32768)\n+x\n"
            )
        );
    }

    #[test]
    fn separated_edits_keep_old_line_numbers_and_final_newline_annotations() {
        let mut out = Vec::new();
        diff(
            &mut out,
            "keep\r\nold\r\nkeep\r\nold tail",
            "keep\r\nnew\r\nkeep\r\nnew tail\r\nadded tail\r\n",
        )
        .unwrap();
        assert_eq!(
            String::from_utf8(out).unwrap(),
            "  @@ from line 2 @@\n-old\n+new\n  @@ from line 4 @@\n-old tail\n  (no final newline)\n+new tail\n+added tail\n"
        );
    }
}
