#![cfg(windows)]

use std::{
    fs,
    path::{Path, PathBuf},
    process::{Command, Output},
    time::{SystemTime, UNIX_EPOCH},
};

struct Workspace(PathBuf);

impl Workspace {
    fn new() -> Self {
        let timestamp = SystemTime::now().duration_since(UNIX_EPOCH).unwrap();
        let path = std::env::temp_dir().join(format!(
            "skillstencil-junction-{}-{}",
            std::process::id(),
            timestamp.as_nanos()
        ));
        fs::create_dir(&path).unwrap();
        Self(path)
    }

    fn junction(folder: &Path, link: &str, target: &str) -> Junction {
        // Junction creation does not need elevation or Windows Developer Mode.
        // All cmd tokens are fixed literals; the temp path is passed as the cwd.
        let status = Command::new("cmd.exe")
            .current_dir(folder)
            .args(["/d", "/c", "mklink", "/J", link, target])
            .output()
            .unwrap();
        assert!(
            status.status.success(),
            "mklink /J: {:?} {:?}",
            String::from_utf8_lossy(&status.stdout),
            String::from_utf8_lossy(&status.stderr)
        );
        let path = folder.join(link);
        use std::os::windows::fs::MetadataExt;
        const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x400;
        assert_ne!(
            fs::symlink_metadata(&path).unwrap().file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT,
            0
        );
        Junction(path)
    }
}

impl Drop for Workspace {
    fn drop(&mut self) {
        fs::remove_dir_all(&self.0).unwrap();
    }
}

struct Junction(PathBuf);

impl Drop for Junction {
    fn drop(&mut self) {
        // Remove the junction by name before deleting the disposable workspace.
        fs::remove_dir(&self.0).unwrap();
    }
}

fn cli(root: &Path, command: &str) -> Output {
    Command::new(env!("CARGO_BIN_EXE_skillstencil"))
        .args([command, "--apply", "--root"])
        .arg(root)
        .output()
        .unwrap()
}

#[test]
fn connect_rejects_junctions_in_project_root_and_output_paths() {
    let workspace = Workspace::new();
    let outside = workspace.0.join("outside");
    let nested = outside.join("nested");
    fs::create_dir_all(&nested).unwrap();
    fs::write(nested.join("sentinel.txt"), "outside the project").unwrap();

    let root_alias = Workspace::junction(&workspace.0, "alias", "outside");
    let linked_root = root_alias.0.join("nested");
    assert_eq!(
        fs::read_to_string(linked_root.join("sentinel.txt")).unwrap(),
        "outside the project"
    );
    let output = cli(&linked_root, "connect");
    assert_eq!(output.status.code(), Some(2));
    assert!(String::from_utf8_lossy(&output.stderr).contains("is linked"));

    let project = workspace.0.join("project");
    let agent_target = outside.join("agent-target");
    fs::create_dir_all(&project).unwrap();
    fs::create_dir(&agent_target).unwrap();
    let _output_alias = Workspace::junction(&project, ".claude", r"..\outside\agent-target");
    let output = cli(&project, "connect");
    assert_eq!(output.status.code(), Some(2));
    assert!(String::from_utf8_lossy(&output.stderr).contains("reparse points"));
    assert!(!project.join(".agents").exists());
    assert_eq!(fs::read_dir(&agent_target).unwrap().count(), 0);
    assert_eq!(fs::read_dir(&nested).unwrap().count(), 1);
}

#[test]
fn all_commands_reject_a_final_root_junction_with_trailing_separators() {
    let workspace = Workspace::new();
    let project = workspace.0.join("project");
    fs::create_dir(&project).unwrap();
    let alias = Workspace::junction(&workspace.0, "alias", "project");
    for suffix in ["", "\\", "\\."] {
        let mut spelling = alias.0.as_os_str().to_owned();
        spelling.push(suffix);
        for command in ["init", "connect"] {
            let out = cli(Path::new(&spelling), command);
            assert_eq!(out.status.code(), Some(2), "{command} {suffix:?}: {out:?}");
            assert!(out.stdout.is_empty());
            assert!(!project.join(".skillstencil").exists());
            assert!(!project.join(".agents").exists());
            assert!(!project.join(".claude").exists());
        }
    }
    let init = cli(&project, "init");
    assert!(init.status.success(), "{init:?}");
    for suffix in ["", "\\", "\\."] {
        let mut spelling = alias.0.as_os_str().to_owned();
        spelling.push(suffix);
        let out = cli(Path::new(&spelling), "sync");
        assert_eq!(out.status.code(), Some(2), "{suffix:?}: {out:?}");
        let out = Command::new(env!("CARGO_BIN_EXE_skillstencil"))
            .args(["doctor", "--root"])
            .arg(&spelling)
            .output()
            .unwrap();
        assert_eq!(out.status.code(), Some(2), "{suffix:?}: {out:?}");
        assert!(!project.join("AGENTS.md").exists());
        assert!(!project.join("CLAUDE.md").exists());
        assert!(!project.join(".agents").exists());
        assert!(!project.join(".claude").exists());
        assert!(!project.join(".skillstencil/generated.tsv").exists());
    }
}

#[test]
fn verbatim_root_spelling_does_not_hide_a_final_junction() {
    let workspace = Workspace::new();
    let project = workspace.0.join("project");
    fs::create_dir(&project).unwrap();
    let _alias = Workspace::junction(&workspace.0, "alias", "project");

    // Canonicalize only the real containing directory, then append the
    // junction name. Canonicalizing the junction itself hides the alias.
    let base = workspace.0.canonicalize().unwrap();
    let alias = base.join("alias");
    assert!(matches!(
        alias.components().next(),
        Some(std::path::Component::Prefix(prefix)) if prefix.kind().is_verbatim()
    ));
    for suffix in ["", "\\", "\\."] {
        let mut spelling = alias.as_os_str().to_owned();
        spelling.push(suffix);
        let out = cli(Path::new(&spelling), "init");
        assert_eq!(out.status.code(), Some(2), "{suffix:?}: {out:?}");
        assert!(
            String::from_utf8_lossy(&out.stderr).contains("not a symlink or reparse point"),
            "{suffix:?}: {out:?}"
        );
        assert!(out.stdout.is_empty());
        assert!(!project.join(".skillstencil").exists());
    }
    let direct = cli(&base.join("project"), "init");
    assert!(direct.status.success(), "{direct:?}");
    assert!(project.join(".skillstencil/rules.md").is_file());
}
