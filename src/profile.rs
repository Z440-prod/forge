//! What one conversation is given, decided from the prompt without a model call. It only grows:
//! taking a tool away mid-conversation would restart the worker and lose the cache for nothing.

use crate::caps::Registry;
use autorouter_runtime::routing::{Demand, Level};
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Profile {
    Quick,
    #[default]
    Standard,
    Deep,
}

impl Profile {
    pub fn parse(text: &str) -> Option<Self> {
        match text {
            "quick" => Some(Self::Quick),
            "standard" => Some(Self::Standard),
            "deep" => Some(Self::Deep),
            _ => None,
        }
    }

    pub fn classify(prompt: &str, failures: u8) -> Self {
        match Demand::assess(prompt, "", failures).level {
            Level::Routine => Self::Quick,
            Level::Standard => Self::Standard,
            Level::Difficult | Level::Extreme => Self::Deep,
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Delegation {
    Off,
    #[default]
    Auto,
    On,
}

impl Delegation {
    pub fn parse(text: &str) -> Option<Self> {
        match text {
            "off" => Some(Self::Off),
            "auto" => Some(Self::Auto),
            "on" => Some(Self::On),
            _ => None,
        }
    }
}

pub const SKILLS: &str = "skills";
pub const AGENTS: &str = "agents";

fn mentions(prompt: &str, phrases: &[&str]) -> bool {
    let spaced: String = prompt
        .to_lowercase()
        .chars()
        .map(|c| if c.is_alphanumeric() { c } else { ' ' })
        .collect();
    let spaced = format!(
        " {} ",
        spaced.split_whitespace().collect::<Vec<_>>().join(" ")
    );
    phrases.iter().any(|p| spaced.contains(&format!(" {p} ")))
}

/// The capabilities this prompt asks for, among those approved.
pub fn wanted(
    prompt: &str,
    profile: Profile,
    delegation: Delegation,
    registry: &Registry,
) -> BTreeSet<String> {
    let mut wanted = BTreeSet::new();
    let approved = |name: &str| registry.mcp.get(name).is_some_and(|s| s.approved);
    // Naming a server is asking for it.
    for name in registry.mcp.keys().filter(|n| approved(n)) {
        if mentions(prompt, &[&name.to_lowercase()]) {
            wanted.insert(name.clone());
        }
    }
    let documentation = [
        "docs",
        "documentation",
        "library",
        "api reference",
        "latest version",
        "upgrade",
        "migrate",
        "migration",
        "sdk",
    ];
    if approved("context7") && (profile == Profile::Deep || mentions(prompt, &documentation)) {
        wanted.insert("context7".into());
    }
    let browsing = [
        "browser",
        "webpage",
        "web page",
        "website",
        "screenshot",
        "localhost",
        "click",
        "ui test",
    ];
    if approved("playwright") && mentions(prompt, &browsing) {
        wanted.insert("playwright".into());
    }
    let skill = registry
        .skills
        .iter()
        .filter(|(_, s)| s.approved)
        .any(|(name, _)| mentions(prompt, &[&name.replace('-', " ")]));
    if skill || mentions(prompt, &["skill", "skills"]) {
        wanted.insert(SKILLS.into());
    }
    let delegate = [
        "subagent",
        "subagents",
        "second opinion",
        "independent review",
        "in parallel",
        "delegate",
    ];
    let delegating = match delegation {
        Delegation::Off => false,
        Delegation::Auto => profile == Profile::Deep || mentions(prompt, &delegate),
        Delegation::On => true,
    };
    if delegating {
        wanted.insert(AGENTS.into());
    }
    if profile == Profile::Quick {
        // Only what was asked for outright.
        wanted.retain(|name| {
            mentions(prompt, &[&name.to_lowercase()])
                || (name == AGENTS && (delegation == Delegation::On || mentions(prompt, &delegate)))
                || (name == SKILLS && mentions(prompt, &["skill", "skills"]))
        });
    }
    wanted
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::caps::Server;

    fn registry() -> Registry {
        let mut registry = Registry::default();
        for name in ["context7", "playwright", "other"] {
            let server = Server {
                url: "https://x".into(),
                command: Vec::new(),
                approved: name != "other",
                trusted: false,
                sandbox: false,
            };
            registry.mcp.insert(name.into(), server);
        }
        registry
    }

    #[test]
    fn simple_work_gets_nothing_extra_and_needs_activate_one_thing() {
        let registry = registry();
        let want = |prompt: &str| {
            let profile = Profile::classify(prompt, 0);
            (
                profile,
                wanted(prompt, profile, Delegation::Auto, &registry),
            )
        };
        let (profile, found) = want("List the files");
        assert!(profile == Profile::Quick && found.is_empty(), "{found:?}");
        assert!(want("Fix the bug in cart.py and run the test").1.is_empty());
        assert!(
            want("Check the library docs for this call")
                .1
                .contains("context7")
        );
        assert!(
            want("Take a screenshot of localhost in the browser")
                .1
                .contains("playwright")
        );
        assert!(!want("Use the other server").1.contains("other"));
        assert!(want("Ask a subagent to list the files").1.contains(AGENTS));
        assert!(
            wanted("List the files", Profile::Quick, Delegation::On, &registry).contains(AGENTS)
        );
        let (profile, found) = want("Design the crash recovery architecture");
        assert!(profile == Profile::Deep && found.contains(AGENTS) && found.contains("context7"));
        assert!(!wanted("Design it", Profile::Deep, Delegation::Off, &registry).contains(AGENTS));
    }
}
