# Review one planned output at a time

In a project with many skills, the normal `skillstencil sync` preview can be
long. To focus on a single generated file, use its exact path from that
preview or the ordinary `doctor` report:

```sh
skillstencil sync --diff AGENTS.md
skillstencil sync --root ./project --diff .claude/skills/review-patch/SKILL.md
```

If the project folder is named `--diff`, use `--root ./--diff`.

The focused preview prints that file's same status row and diff section
from the full sync preview. A current file prints its status with no diff.
Line-ending, final-newline and trailing-whitespace annotations are unchanged.
It finishes with a reminder that this is only a one-file preview.

- Path matching uses the exact project-relative spelling displayed by
  `sync`, with forward slashes. It does not read an arbitrary file supplied
  by the path argument.
- The entire sync plan is validated first. A conflict or missing source
  involving a different file still prevents a focused preview; the normal
  error appears on standard error. An unknown path is an error as well.
- Valid previews exit `0`, including when the selected file needs creation
  or updating. Use `doctor` for a drift exit code. Invalid options and
  conflicts exit `2`.
- No files are written. `--diff` cannot be combined with `--print` or
  `--apply`. If redirecting stdout, use a separate report file, never a
  project source or generated output file.

A one-file preview is **not** a review of all changes. Before applying,
run `skillstencil sync` for the complete preview, keeping any `--root` argument.
Review the other files and, only when you intend to apply the full plan,
run `skillstencil sync --apply` (again preserving any `--root` argument).
