# Open the interactive wizard for a specific project

From an IDE terminal or a folder containing several projects, run:

```sh
skillstencil wizard --root "./project with spaces"
```

The wizard uses the selected project folder without changing your shell's
current directory. It shows the canonical project path, the same one-line
rule prompt and the exact same diff as running bare `skillstencil` inside
that folder. You still choose whether to write: after reviewing, Enter
cancels and a separate `y` answer confirms.

A direct existing folder is required. Use its real path rather than a
linked alias or a path containing `..`. Quote paths that contain spaces.
If the folder is named like an option, use a spelling such as
`./--apply`. Omitting `--root` opens the current project, as before.

Both input and output must be terminals. An explicit `wizard` command
with redirected input or output exits 2 rather than accepting piped
write answers. Bare `skillstencil` with redirected input or output still
prints help. For scripts and CI, use `init`, `sync`, or `doctor` instead;
the wizard has no `--apply` option.
