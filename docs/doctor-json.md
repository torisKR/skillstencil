# Check drift with a machine-readable report

For scripts or CI dashboards, run `skillstencil doctor --json` in the
repository root (or pass `--root DIR`). This read-only check uses the same
validated plan and exit status as ordinary `doctor`. It does not require an
agent, account, or network connection.

```sh
skillstencil doctor --root ./project --json
```

If the project folder is named `--json`, use `--root ./--json`.

Standard output contains one UTF-8 JSON object followed by a newline when the
exit status is `0` (current) or `1` (drift). A report has this shape (example
for a profile with no skills; byte counts depend on the contents):

```json
{
  "schema_version": 1,
  "status": "drift",
  "changes": 2,
  "files": [
    {"path": "AGENTS.md", "status": "update", "old_bytes": 97, "new_bytes": 109},
    {"path": "CLAUDE.md", "status": "create", "old_bytes": null, "new_bytes": 109},
    {"path": ".skillstencil/generated.tsv", "status": "current", "old_bytes": 65, "new_bytes": 65}
  ]
}
```

- `schema_version` is `1`.
- `status` is `"current"` when every planned output matches existing bytes,
  or `"drift"` when one or more files need creation or updating.
- `changes` is the number of files whose status is not `"current"`.
- `files` includes each planned output in deterministic plan order, including
  current files. Paths are relative to the specified project folder.
- A file's `status` is `"create"`, `"update"` or `"current"`.
  `old_bytes` is null for a missing file and zero for an existing empty one;
  `new_bytes` is the intended UTF-8 file size, including its actual line
  endings and any preserved BOM. Equal sizes do not imply equal content.

The JSON contains file metadata only, not rule/skill contents or the absolute
project location. Codex advisory notes are still written to standard error
and do not change the exit status. Exit status `2` means a conflict, invalid
input, or error; do not parse stdout as a complete report on that status.
Validation errors occur before any report is printed. No file is written by
doctor. If using shell redirection, write to a separate report file, never a
project source or generated output file.

Use `skillstencil sync` to preview the actual changes and
`skillstencil sync --print PATH` to inspect a complete planned file.
