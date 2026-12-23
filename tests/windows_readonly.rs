//! Verify that a Windows read-only output does not strand an own temporary
//! file in the skill folder, making explicit user recovery impossible.
#![cfg(windows)]

use std::{
    ffi::OsString,
    fs, io,
    os::windows::fs::MetadataExt,
    path::{Path, PathBuf},
    process::{Command, Output},
    time::{SystemTime, UNIX_EPOCH},
};

const SKILL_FOLDER: &str = ".agents/skills/review-patch";
const SOURCE: &str = ".skillstencil/skills/review-patch.md";
const OTHER: &str = ".claude/skills/review-patch/SKILL.md";

struct Workspace(PathBuf);

impl Workspace {
    fn new() -> Self {
        let stamp = SystemTime::now().duration_since(UNIX_EPOCH).unwrap();
        let path = std::env::temp_dir().canonicalize().unwrap().join(format!(
            "skillstencil-readonly-{}-{}",
            std::process::id(),
            stamp.as_nanos()
        ));
        fs::create_dir(&path).unwrap();
        Self(path)
    }
}

impl Drop for Workspace {
    fn drop(&mut self) {
        // Rust 1.85 cannot remove a read-only Windows file directly. Clear
        // this fixture's deliberately set attribute (including any stranded
        // temporary file) so even a failed test leaves no fixture behind.
        if let Err(err) = self.cleanup() {
            if std::thread::panicking() {
                eprintln!("failed to clean disposable fixture {:?}: {err}", self.0);
            } else {
                panic!("failed to clean disposable fixture {:?}: {err}", self.0);
            }
        }
    }
}

impl Workspace {
    fn cleanup(&self) -> io::Result<()> {
        if let Ok(entries) = fs::read_dir(self.0.join(SKILL_FOLDER)) {
            for entry in entries {
                let path = entry?.path();
                let md = fs::symlink_metadata(&path)?;
                // Only plain files inside this test's own direct folder.
                if md.is_file() && md.file_attributes() & 0x400 == 0 {
                    let mut permissions = md.permissions();
                    if permissions.readonly() {
                        permissions.set_readonly(false);
                        fs::set_permissions(path, permissions)?;
                    }
                }
            }
        }
        fs::remove_dir_all(&self.0)
    }
}

fn run(root: &Path, args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_skillstencil"))
        .args(args)
        .arg("--root")
        .arg(root)
        .output()
        .unwrap()
}

#[test]
fn readonly_skill_update_refuses_without_stranding_an_own_temp_file() {
    let workspace = Workspace::new();
    let project = &workspace.0;
    for args in [&["init", "--apply"][..], &["sync", "--apply"]] {
        let out = run(project, args);
        assert!(out.status.success(), "{args:?}: {out:?}");
    }
    let folder = project.join(SKILL_FOLDER);
    let target = folder.join("SKILL.md");
    let original = fs::read(&target).unwrap();
    let original_other = fs::read(project.join(OTHER)).unwrap();
    let mut permissions = fs::metadata(&target).unwrap().permissions();
    permissions.set_readonly(true);
    fs::set_permissions(&target, permissions).unwrap();
    fs::write(project.join(SOURCE), "Check the refreshed Windows notes.\n").unwrap();

    let attempted = run(project, &["sync", "--apply"]);
    let after = fs::read(&target).unwrap();
    let after_readonly = fs::metadata(&target).unwrap().permissions().readonly();
    let after_other = fs::read(project.join(OTHER)).unwrap();
    let entries: Vec<OsString> = fs::read_dir(&folder)
        .unwrap()
        .map(|entry| entry.unwrap().file_name())
        .collect();

    // Simulate the user deliberately clearing only the original attribute.
    // Do not remove any unexpected sidecar: an immediate retry should work.
    let mut permissions = fs::metadata(&target).unwrap().permissions();
    permissions.set_readonly(false);
    fs::set_permissions(&target, permissions).unwrap();
    let recovered = run(project, &["sync", "--apply"]);

    assert_eq!(attempted.status.code(), Some(2), "{attempted:?}");
    assert_eq!(after, original, "the readonly target must not be changed");
    assert!(after_readonly, "the readonly attribute must not be cleared");
    assert_eq!(after_other, original_other, "no later skill write");
    assert_eq!(
        entries,
        [OsString::from("SKILL.md")],
        "failed write stranded a sidecar; recovery after making the original writable: {recovered:?}"
    );
    assert!(recovered.status.success(), "{recovered:?}");
    for rendered in [&target, &project.join(OTHER)] {
        let bytes = fs::read_to_string(rendered).unwrap();
        assert!(bytes.contains("Check the refreshed Windows notes."));
    }
    let check = run(project, &["doctor"]);
    assert!(check.status.success(), "{check:?}");
}
