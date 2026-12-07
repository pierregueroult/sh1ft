//! The agents sh1ft knows, and how each reports its status. Facts and sources:
//! `docs/integrations/agents.md`.

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum AgentId {
    ClaudeCode,
    Codex,
    MistralVibe,
}

#[derive(Debug)]
pub struct AgentSpec {
    pub id: AgentId,
    pub name: &'static str,
    pub binary: &'static str,
    /// First release that reports OSC 7501 by itself, from the agent's release notes.
    pub native_since: &'static str,
    pub install_hint: &'static str,
}

static REGISTRY: [AgentSpec; 3] = [
    AgentSpec {
        id: AgentId::ClaudeCode,
        name: "Claude Code",
        binary: "claude",
        native_since: "2.1.295",
        install_hint: "https://code.claude.com/docs",
    },
    AgentSpec {
        id: AgentId::Codex,
        name: "Codex",
        binary: "codex",
        native_since: "0.163.0",
        install_hint: "https://developers.openai.com/codex/cli",
    },
    AgentSpec {
        id: AgentId::MistralVibe,
        name: "Mistral Vibe",
        binary: "vibe",
        native_since: "3.0.0",
        install_hint: "https://docs.mistral.ai/vibe/code/cli",
    },
];

pub fn registry() -> &'static [AgentSpec] {
    &REGISTRY
}
