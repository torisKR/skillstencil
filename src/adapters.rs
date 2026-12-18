//! Fork point for new adapters. Output locations are constants, not paths supplied by profiles.
pub struct Adapter {
    pub rules: &'static str,
    pub skills: &'static str,
}
pub const ADAPTERS: &[Adapter] = &[
    Adapter {
        rules: "AGENTS.md",
        skills: ".agents/skills",
    },
    Adapter {
        rules: "CLAUDE.md",
        skills: ".claude/skills",
    },
];
