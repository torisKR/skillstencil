use std::{
    fs,
    path::{Path, PathBuf},
    process::{Command, Output},
    sync::atomic::{AtomicUsize, Ordering},
};

static NEXT: AtomicUsize = AtomicUsize::new(0);
const OPTION_NAMED_FOLDERS: [&str; 4] = ["--apply", "--help", "-h", "--root"];

struct Fixture(PathBuf);

impl Fixture {
    fn new() -> Self {
        let root = std::env::temp_dir().canonicalize().unwrap().join(format!(
            "skillstencil-root-option-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        fs::create_dir(&root).unwrap();
        Self(root)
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
fn root_rejects_a_missing_folder_value_before_planning_any_changes() {
    let f = Fixture::new();
    for name in OPTION_NAMED_FOLDERS {
        fs::create_dir(f.0.join(name)).unwrap();
    }
    for command in ["init", "connect", "sync", "doctor"] {
        for value in OPTION_NAMED_FOLDERS
            .into_iter()
            .map(Some)
            .chain([Some(""), None])
        {
            let mut args = vec![command, "--root"];
            args.extend(value);
            let out = f.run(&args);
            let err = String::from_utf8_lossy(&out.stderr);
            assert_eq!(out.status.code(), Some(2), "{args:?}: {out:?}");
            assert!(out.stdout.is_empty(), "{args:?}: {out:?}");
            assert!(err.contains("--root needs a directory"), "{args:?}: {err}");
        }
    }
    let out = f.run(&["init", "--root", "--apply", "--apply"]);
    assert_eq!(out.status.code(), Some(2), "{out:?}");
    assert!(out.stdout.is_empty(), "{out:?}");
    assert!(String::from_utf8_lossy(&out.stderr).contains("--root needs a directory"));
    assert_eq!(
        fs::read_dir(&f.0).unwrap().count(),
        OPTION_NAMED_FOLDERS.len()
    );
    for name in OPTION_NAMED_FOLDERS {
        assert_empty(&f.0.join(name));
    }
}

#[test]
fn literal_folder_paths_and_ordinary_help_keep_working() {
    let f = Fixture::new();
    for name in OPTION_NAMED_FOLDERS
        .into_iter()
        .chain(["--other", "한국어 프로젝트"])
    {
        let target = f.0.join(name);
        fs::create_dir(&target).unwrap();
        let explicit = format!("./{name}");
        let shown_path = if OPTION_NAMED_FOLDERS.contains(&name) {
            &explicit
        } else {
            name
        };
        let preview = f.run(&["init", "--root", shown_path]);
        assert!(preview.status.success(), "{preview:?}");
        assert!(String::from_utf8_lossy(&preview.stdout).contains("nothing written"));
        assert_empty(&target);
    }

    let applied = f.run(&["init", "--root", "./--apply", "--apply"]);
    assert!(applied.status.success(), "{applied:?}");
    assert!(f.0.join("--apply/.skillstencil/rules.md").is_file());
    assert!(!f.0.join(".skillstencil").exists());

    let help = f.run(&["sync", "--help"]);
    assert!(help.status.success(), "{help:?}");
    assert!(String::from_utf8_lossy(&help.stdout).contains("Usage: skillstencil sync"));
}

#[cfg(unix)]
#[test]
fn final_root_symlink_is_rejected_with_or_without_trailing_components() {
    use std::os::unix::fs::symlink;
    let f = Fixture::new();
    let real = f.0.join("real");
    fs::create_dir(&real).unwrap();
    symlink(&real, f.0.join("alias")).unwrap();
    let spellings = ["alias", "alias/", "alias/.", "./alias//./.", "alias//"];
    for spelling in spellings {
        for apply in [false, true] {
            let mut args = vec!["init", "--root", spelling];
            if apply {
                args.push("--apply");
            }
            let out = f.run(&args);
            assert_eq!(out.status.code(), Some(2), "{args:?}: {out:?}");
            assert!(String::from_utf8_lossy(&out.stderr).contains("not a symlink"));
            assert!(out.stdout.is_empty());
            assert_empty(&real);
        }
    }
    let initialized = f.run(&["init", "--root", "real", "--apply"]);
    assert!(initialized.status.success(), "{initialized:?}");
    for spelling in spellings {
        for args in [
            vec!["sync", "--root", spelling],
            vec!["sync", "--root", spelling, "--apply"],
            vec!["doctor", "--root", spelling],
        ] {
            let out = f.run(&args);
            assert_eq!(out.status.code(), Some(2), "{args:?}: {out:?}");
            assert!(String::from_utf8_lossy(&out.stderr).contains("not a symlink"));
            assert!(out.stdout.is_empty());
            assert!(!real.join("AGENTS.md").exists());
            assert!(!real.join("CLAUDE.md").exists());
            assert!(!real.join(".agents").exists());
            assert!(!real.join(".claude").exists());
            assert!(!real.join(".skillstencil/generated.tsv").exists());
        }
    }
}

#[test]
fn ordinary_root_trailing_components_and_parent_selection_still_work() {
    let f = Fixture::new();
    let target = f.0.join("project");
    fs::create_dir_all(target.join("nested")).unwrap();
    let sep = std::path::MAIN_SEPARATOR;
    for spelling in [
        format!("project{sep}"),
        format!("project{sep}."),
        format!("project{sep}nested{sep}.."),
    ] {
        let out = f.run(&["init", "--root", &spelling]);
        assert!(out.status.success(), "{spelling:?}: {out:?}");
        assert!(String::from_utf8_lossy(&out.stdout).contains("nothing written"));
        assert!(!target.join(".skillstencil").exists());
        assert!(!target.join("nested/.skillstencil").exists());
    }
    let spelling = format!("project{sep}nested{sep}..");
    let applied = f.run(&["init", "--root", &spelling, "--apply"]);
    assert!(applied.status.success(), "{applied:?}");
    assert!(target.join(".skillstencil/rules.md").is_file());
    assert!(!target.join("nested/.skillstencil").exists());
}
