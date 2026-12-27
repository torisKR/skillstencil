# Review all changes without current-file rows

For a project with many existing skills, most of the ordinary `sync` preview
may be `current` file rows. To see every creation or update instead:

```sh
skillstencil sync --changes-only
skillstencil sync --root ./project --changes-only
```

The full plan is checked before anything is displayed. The preview preserves
every changed file's status, order and complete diff, including line-ending
and whitespace annotations. Only the `current` file rows are hidden.
`Current files omitted: N.` reports the number of hidden files, including
zero. If nothing needs changing, the count is followed by `Up to date.`
The normal change-count footer remains unchanged when there are changes.

- A conflict or missing source anywhere in the plan prevents the preview,
  just as with ordinary `sync`. No files are written.
- Valid previews exit `0` even when files need changes; use `doctor` for
  a drift exit code. Invalid options or conflicts exit `2`.
- `--changes-only` cannot be combined with `--apply`, `--print` or `--diff`.
  For one particular planned file, see [focused diff](sync-focused-diff.md).
- If a project folder is named `--changes-only`, select it explicitly with
  `--root ./--changes-only`.

After reviewing the entire changed-file preview, use a separate
`skillstencil sync --apply` only when you want to write the plan, preserving
any `--root` argument. `sync` without the new flag still shows all file rows.
