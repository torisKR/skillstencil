# Validate project sources before generating agent files

A source-only profile or template may intentionally have no generated
agent files. Check the editable shared sources without creating them:

```sh
skillstencil validate --root ./project
```

Use `validate` after editing `.skillstencil/rules.md` or adding a catalog
entry to `.skillstencil/skills.tsv`. It checks the rules, catalog and
Markdown bodies of only the listed skills using the same source checks
as sync. It reports the number of listed skills after all checks succeed;
it does not print the contents of your instructions. To see which catalog
IDs passed validation, add `--list`:

```sh
skillstencil validate --root ./project --list
```

This prints one `skill  <id>` row per validated skill, in sorted ID order,
followed by the usual count and reminder. An empty catalog prints just
the usual summary. No IDs or successful summary are printed if any listed
source fails validation. Skill descriptions and bodies are never printed.

- Exit `0`: the editable sources pass the source checks.
- Exit `2`: a source is missing, invalid or unreadable, or the root or
  command is invalid. If a profile is incomplete, restore its sources.
- No files are written. Unlisted skill bodies are not inspected.
  There is no `--apply` option.

This is **not** a check that the generated files are current or
compatible with the sources. The command does not build a generated
output plan, inspect it for conflicts, or check its drift. If the
editable source pair is missing it still uses the existing recovery
checks. A project with valid sources may need generated files created
or have conflicts that must be resolved before syncing.

For ordinary CI drift checks, use `skillstencil doctor` instead:
exit `0` means current, `1` means drift, and `2` means error or conflict.
Use `skillstencil sync` to preview the generated changes.

For a directory named like an option, use an explicit path such as
`--root ./--apply` or `--root ./--list`.
