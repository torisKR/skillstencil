# Ask your existing coding agent to set up SkillStencil

For ordinary project rules, just run `skillstencil` in a terminal. The optional instructions below add a chat shortcut instead.

Use a trusted local project with the SkillStencil executable already available in your terminal and your agent session. In that project's root:

```sh
skillstencil connect                 # preview both project-local onboarding skill files
skillstencil connect --apply         # create the skill files after review
```

Open or restart a session for the same project. Start your message with the skill name, then say what you want in your own words:

- Codex: `$skillstencil-setup Help me set up project rules. I want PRs to list the tests that passed.`
- Claude Code: `/skillstencil-setup Help me set up project rules. I want PRs to list the tests that passed.`

Start with the exact shortcut; current supported clients are configured not to select this skill automatically. Availability depends on your agent version, project-trust settings and local policy.

The agent drafts the rule and asks before saving the editable source. It then shows the generated changes and asks again before applying them. You don't need to type `init` or edit the catalog to get started. The original terminal workflow remains available. The command prints the resolved project folder before its preview. When using `--root`, supply a direct path without symlinks or `..`; run it in a trusted, idle checkout.

- `connect` only creates two local `SKILL.md` files and Codex's `agents/openai.yaml` skill metadata. Codex's metadata and Claude Code's skill header both require manual invocation. It does not set up login credentials, change global settings, overwrite an existing skill, mask a same-named Claude Code project command, or launch either agent. It does not look for same-named skills in your home directory, other projects, or organization settings; use your session's skill list if the shortcut resolves to a different skill.
- SkillStencil has no model API client or telemetry. When you open an assistant and choose to invoke the skill, that assistant uses its normal workspace, permissions, service and data-handling settings. The skill is guidance, not a sandbox. Review the changes and use your agent's usual approval controls.
- Use a fresh session if the skill doesn't appear. If the session cannot run the already installed local CLI, use the terminal workflow; the skill should still be able to draft text for you to review.

Native discovery references: [Codex skills](https://developers.openai.com/codex/skills) · [Claude Code skills](https://code.claude.com/docs/en/skills).
