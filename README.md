# SkillStencil

**English** · [한국어](README.ko.md) · [日本語](README.ja.md) · [简体中文](README.zh-CN.md) · [Français](README.fr.md)

![SkillStencil: AGENTS.md and CLAUDE.md from a single source](assets/skillstencil.svg)

[![Rust 1.85+](assets/rust.svg)](Cargo.toml) [![MIT](assets/mit.svg)](LICENSE)

Edit one set of project rules and skills. Preview the Markdown that Codex and Claude Code will read before you write it.

If a PR checklist changes, update it in `.skillstencil/` instead of editing each agent’s copy. Run `sync` locally to inspect the diff, or `doctor` in CI to flag stale files. Neither agent needs to be installed.

## Start in three steps

You'll need Rust 1.85 or later with Cargo. Install from GitHub:

```sh
cargo install --git https://github.com/torisKR/skillstencil --locked
```

**Using Codex or Claude Code already?** [Set up SkillStencil from chat](docs/use-with-your-model.md). In your project, preview with `skillstencil connect`, then run `skillstencil connect --apply` to add the manually invoked onboarding skill. The terminal-only steps below still work.

Open a terminal **in your own project's folder**. If you already have agent rule or skill files, start from a clean Git branch so you can review any changes.

1. Run `skillstencil init --apply` to create editable starter files. Edit `.skillstencil/rules.md` to add one rule you want both agents to follow.
2. Run `skillstencil sync` to preview the changes. It does not write files.
3. Run `skillstencil sync --apply` to write the changes after you review them.

Existing handwritten instructions are preserved; SkillStencil adds a marked section rather than replacing the file. If it finds an edited managed section or an unmanaged skill at the same path, it reports a conflict instead of overwriting it.

[Try it in a temporary folder](#try-it-in-90-seconds) · [Fork a release checklist](examples/mobile-release/.skillstencil) · [Existing files](#what-happens-to-existing-files)

## Try it in 90 seconds

You'll need Rust 1.85 or later with Cargo. Download or clone this repository. From the checkout, run the following in a macOS or Linux shell. The demo writes to a fresh temporary directory, not the checkout.

```sh
cargo build --release --locked
CLI="$PWD/target/release/skillstencil"
DEMO="$(mktemp -d)"

"$CLI" init --root "$DEMO" --apply    # create the editable starter files
"$CLI" sync --root "$DEMO"            # preview; nothing written
"$CLI" sync --root "$DEMO" --apply    # write the reviewed files
"$CLI" doctor --root "$DEMO"          # exit 0: all copies are current
```

Now add one real requirement and **do not apply it yet**:

```sh
printf '\n- List the migrations tested in your PR.\n' >> "$DEMO/.skillstencil/rules.md"
"$CLI" sync --root "$DEMO"            # see the added line in both rule files
```

Now check for drift. The rule files need updating; the skill and its inventory are still current. This check returns exit code `1` without changing any files:

```console
$ "$CLI" doctor --root "$DEMO"
update   AGENTS.md
update   CLAUDE.md
current  .agents/skills/review-patch/SKILL.md
current  .claude/skills/review-patch/SKILL.md
current  .skillstencil/generated.tsv
Drift: 2 file(s). Run sync to preview.
```

You can inspect the result without an account, API key, or model call. The temporary directory remains available at `$DEMO`.

**Keep the CLI:** from the source checkout, install the same binary into your Cargo bin directory, then use it from another repository:

```sh
cargo install --path . --locked
skillstencil --help
```

This is a source install, not a crates.io package. If your shell can't find `skillstencil`, add Cargo's bin directory to your PATH or keep using the compiled binary from the demo.

## Where the files go

| Edit this source | Codex reads | Claude Code reads |
| --- | --- | --- |
| `.skillstencil/rules.md` | `AGENTS.md` | `CLAUDE.md` |
| `.skillstencil/skills.tsv` + `.skillstencil/skills/<id>.md` | `.agents/skills/<id>/SKILL.md` | `.claude/skills/<id>/SKILL.md` |

SkillStencil also records generated skill IDs in `.skillstencil/generated.tsv`. Commit this inventory with the outputs; it lets `doctor` report a skill that's no longer in the source catalog.

The catalog pairs each skill ID with its description, separated by **one tab**. The named Markdown file supplies the steps. The descriptions are important: they help the agents decide when a skill applies. Generated Markdown is ordinary repository content. Teammates can read and use it without installing SkillStencil.

## Use it in your repo

1. **Start with a clean branch.** Set the root to the project you want to change. Preview `init` first; add `--apply` to create the starter files.
2. **Give it a checklist worth sharing.** For example, fork the sample `review-patch` skill for a mobile app: “For an offline save change, report whether a save created on the previous release still loads.” Put that requirement in the skill body; keep general team rules in `rules.md`.
3. **Review once.** Preview `sync`, inspect what changes in both agents' files, and apply only when it looks right. Commit the editable sources and generated outputs together.
4. **Check future PRs.** Run `doctor` against the target repo in CI. Exit `0` means current; `1` means drift; `2` means a conflict or error. `sync` is a preview, not a failing CI gate.

To add a skill rather than change the sample, create a new ID/description row and the matching Markdown file. Review the resulting two `SKILL.md` files before you commit them. If you remove an ID from the catalog, the old generated copies cause a conflict until you review and remove or relocate them. SkillStencil will not delete them for you.

**Fork a working profile:** the [mobile-release sources](examples/mobile-release/.skillstencil) include a [release-notes skill](examples/mobile-release/.skillstencil/skills/release-notes.md) that separates simulator observations from physical-device checks. Copy that source folder into a fresh project instead of running `init`, replace the release checks with your team's, then preview. If what you want to fork is the renderer, [src/adapters.rs](src/adapters.rs) is the small table that defines where the two targets are written.

## What happens to existing files?

| Found during sync | Result |
| --- | --- |
| Handwritten root instructions | The first sync appends a marked block; future syncs update that block, not the surrounding prose. |
| A manually edited block or a skill file already owned by someone else | Sync reports a conflict instead of replacing it. A conflict found during planning stops the write before other files are updated. |
| A formerly generated skill still on disk after its ID is removed | Report stale copies for manual review; don't delete them or unrelated skills. |

If a teammate edited generated text, save their changes before doing anything else. Move the intended change into the source, restore the generated block from a known-good commit, then preview again. For an independently maintained skill, prefer a different ID. The drift marker detects accidental edits; it is **not** a signature or a security boundary.

Only list text checklists from repositories you trust. This version takes up to 64 flat Markdown skills, not full skill directories with scripts or assets. It rejects `@` (including ordinary mentions), YAML delimiters and Claude's dynamic shell markup in managed sources. Work in a trusted, idle checkout: preflight conflict checks are not a transaction or a sandbox against another process modifying the tree.

## When not to use this

- **One rule file and no shared skills?** Current Claude Code can read a standalone [AGENTS.md](https://code.claude.com/docs/en/memory#agentsmd) in supported configurations. You may not need a generator at all.
- **Need many agents, MCP settings, or user-wide configuration?** [Rulesync](https://github.com/dyoshikawa/rulesync) covers a broader configuration matrix. SkillStencil stays in one project and targets two tools.
- **Need an agent runner or skill marketplace?** SkillStencil does not launch assistants, install remote skills, mirror logins, or enforce permissions. Treat skill text like code: read it before putting it in front of an agent.

Target references: [Codex project instructions](https://developers.openai.com/codex/guides/agents-md/) · [Codex skills](https://developers.openai.com/codex/skills/) · [Claude Code instructions](https://code.claude.com/docs/en/memory) · [Claude Code skills](https://code.claude.com/docs/en/skills).

## Contributing

A helpful first contribution is a small, reusable team checklist with a clear trigger and an observable result. For changes to the renderer, include a fixture showing the input and expected output or conflict, and run the Rust tests before opening a PR.

[MIT licensed](LICENSE). An independent project by Toris; not affiliated with or endorsed by OpenAI or Anthropic.
