//! Templates for providers and MCP servers, so that nobody has to look up addresses.

use crate::platform::find;
use konklave_core::human;
use serde::Serialize;

#[derive(Clone, Debug, Serialize)]
pub struct Template {
    pub id: &'static str,
    pub label: String,
    pub harness: &'static str,
    pub note: String,
    /// Empty: the provider of the harness itself. Otherwise what the human entered last, or else the default.
    pub base_url: Option<String>,
    /// The provider does not answer without a key.
    pub needs_key: bool,
    /// The human entered something else before, so there is something to reset.
    pub saved: bool,
    /// A key for `base_url` is stored. The key itself never gets here.
    pub has_key: bool,
    /// What is still missing before it can start.
    pub missing: Option<String>,
}

#[derive(Clone, Debug, Serialize)]
pub struct ServerTemplate {
    pub id: &'static str,
    pub label: String,
    pub note: String,
    pub command: Vec<String>,
    pub env: &'static [(&'static str, &'static str)],
    /// What is still missing before it can start.
    pub missing: Option<String>,
}

/// Custom endpoints run through the Abacus CLI. It brings file and shell tools along.
const VIA: &str = "abacus";

pub fn providers() -> Vec<Template> {
    let own = |id, label: &str, harness, note| Template {
        id,
        label: label.into(),
        harness,
        note,
        base_url: None,
        needs_key: false,
        saved: false,
        has_key: false,
        missing: None,
    };
    let endpoint = |id, label: &str, note, base_url: &str, needs_key| Template {
        id,
        label: label.into(),
        harness: VIA,
        note,
        base_url: Some(base_url.to_owned()),
        needs_key,
        saved: false,
        has_key: false,
        missing: None,
    };
    let mut all = vec![
        own("claude", "Claude Code", "claude", human!("template.claude")),
        own("codex", "Codex", "codex", human!("template.codex")),
        own("antigravity", "Antigravity", "antigravity", human!("template.antigravity")),
        own("opencode", "opencode", "opencode", human!("template.opencode")),
        own("abacus", "Abacus.AI", "abacus", human!("template.abacus")),
        endpoint("deepseek", "DeepSeek", human!("template.deepseek"), "https://api.deepseek.com/v1", true),
        endpoint("openrouter", "OpenRouter", human!("template.openrouter"), "https://openrouter.ai/api/v1", true),
        endpoint("strata", "Strata", human!("template.strata"), "http://localhost:8080/v1", true),
        endpoint("ollama", "Ollama", human!("template.local"), "http://localhost:11434/v1", false),
        endpoint("lmstudio", "LM Studio", human!("template.local"), "http://localhost:1234/v1", false),
        endpoint("custom", &human!("template.custom.label"), human!("template.custom"), "", false),
        own("sim", &human!("template.sim.label"), "sim", human!("template.sim")),
    ];
    for template in &mut all {
        template.missing = missing(template);
    }
    all
}

fn missing(template: &Template) -> Option<String> {
    let program = match template.harness {
        "claude" => "claude",
        "codex" => "codex",
        "antigravity" => crate::acp::Agent::Antigravity.program(),
        "opencode" => crate::acp::Agent::Opencode.program(),
        "abacus" => crate::abacus::PROGRAM,
        _ => return None,
    };
    find(program).is_none().then(|| {
        if template.base_url.is_some() {
            human!("template.needs_abacus", program = program)
        } else {
            human!("template.not_installed", program = program)
        }
    })
}

pub fn servers() -> Vec<ServerTemplate> {
    let words = |line: &str| line.split_whitespace().map(str::to_owned).collect::<Vec<_>>();
    let server = |id, label: String, note, command, env| {
        let (command, missing) = command;
        ServerTemplate { id, label, note, command, env, missing }
    };
    // An installed Blender server takes precedence, otherwise "uvx" downloads it at startup.
    let installed = ["mcp-for-blender", "blender-mcp"].into_iter().find_map(find);
    let blender = match installed {
        Some(program) => (vec![program.to_string_lossy().into_owned()], None),
        None => (words("uvx mcp-for-blender"), needs("uvx", human!("template.blender.missing"))),
    };
    let browser = (words("npx -y @playwright/mcp@latest"), needs("npx", human!("template.browser.missing")));
    vec![
        server("blender", "Blender".into(), human!("template.blender"), blender, &[("DISABLE_TELEMETRY", "true")]),
        server("browser", "Browser".into(), human!("template.browser"), browser, &[]),
        server("", human!("template.server.label"), human!("template.server"), (vec![], None), &[]),
    ]
}

fn needs(program: &str, advice: String) -> Option<String> {
    find(program).is_none().then_some(advice)
}
