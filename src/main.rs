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

Optional commands for automation and agent-assisted setup:
Usage: skillstencil <connect|init|sync> [--root DIR] [--apply]
       skillstencil doctor [--root DIR]

  connect  Preview project-local setup skill files.
  init     Preview editable starter files in .skillstencil/.
  sync     Preview generated rules and skills.
  doctor   Check for drift without writing. Exit 1 means drift.

Run skillstencil <command> --help for details. Subcommands use the current
directory unless --root is specified, and never write files without --apply.
Conflicts or invalid inputs exit 2. SkillStencil does not launch agents, sign in,
use the network, or access user-wide settings.";

fn print_subcommand_help(command: &str, can_apply: bool) {
    let detail = match command {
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
        _ => unreachable!("subcommand was validated before parsing its options"),
    };
    let apply_usage = if can_apply { " [--apply]" } else { "" };
    println!(
        "Usage: skillstencil {command} [--root DIR]{apply_usage}\n\n{detail}\n\n\
         Options:\n  --root DIR  Use this project folder instead of the current directory."
    );
    if can_apply {
        println!("  --apply     Write planned changes. Omit to preview without writing.");
    }
    println!("  -h, --help  Show help for this command.");
}

#[derive(PartialEq, Eq)]
struct Target {
    path: String,
    old: Option<String>,
    new: String,
}

fn diff(out: &mut impl Write, old: &str, new: &str) -> io::Result<()> {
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
    // A changed marker and an appended rule bracket the unchanged rule body.
    // Split at aligned equal lines without a quadratic full-file diff.
    let mut start = 0;
    for (i, (left, right)) in a.iter().zip(b).enumerate() {
        if left == right {
            if start < i {
                diff_hunk(out, p + start + 1, &a[start..i], &b[start..i])?;
            }
            start = i + 1;
        }
    }
    if start < a.len() || start < b.len() {
        diff_hunk(out, p + start + 1, &a[start..], &b[start..])?;
    }
    Ok(())
}

fn diff_hunk(out: &mut impl Write, line: usize, old: &[&str], new: &[&str]) -> io::Result<()> {
    writeln!(out, "  @@ from line {line} @@")?;
    for (prefix, lines) in [('-', old), ('+', new)] {
        for line in lines {
            writeln!(
                out,
                "{prefix}{}",
                line.trim_end_matches('\n').trim_end_matches('\r')
            )?;
            if !line.ends_with('\n') {
                writeln!(out, "  (no final newline)")?;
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

fn run() -> Result<u8, String> {
    let mut args = env::args_os().skip(1);
    let Some(command) = args.next() else {
        if io::stdin().is_terminal() && io::stdout().is_terminal() {
            onboarding::check_root(Path::new("."))?;
            let root = project(Path::new("."))?;
            return wizard::run(&root, io::stdin().lock(), io::stdout().lock());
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
    if !matches!(command, "connect" | "init" | "sync" | "doctor") {
        return Err("expected connect, init, sync or doctor (see --help)".into());
    }
    let can_apply = command != "doctor";
    let mut dir = None;
    let mut apply = false;
    while let Some(arg) = args.next() {
        match arg.to_str() {
            Some("--apply") if !apply && can_apply => apply = true,
            Some("--root") if dir.is_none() => {
                let value = args
                    .next()
                    .filter(|arg| {
                        !arg.is_empty()
                            && !matches!(arg.to_str(), Some("--root" | "--apply" | "--help" | "-h"))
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
    let requested = dir.unwrap_or_else(|| PathBuf::from("."));
    if command == "connect" {
        onboarding::check_root(&requested)?;
    }
    let root = project(&requested)?;
    if command == "connect" {
        println!("Project folder: {root:?}");
    }
    let plan = match command {
        "connect" => onboarding::connect(&root)?,
        "init" => profile::init(&root)?,
        _ => profile::sync(&root)?,
    };
    if command == "doctor" {
        // The status remains a drift check; advisory compatibility notes are not failures.
        let _ = doctor::codex_notes(&root, &plan, &mut io::stderr().lock());
    }
    let mut changes = 0;
    for t in &plan {
        if t.old.as_deref() == Some(t.new.as_str()) {
            println!("current  {}", t.path);
            continue;
        }
        changes += 1;
        println!(
            "{}  {}",
            if t.old.is_none() {
                "create "
            } else {
                "update "
            },
            t.path
        );
        if command != "doctor" && !apply {
            diff(
                &mut io::stdout().lock(),
                t.old.as_deref().unwrap_or(""),
                &t.new,
            )
            .map_err(|e| e.to_string())?;
        }
    }
    if apply {
        for t in &plan {
            if t.old.as_deref() != Some(t.new.as_str()) {
                fs_guard::write(&root, &t.path, t.old.as_deref(), &t.new)?;
            }
        }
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
    use super::diff;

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
