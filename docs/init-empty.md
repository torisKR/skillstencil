# Start with only your own project rules

The regular `skillstencil init` creates two example rules and an example
`review-patch` skill. For a fresh project that already has its own team
checklist, use the opt-in blank template instead:

```sh
skillstencil init --empty              # preview; nothing written
skillstencil init --empty --apply      # create the two editable sources
```

Use `--root DIR` on either command if your project is elsewhere. For a folder
literally named `--empty`, use `--root ./--empty` with init. The template
contains just a heading in `.skillstencil/rules.md` and a comment explaining
the format of `.skillstencil/skills.tsv`. No example skill, agent instruction
files or generated inventory are created by init.

1. Add your own instructions to `.skillstencil/rules.md`.
2. Optionally list skills in the catalog and create their Markdown bodies.
3. Run `skillstencil sync` to inspect the generated rules and skills.
4. When the preview looks right, run `skillstencil sync --apply`. Use the
   same project folder or `--root` argument throughout.

If both editable sources already exist, `init --empty` leaves them, any
existing skill bodies, and all generated files alone. It does not erase
examples from a previously initialized profile or repair missing skill
bodies. Use `doctor` or `sync` to check your existing profile. If one
primary source is missing, or managed output remains without either
source, restore the missing originals rather than creating blank ones.

The flag is specific to `init`; existing commands and the regular starter
template keep their usual behavior.
