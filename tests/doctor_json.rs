use std::{
    collections::BTreeMap,
    fs, io,
    path::{Path, PathBuf},
    process::{Command, Output},
    sync::atomic::{AtomicUsize, Ordering},
    time::{SystemTime, UNIX_EPOCH},
};

static NEXT: AtomicUsize = AtomicUsize::new(0);
const CREATE_ATTEMPTS: usize = 64;
const TARGETS: &[&str] = &[
    "AGENTS.md",
    "CLAUDE.md",
    ".agents/skills/review-patch/SKILL.md",
    ".claude/skills/review-patch/SKILL.md",
    ".skillstencil/generated.tsv",
];
const RULES: &str = ".skillstencil/rules.md";
const CATALOG: &str = ".skillstencil/skills.tsv";
const BODY: &str = ".skillstencil/skills/review-patch.md";

struct Repo(PathBuf);

impl Repo {
    fn new() -> Self {
        let stamp = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let parent = std::env::temp_dir().canonicalize().unwrap();
        Self::create_at(&parent, stamp, &NEXT).unwrap()
    }

    fn create_at(parent: &Path, stamp: u128, next: &AtomicUsize) -> io::Result<Self> {
        // Do not reuse stale fixtures if a PID and timestamp repeat.
        // Exclusive directory creation is the only successful allocation.
        for _ in 0..CREATE_ATTEMPTS {
            let id = next.fetch_add(1, Ordering::Relaxed);
            let root = parent.join(format!(
                "skillstencil-doctor-json-{}-{stamp}-{id}",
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
            "could not allocate a unique doctor JSON test directory",
        ))
    }

    fn run(&self, args: &[&str], code: i32) -> Output {
        let out = Command::new(env!("CARGO_BIN_EXE_skillstencil"))
            .current_dir(&self.0)
            .args(args)
            .output()
            .unwrap();
        assert_eq!(out.status.code(), Some(code), "{args:?}: {out:?}");
        out
    }

    fn put(&self, path: &str, data: &[u8]) {
        let path = self.0.join(path);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, data).unwrap();
    }

    fn snapshot(&self) -> BTreeMap<PathBuf, Option<Vec<u8>>> {
        fn walk(root: &Path, dir: &Path, result: &mut BTreeMap<PathBuf, Option<Vec<u8>>>) {
            for entry in fs::read_dir(dir).unwrap() {
                let entry = entry.unwrap();
                let path = entry.path();
                let relative = path.strip_prefix(root).unwrap().to_owned();
                if entry.file_type().unwrap().is_dir() {
                    result.insert(relative, None);
                    walk(root, &path, result);
                } else {
                    result.insert(relative, Some(fs::read(path).unwrap()));
                }
            }
        }
        let mut result = BTreeMap::new();
        walk(&self.0, &self.0, &mut result);
        result
    }

    fn report(&self, paths: &[&str]) -> (Vec<u8>, Vec<Vec<u8>>) {
        let before = self.snapshot();
        let expected: Vec<_> = paths
            .iter()
            .map(|path| self.run(&["sync", "--print", path], 0).stdout)
            .collect();
        let old: Vec<_> = paths
            .iter()
            .map(|path| before.get(Path::new(path)).and_then(|data| data.as_deref()))
            .collect();
        let planned: Vec<_> = expected.iter().map(Vec::as_slice).collect();
        let (text, code) = expected_json(paths, &old, &planned);
        let json = self.run(&["doctor", "--json"], code);
        assert_eq!(json.stdout, text.as_bytes());

        // Cross-check the legacy drift verdict and each status against the
        // bytes that sync would actually output, not the JSON implementation.
        let plain = self.run(&["doctor"], code);
        let plain_text = String::from_utf8(plain.stdout).unwrap();
        let mut lines = plain_text.lines();
        for ((path, prior), next) in paths.iter().zip(&old).zip(&planned) {
            let state = match prior {
                None => "create",
                Some(bytes) if bytes == next => "current",
                Some(_) => "update",
            };
            assert_eq!(
                lines.next().unwrap().split_whitespace().collect::<Vec<_>>(),
                vec![state, *path]
            );
        }
        assert_eq!(json.stderr, plain.stderr);
        for flag_first in [false, true] {
            let mut cmd = Command::new(env!("CARGO_BIN_EXE_skillstencil"));
            cmd.current_dir(self.0.parent().unwrap()).arg("doctor");
            if flag_first {
                cmd.arg("--json");
            }
            cmd.arg("--root").arg(&self.0);
            if !flag_first {
                cmd.arg("--json");
            }
            let external = cmd.output().unwrap();
            assert_eq!(external.status.code(), Some(code));
            assert_eq!(external.stdout, json.stdout);
            assert_eq!(external.stderr, json.stderr);
        }
        assert_eq!(self.snapshot(), before);
        (json.stdout, expected)
    }
}

impl Drop for Repo {
    fn drop(&mut self) {
        fs::remove_dir_all(&self.0).unwrap();
    }
}

// Independent expected serialization from known relative paths, old file bytes
// and actual CLI sync output bytes. These paths need no escaping by contract.
fn expected_json(paths: &[&str], old: &[Option<&[u8]>], new: &[&[u8]]) -> (String, i32) {
    let mut changes = 0;
    let mut records = Vec::new();
    for ((path, before), after) in paths.iter().zip(old).zip(new) {
        let status = match before {
            None => "create",
            Some(bytes) if bytes == after => "current",
            Some(_) => "update",
        };
        if status != "current" {
            changes += 1;
        }
        let old_bytes = before.map_or_else(|| "null".to_owned(), |bytes| bytes.len().to_string());
        let new_bytes = after.len();
        records.push(format!(
            "{{\"path\":\"{path}\",\"status\":\"{status}\",\"old_bytes\":{old_bytes},\"new_bytes\":{new_bytes}}}"
        ));
    }
    let (status, code) = if changes == 0 {
        ("current", 0)
    } else {
        ("drift", 1)
    };
    (
        format!(
            "{{\"schema_version\":1,\"status\":\"{status}\",\"changes\":{changes},\"files\":[{}]}}\n",
            records.join(",")
        ),
        code,
    )
}

#[test]
fn reports_create_update_and_current_with_exact_byte_counts_without_writing() {
    let repo = Repo::new();
    repo.run(&["init", "--apply"], 0);
    // Missing and empty are different; CRLF, BOM and Unicode are byte counts,
    // not character counts. Preserve handwritten notes in the planned file.
    repo.put("AGENTS.md", b"");
    repo.put("CLAUDE.md", "\u{feff}# Local notes\r\n".as_bytes());
    repo.put(RULES, "# Team rules\r\n\r\n- Review 한글.\r\n".as_bytes());
    repo.put(BODY, "# Review\n\n- Review 실제 결과.\n".as_bytes());

    let (first, planned) = repo.report(TARGETS);
    let first_text = String::from_utf8(first).unwrap();
    assert!(first_text.contains("\"changes\":5"));
    assert!(first_text.contains("\"path\":\"AGENTS.md\",\"status\":\"update\",\"old_bytes\":0"));
    assert!(first_text.contains(
        "\"path\":\".skillstencil/generated.tsv\",\"status\":\"create\",\"old_bytes\":null"
    ));
    assert!(!first_text.contains("한글") && !first_text.contains("Local notes"));

    repo.run(&["sync", "--apply"], 0);
    for (path, bytes) in TARGETS.iter().zip(&planned) {
        assert_eq!(&fs::read(repo.0.join(path)).unwrap(), bytes);
    }
    let (current, _) = repo.report(TARGETS);
    assert!(String::from_utf8(current)
        .unwrap()
        .contains("\"changes\":0"));

    // A same-byte-length source edit changes two generated targets; a
    // removed listed copy is a create, while the other skill and inventory
    // remain current. Sizes alone must not substitute for byte comparisons.
    repo.put(RULES, "# Team rules\r\n\r\n- Review 결과.\r\n".as_bytes());
    fs::remove_file(repo.0.join(TARGETS[2])).unwrap();
    let (drift, planned) = repo.report(TARGETS);
    let drift_text = String::from_utf8(drift).unwrap();
    assert!(drift_text.contains("\"changes\":3"));
    for (path, bytes) in TARGETS[..2].iter().zip(&planned[..2]) {
        let prior = fs::read(repo.0.join(path)).unwrap();
        assert_eq!(prior.len(), bytes.len(), "{path}");
        assert_ne!(&prior, bytes, "{path}");
    }
    repo.run(&["sync", "--apply"], 0);
    for (path, bytes) in TARGETS.iter().zip(&planned) {
        assert_eq!(&fs::read(repo.0.join(path)).unwrap(), bytes);
    }
    repo.report(TARGETS);
}

#[test]
fn full_inventory_accepts_maximum_catalog_in_deterministic_plan_order() {
    let repo = Repo::new();
    repo.run(&["init", "--apply"], 0);
    let mut catalog = String::new();
    let mut paths = vec!["AGENTS.md".to_owned(), "CLAUDE.md".to_owned()];
    // List the maximum supported 64 skills in reverse order; the plan
    // deterministically emits skills by ID, with Codex then Claude.
    for i in (0..64).rev() {
        let id = format!("review-{i:02}");
        catalog.push_str(&format!("{id}\tReview patch number {i}.\n"));
        repo.put(
            &format!(".skillstencil/skills/{id}.md"),
            format!("# Review {i}\n\n- List concrete checks.\n").as_bytes(),
        );
    }
    for i in 0..64 {
        paths.push(format!(".agents/skills/review-{i:02}/SKILL.md"));
        paths.push(format!(".claude/skills/review-{i:02}/SKILL.md"));
    }
    paths.push(".skillstencil/generated.tsv".into());
    repo.put(CATALOG, catalog.as_bytes());
    let before = repo.snapshot();
    let preview = repo.run(&["doctor", "--json"], 1);
    assert!(preview.stderr.is_empty());
    assert_eq!(repo.snapshot(), before);
    let repeat = repo.run(&["doctor", "--json"], 1);
    assert_eq!(preview.stdout, repeat.stdout);
    repo.run(&["sync", "--apply"], 0);
    let data: Vec<_> = paths
        .iter()
        .map(|p| fs::read(repo.0.join(p)).unwrap())
        .collect();
    let refs: Vec<_> = paths.iter().map(String::as_str).collect();
    let new: Vec<_> = data.iter().map(Vec::as_slice).collect();
    let (expected, code) = expected_json(&refs, &vec![None; paths.len()], &new);
    assert_eq!(code, 1);
    assert_eq!(preview.stdout, expected.as_bytes());
    assert!(expected.contains("\"changes\":131"));
    let old: Vec<_> = new.iter().map(|p| Some(*p)).collect();
    let (expected, code) = expected_json(&refs, &old, &new);
    let before = repo.snapshot();
    assert_eq!(
        repo.run(&["doctor", "--json"], code).stdout,
        expected.as_bytes()
    );
    assert_eq!(repo.snapshot(), before);
}

#[test]
fn advisory_notes_stay_on_stderr_and_do_not_change_json_exit_status() {
    let repo = Repo::new();
    repo.run(&["init", "--apply"], 0);
    let notes = format!("{}\n", "한".repeat(12_000));
    repo.put("AGENTS.md", notes.as_bytes());
    repo.run(&["sync", "--apply"], 0);
    repo.put("AGENTS.override.md", b"opaque handwritten marker\xff\n");
    for code in [0, 1] {
        if code == 1 {
            repo.put(RULES, b"Revised rule.\n");
        }
        let before = repo.snapshot();
        let json = repo.run(&["doctor", "--json"], code);
        let plain = repo.run(&["doctor"], code);
        assert_eq!(json.stderr, plain.stderr);
        let stderr = String::from_utf8(json.stderr).unwrap();
        assert!(stderr.contains("AGENTS.override.md") && stderr.contains("32 KiB"));
        assert!(!stderr.contains("opaque handwritten marker"));
        let stdout = String::from_utf8(json.stdout).unwrap();
        assert!(!stdout.contains("Codex note") && !stdout.contains("한"));
        assert_eq!(repo.snapshot(), before);
    }
}

#[test]
fn errors_keep_exact_legacy_diagnostics_and_never_emit_partial_plan() {
    let repo = Repo::new();
    let assert_error = || {
        let before = repo.snapshot();
        let json = repo.run(&["doctor", "--json"], 2);
        let plain = repo.run(&["doctor"], 2);
        assert!(json.stdout.is_empty() && plain.stdout.is_empty());
        assert_eq!(json.stderr, plain.stderr);
        assert!(!json.stderr.is_empty());
        assert_eq!(repo.snapshot(), before);
    };
    assert_error(); // no sources
    repo.run(&["init", "--apply"], 0);
    repo.run(&["sync", "--apply"], 0);
    repo.put(RULES, b"Revised rule.\n");
    // A late conflicting target must invalidate the entire report, including
    // otherwise valid updates preceding it.
    let path = TARGETS[3];
    let original = fs::read(repo.0.join(path)).unwrap();
    repo.put(path, b"Manually maintained skill.\n");
    assert_error();
    repo.put(path, &original);
    fs::remove_file(repo.0.join(BODY)).unwrap();
    assert_error();
    repo.put(BODY, b"Review changes.\n");
    repo.put(".skillstencil/generated.tsv", b"Unrecognized inventory.\n");
    assert_error();
}

#[test]
fn only_doctor_accepts_json_and_help_does_not_read_a_project() {
    let repo = Repo::new();
    repo.run(&["init", "--apply"], 0);
    let before = repo.snapshot();
    for args in [
        vec!["doctor", "--json", "--json"],
        vec!["doctor", "--json", "--apply"],
        vec!["doctor", "--apply", "--json"],
        vec!["doctor", "--json", "--print", "AGENTS.md"],
        vec!["doctor", "--json", "AGENTS.md"],
        vec!["doctor", "--root", "--json"],
        vec!["doctor", "--json", "--root"],
        vec!["doctor", "--json", "--root", "missing"],
        vec!["sync", "--json"],
        vec!["init", "--json", "--apply"],
        vec!["connect", "--json", "--apply"],
    ] {
        let error = repo.run(&args, 2);
        assert!(error.stdout.is_empty(), "{args:?}");
        assert!(!error.stderr.is_empty(), "{args:?}");
    }
    assert_eq!(repo.snapshot(), before);

    let help = String::from_utf8(repo.run(&["--help"], 0).stdout).unwrap();
    assert!(help.contains("skillstencil doctor [--root DIR] --json"));
    let help = String::from_utf8(
        repo.run(&["doctor", "--root", "missing", "--help"], 0)
            .stdout,
    )
    .unwrap();
    assert!(help.contains("JSON report") && help.contains("stderr") && help.contains("exit 2"));
    for command in ["sync", "init", "connect"] {
        let help = String::from_utf8(repo.run(&[command, "--help"], 0).stdout).unwrap();
        assert!(!help.contains("--json"));
    }
    assert_eq!(repo.snapshot(), before);

    // The new reserved option name can still be used as a literal folder.
    fs::create_dir(repo.0.join("--json")).unwrap();
    repo.run(&["init", "--root", "./--json", "--apply"], 0);
    let before = repo.snapshot();
    let preview = repo.run(&["doctor", "--root", "./--json", "--json"], 1);
    assert!(String::from_utf8(preview.stdout)
        .unwrap()
        .contains("\"changes\":5"));
    assert_eq!(repo.snapshot(), before);
}

#[test]
fn only_doctor_reserves_json_as_an_option_named_root() {
    let repo = Repo::new();
    fs::create_dir(repo.0.join("--json")).unwrap();
    let before = repo.snapshot();
    for command in ["init", "connect"] {
        let bare = repo.run(&[command, "--root", "--json"], 0);
        let explicit = repo.run(&[command, "--root", "./--json"], 0);
        assert_eq!(bare.stdout, explicit.stdout);
        assert_eq!(bare.stderr, explicit.stderr);
        assert_eq!(repo.snapshot(), before);
    }
    // The old root-value spelling is still usable for real, applied commands.
    repo.run(&["init", "--root", "--json", "--apply"], 0);
    let before = repo.snapshot();
    for args in [&[][..], &["--print", "AGENTS.md"][..]] {
        let mut bare_args = vec!["sync", "--root", "--json"];
        bare_args.extend_from_slice(args);
        let mut explicit_args = vec!["sync", "--root", "./--json"];
        explicit_args.extend_from_slice(args);
        let bare = repo.run(&bare_args, 0);
        let explicit = repo.run(&explicit_args, 0);
        assert_eq!(bare.stdout, explicit.stdout);
        assert_eq!(bare.stderr, explicit.stderr);
        assert_eq!(repo.snapshot(), before);
    }
    let error = repo.run(&["doctor", "--root", "--json"], 2);
    assert!(error.stdout.is_empty());
    assert!(String::from_utf8_lossy(&error.stderr).contains("--root needs a directory"));
    let report = repo.run(&["doctor", "--json", "--root", "./--json"], 1);
    assert!(String::from_utf8_lossy(&report.stdout).contains("\"changes\":5"));
    assert_eq!(repo.snapshot(), before);
}

#[test]
fn fixture_allocator_retries_existing_directory_and_bounds_collisions() {
    let parent = Repo::new();
    let stamp = 42;
    let first = AtomicUsize::new(0);
    let occupied: Vec<_> = (0..CREATE_ATTEMPTS)
        .map(|_| Repo::create_at(&parent.0, stamp, &first).unwrap())
        .collect();
    occupied[0].put("sentinel.txt", b"Keep the occupied fixture unchanged.");
    let before = parent.snapshot();
    let next = AtomicUsize::new(0);
    let error = Repo::create_at(&parent.0, stamp, &next).err().unwrap();
    assert_eq!(error.kind(), io::ErrorKind::AlreadyExists);
    assert_eq!(next.load(Ordering::Relaxed), CREATE_ATTEMPTS);
    assert_eq!(parent.snapshot(), before);
    let allocated = Repo::create_at(&parent.0, stamp, &next).unwrap();
    assert!(occupied.iter().all(|repo| repo.0 != allocated.0));
    drop(allocated);
    assert_eq!(parent.snapshot(), before);
    let next = AtomicUsize::new(0);
    let error = Repo::create_at(&parent.0.join("missing"), stamp, &next)
        .err()
        .unwrap();
    assert_eq!(error.kind(), io::ErrorKind::NotFound);
    assert_eq!(next.load(Ordering::Relaxed), 1);
    assert_eq!(parent.snapshot(), before);
}
