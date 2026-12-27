use std::{
    fs, io,
    path::{Path, PathBuf},
    process::{Command, Output},
    sync::atomic::{AtomicUsize, Ordering},
    time::{SystemTime, UNIX_EPOCH},
};

static NEXT: AtomicUsize = AtomicUsize::new(0);
const CREATE_ATTEMPTS: usize = 64;

struct Fixture(PathBuf);

impl Fixture {
    fn new() -> Self {
        let stamp = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let parent = std::env::temp_dir().canonicalize().unwrap();
        Self::create_at(&parent, stamp, &NEXT).unwrap()
    }

    fn create_at(parent: &Path, stamp: u128, next: &AtomicUsize) -> io::Result<Self> {
        // Allocate exclusively; never reuse or remove an earlier fixture.
        for _ in 0..CREATE_ATTEMPTS {
            let id = next.fetch_add(1, Ordering::Relaxed);
            let root = parent.join(format!(
                "skillstencil-wizard-root-{}-{stamp}-{id}",
                std::process::id()
            ));
            match fs::create_dir(&root) {
                Ok(()) => return Ok(Self(root)),
                Err(error) if error.kind() == io::ErrorKind::AlreadyExists => continue,
                Err(error) => return Err(error),
            }
        }
        Err(io::Error::new(
            io::ErrorKind::AlreadyExists,
            "could not allocate a unique wizard root test directory",
        ))
    }

    fn run(&self, args: &[&str]) -> Output {
        Command::new(env!("CARGO_BIN_EXE_skillstencil"))
            .current_dir(&self.0)
            .args(args)
            .output()
            .unwrap()
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        fs::remove_dir_all(&self.0).unwrap();
    }
}

fn assert_empty(dir: &Path) {
    assert_eq!(fs::read_dir(dir).unwrap().count(), 0, "{dir:?}");
}

#[test]
fn explicit_wizard_help_describes_consent_and_requires_no_project() {
    let f = Fixture::new();
    let general = f.run(&["--help"]);
    assert!(general.status.success());
    let general = String::from_utf8(general.stdout).unwrap();
    assert!(general.contains("skillstencil wizard [--root DIR]"));
    assert!(general.contains("Preview commands write only with --apply"));
    assert!(general.contains("interactive wizard requires a separate yes answer"));
    for help_flag in ["--help", "-h"] {
        let out = f.run(&["wizard", "--root", "missing project", help_flag]);
        assert_eq!(out.status.code(), Some(0), "{out:?}");
        assert!(out.stderr.is_empty());
        let help = String::from_utf8(out.stdout).unwrap();
        assert_eq!(
            help.lines().next(),
            Some("Usage: skillstencil wizard [--root DIR]")
        );
        assert!(help.contains("Both stdin and stdout must be terminals"));
        assert!(help.contains("then answer y to write"));
        assert!(help.contains("without .. or linked aliases"));
        assert!(!help.contains("--apply"));
        assert!(!help.contains("--print"));
        assert!(!help.contains("--json"));
        assert!(!help.contains("--empty"));
        assert!(!help.contains("--diff"));
    }
    assert_empty(&f.0);
}

#[test]
fn explicit_wizard_never_prompts_or_writes_without_two_terminals() {
    let f = Fixture::new();
    let project = f.0.join("팀 project");
    fs::create_dir(&project).unwrap();
    for args in [
        vec!["wizard"],
        vec!["wizard", "--root", "팀 project"],
        vec!["wizard", "--root", "missing project"],
        vec!["wizard", "--root", project.to_str().unwrap()],
    ] {
        let out = f.run(&args);
        assert_eq!(out.status.code(), Some(2), "{args:?}: {out:?}");
        assert!(out.stdout.is_empty(), "{args:?}: {out:?}");
        assert!(String::from_utf8_lossy(&out.stderr)
            .contains("requires interactive terminals for stdin and stdout"));
        assert_empty(&project);
        assert_eq!(fs::read_dir(&f.0).unwrap().count(), 1);
    }
    // The original bare noninteractive invocation still succeeds with help.
    let bare = f.run(&[]);
    assert_eq!(bare.status.code(), Some(0));
    assert!(String::from_utf8_lossy(&bare.stdout).contains("Usage:"));
    assert!(bare.stderr.is_empty());
    assert_empty(&project);
}

#[test]
fn wizard_options_are_interactive_only_and_reserved_root_values_do_not_run() {
    let f = Fixture::new();
    for name in [
        "--apply", "--print", "--root", "--help", "-h", "--json", "--empty", "--diff",
    ] {
        fs::create_dir(f.0.join(name)).unwrap();
    }
    for args in [
        vec!["wizard", "--root"],
        vec!["wizard", "--root", ""],
        vec!["wizard", "--root", "--apply"],
        vec!["wizard", "--root", "--print"],
        vec!["wizard", "--root", "--root"],
        vec!["wizard", "--root", "--help"],
        vec!["wizard", "--root", "-h"],
    ] {
        let out = f.run(&args);
        assert_eq!(out.status.code(), Some(2), "{args:?}: {out:?}");
        assert!(out.stdout.is_empty());
        assert!(String::from_utf8_lossy(&out.stderr).contains("--root needs a directory"));
    }
    for args in [
        vec!["wizard", "--apply"],
        vec!["wizard", "--print", "AGENTS.md"],
        vec!["wizard", "--json"],
        vec!["wizard", "--empty"],
        vec!["wizard", "--diff", "AGENTS.md"],
        vec!["wizard", "--root", ".", "--root", "."],
        vec!["wizard", "project"],
    ] {
        let out = f.run(&args);
        assert_eq!(out.status.code(), Some(2), "{args:?}: {out:?}");
        assert!(out.stdout.is_empty());
        assert!(String::from_utf8_lossy(&out.stderr).contains("unsupported option"));
    }
    // Paths that look like flags can still be supplied explicitly, as for
    // other commands. Nonterminal execution stops before accessing them.
    for name in [
        "--apply", "--print", "--root", "--help", "-h", "--json", "--empty", "--diff",
    ] {
        let path = format!("./{name}");
        let out = f.run(&["wizard", "--root", &path]);
        assert_eq!(out.status.code(), Some(2));
        assert!(String::from_utf8_lossy(&out.stderr).contains("requires interactive terminals"));
        assert_empty(&f.0.join(name));
    }
    // These are not wizard options and remain bare literal directory
    // values. --json is not added by this change; --empty/--diff remain
    // flags of init/sync respectively, never of the wizard.
    for name in ["--json", "--empty", "--diff"] {
        let out = f.run(&["wizard", "--root", name]);
        assert_eq!(out.status.code(), Some(2));
        assert!(out.stdout.is_empty());
        assert!(String::from_utf8_lossy(&out.stderr).contains("requires interactive terminals"));
        assert_empty(&f.0.join(name));
    }
    assert_eq!(fs::read_dir(&f.0).unwrap().count(), 8);
}

#[test]
fn wizard_option_does_not_change_noninteractive_scoped_options_or_roots() {
    let f = Fixture::new();
    for name in ["--diff", "--empty"] {
        fs::create_dir(f.0.join(name)).unwrap();
    }
    let chosen = f.run(&["init", "--empty", "--root", "--diff", "--apply"]);
    assert_eq!(chosen.status.code(), Some(0), "{chosen:?}");
    let chosen = f.run(&["init", "--empty", "--root", "./--empty", "--apply"]);
    assert_eq!(chosen.status.code(), Some(0), "{chosen:?}");
    let literal = f.run(&["sync", "--root", "--empty", "--diff", "AGENTS.md"]);
    let explicit = f.run(&["sync", "--root", "./--empty", "--diff", "AGENTS.md"]);
    assert_eq!(literal.status.code(), Some(0));
    assert_eq!(literal.stdout, explicit.stdout);
    assert_eq!(literal.stderr, explicit.stderr);
    let output = String::from_utf8(literal.stdout).unwrap();
    assert!(output.starts_with("create   AGENTS.md\n"));
    assert!(output.contains("Focused preview: nothing written."));
    for name in ["--diff", "--empty"] {
        let root = f.0.join(name);
        assert_eq!(
            fs::read(root.join(".skillstencil/rules.md")).unwrap(),
            b"# Project rules\n"
        );
        assert!(!root.join("AGENTS.md").exists());
        let command = f.run(&["doctor", "--root", name]);
        let explicit = format!("./{name}");
        let comparison = f.run(&["doctor", "--root", &explicit]);
        assert_eq!(command.status.code(), Some(1));
        assert_eq!(command.stdout, comparison.stdout);
        assert_eq!(command.stderr, comparison.stderr);
    }
    let init_help = String::from_utf8(f.run(&["init", "--help"]).stdout).unwrap();
    let sync_help = String::from_utf8(f.run(&["sync", "--help"]).stdout).unwrap();
    assert!(init_help.contains("--empty") && !init_help.contains("--diff"));
    assert!(sync_help.contains("--diff") && !sync_help.contains("--empty"));
    assert!(!f.0.join(".skillstencil").exists());
}

#[test]
fn fixture_allocator_retries_existing_directory_without_reusing_it() {
    let parent = Fixture::new();
    let stamp = 42;
    let next = AtomicUsize::new(0);
    let occupied: Vec<_> = (0..CREATE_ATTEMPTS)
        .map(|_| Fixture::create_at(&parent.0, stamp, &next).unwrap())
        .collect();
    let sentinel = occupied[0].0.join("sentinel.txt");
    fs::write(&sentinel, b"Keep occupied bytes.").unwrap();
    let retry = AtomicUsize::new(0);
    let error = Fixture::create_at(&parent.0, stamp, &retry).err().unwrap();
    assert_eq!(error.kind(), io::ErrorKind::AlreadyExists);
    assert_eq!(retry.load(Ordering::Relaxed), CREATE_ATTEMPTS);
    assert_eq!(fs::read(&sentinel).unwrap(), b"Keep occupied bytes.");
    let fresh = Fixture::create_at(&parent.0, stamp, &retry).unwrap();
    assert!(occupied.iter().all(|f| f.0 != fresh.0));
    drop(fresh);
    let retry = AtomicUsize::new(0);
    let error = Fixture::create_at(&parent.0.join("missing"), stamp, &retry)
        .err()
        .unwrap();
    assert_eq!(error.kind(), io::ErrorKind::NotFound);
    assert_eq!(retry.load(Ordering::Relaxed), 1);
    assert_eq!(fs::read(&sentinel).unwrap(), b"Keep occupied bytes.");
}
