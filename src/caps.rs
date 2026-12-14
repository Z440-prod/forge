//! What a session may be given beyond Forge's own tools: MCP servers, skills and subagents.
//! Discovery uses `claude mcp list` and `claude plugin list --json`, never Claude's config files.
//! Nothing discovered is used until it is approved.

use crate::claude;
use crate::util::{Result, clip, home, state_dir};
use autorouter_core::validity::digest;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::io::Read;
use std::path::{Path, PathBuf};

/// Tools that would run code or read files on the host, whatever else is approved.
const NEVER: [&str; 2] = ["browser_run_code_unsafe", "browser_file_upload"];
const TOOL_SECONDS: u64 = 120;

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct Server {
    /// A URL for an HTTP server; empty for a local one.
    #[serde(default)]
    pub url: String,
    #[serde(default)]
    pub command: Vec<String>,
    pub approved: bool,
    /// Its tools run without asking.
    #[serde(default)]
    pub trusted: bool,
    /// A local server runs without the user's home directory or project.
    #[serde(default = "yes")]
    pub sandbox: bool,
}

fn yes() -> bool {
    true
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Skill {
    pub file: PathBuf,
    pub description: String,
    pub approved: bool,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct Registry {
    #[serde(default)]
    pub mcp: BTreeMap<String, Server>,
    #[serde(default)]
    pub skills: BTreeMap<String, Skill>,
}

fn path() -> Result<PathBuf> {
    Ok(state_dir()?.join("capabilities.json"))
}

impl Registry {
    pub fn load() -> Self {
        path()
            .ok()
            .and_then(|p| std::fs::read(p).ok())
            .and_then(|raw| serde_json::from_slice(&raw).ok())
            .unwrap_or_default()
    }

    pub fn save(&self) -> Result<()> {
        std::fs::write(path()?, serde_json::to_vec_pretty(self)?)?;
        Ok(())
    }

    /// Re-reads what is installed, keeping earlier decisions.
    pub fn refresh(&mut self) -> Result<()> {
        let listed = claude::command()
            .args(["mcp", "list"])
            .current_dir(home()?)
            .output()?;
        let found = parse_servers(&String::from_utf8_lossy(&listed.stdout));
        self.mcp = found
            .into_iter()
            .map(|(name, mut server)| {
                match self.mcp.get(&name) {
                    Some(old) if old.url == server.url && old.command == server.command => {
                        server = old.clone();
                    }
                    // A changed command or address is a new thing to approve.
                    Some(_) => server.approved = false,
                    None => {}
                }
                (name, server)
            })
            .collect();
        let mut skills = BTreeMap::new();
        let mut add = |directory: PathBuf, prefix: &str, approved: bool| {
            for entry in std::fs::read_dir(directory).into_iter().flatten().flatten() {
                let file = entry.path().join("SKILL.md");
                let Ok(content) = std::fs::read_to_string(&file) else {
                    continue;
                };
                let folder = entry.file_name().to_string_lossy().into_owned();
                if folder == "synced" || folder.starts_with("fusion-") {
                    continue;
                }
                let name = format!("{prefix}{folder}");
                let approved = self.skills.get(&name).map_or(approved, |s| s.approved);
                let description = clip(&field(&content, "description"), 600);
                skills.insert(
                    name,
                    Skill {
                        file,
                        description,
                        approved,
                    },
                );
            }
        };
        // The user's own skills are theirs already; a plugin's need a decision.
        add(home()?.join(".claude/skills"), "", true);
        let plugins = claude::command()
            .args(["plugin", "list", "--json"])
            .output()?;
        for plugin in serde_json::from_slice::<Vec<Value>>(&plugins.stdout).unwrap_or_default() {
            if plugin["enabled"] == true
                && let Some(at) = plugin["installPath"].as_str()
            {
                let owner = plugin["id"]
                    .as_str()
                    .unwrap_or("")
                    .split('@')
                    .next()
                    .unwrap_or("");
                add(Path::new(at).join("skills"), &format!("{owner}-"), false);
            }
        }
        self.skills = skills;
        Ok(())
    }

    pub fn set(&mut self, name: &str, approved: bool, trusted: Option<bool>) -> Result<()> {
        if let Some(server) = self.mcp.get_mut(name) {
            server.approved = approved;
            server.trusted = trusted.unwrap_or(server.trusted) && approved;
        } else if let Some(skill) = self.skills.get_mut(name) {
            skill.approved = approved;
        } else {
            return Err(
                format!("No MCP server or skill is called {name}; see forge capabilities").into(),
            );
        }
        Ok(())
    }

    /// The `--mcp-config` entry for one approved server.
    pub fn entry(&self, name: &str) -> Option<Value> {
        let server = self.mcp.get(name).filter(|s| s.approved)?;
        let timeout = TOOL_SECONDS * 1000;
        if !server.url.is_empty() {
            return Some(json!({"type": "http", "url": server.url, "timeout": timeout}));
        }
        let mut command = server.command.clone();
        if server.sandbox {
            let forge = std::env::current_exe().ok()?.to_string_lossy().into_owned();
            command = [forge, "mcp-sandbox".into(), name.into()].into();
        }
        let (program, args) = command.split_first()?;
        Some(json!({"command": program, "args": args, "timeout": timeout}))
    }

    pub fn denied(name: &str) -> Vec<String> {
        NEVER
            .iter()
            .map(|tool| format!("mcp__{name}__{tool}"))
            .collect()
    }

    /// Approved skills as a plugin holding their instructions and nothing else: frontmatter that
    /// could grant tools, and any hooks or scripts, are left behind.
    pub fn skill_plugin(&self) -> Result<Option<PathBuf>> {
        let mut bodies = Vec::new();
        for (name, skill) in self.skills.iter().filter(|(_, s)| s.approved) {
            let Ok(content) = std::fs::read_to_string(&skill.file) else {
                continue;
            };
            bodies.push((
                name.clone(),
                format!(
                    "---\nname: {name}\ndescription: {}\n---\n{}",
                    Value::from(skill.description.clone()),
                    body(&content)
                ),
            ));
        }
        if bodies.is_empty() {
            return Ok(None);
        }
        let mark = digest(json!(bodies).to_string().as_bytes());
        let root = state_dir()?.join("skills").join(&mark[..16]);
        if !root.join(".claude-plugin/plugin.json").is_file() {
            for (name, content) in &bodies {
                let folder = root.join("skills").join(name);
                std::fs::create_dir_all(&folder)?;
                std::fs::write(folder.join("SKILL.md"), content)?;
            }
            std::fs::create_dir_all(root.join(".claude-plugin"))?;
            std::fs::write(
                root.join(".claude-plugin/plugin.json"),
                r#"{"name":"forge","version":"1.0.0"}"#,
            )?;
        }
        Ok(Some(root))
    }
}

/// `name: command args - status` or `name: URL (HTTP) - status`.
fn parse_servers(listing: &str) -> BTreeMap<String, Server> {
    let mut found = BTreeMap::new();
    for line in listing.lines() {
        let Some((name, rest)) = line.split_once(": ") else {
            continue;
        };
        let plain = !name.is_empty()
            && name
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_');
        let Some((target, _)) = rest.rsplit_once(" - ") else {
            continue;
        };
        // The listing puts its own status mark after a second dash on some lines.
        let target = target.trim_end_matches([' ', '-']);
        // Names with spaces are claude.ai connectors, which only Claude's own login can reach.
        if !plain || target.is_empty() {
            continue;
        }
        let server = match target.strip_suffix(" (HTTP)") {
            // A query string may carry a key; such a server is not copied.
            Some(url) if url.starts_with("https://") && !url.contains('?') => Server {
                url: url.into(),
                command: Vec::new(),
                approved: false,
                trusted: false,
                sandbox: false,
            },
            Some(_) => continue,
            None => Server {
                url: String::new(),
                command: target.split_whitespace().map(str::to_owned).collect(),
                approved: false,
                trusted: false,
                sandbox: true,
            },
        };
        found.insert(name.to_owned(), server);
    }
    found
}

/// One frontmatter value, joining an indented or folded block.
fn field(content: &str, name: &str) -> String {
    let mut lines = content.lines().skip(1).take_while(|l| *l != "---");
    let Some(first) = lines.find_map(|l| l.strip_prefix(&format!("{name}:"))) else {
        return String::new();
    };
    let first = first
        .trim()
        .trim_start_matches(['>', '|', '-'])
        .trim()
        .trim_matches('"');
    let rest = lines.take_while(|l| l.starts_with(' ')).map(str::trim);
    std::iter::once(first)
        .chain(rest)
        .filter(|s| !s.is_empty())
        .collect::<Vec<_>>()
        .join(" ")
}

fn body(content: &str) -> &str {
    content
        .strip_prefix("---")
        .and_then(|rest| rest.split_once("\n---"))
        .map_or(content, |(_, body)| body.trim_start_matches(['-', '\n']))
}

/// Read-only agents on their own models. They cannot run commands, edit or delegate further.
pub fn agents() -> Value {
    let read = ["Read", "Glob", "Grep"];
    json!({
        "explorer": {"description": "Read-only search across many files, when only the conclusion is needed.",
            "prompt": "Find what was asked and report it briefly with file and line references.",
            "tools": read, "model": "haiku", "maxTurns": 12},
        "reviewer": {"description": "Independent read-only review of a design or a risky change.",
            "prompt": "Review critically. Report concrete defects with file and line references, or say there are none.",
            "tools": read, "model": "sonnet", "maxTurns": 12},
    })
}

fn on_path(program: &str) -> Result<PathBuf> {
    std::env::split_paths(&std::env::var_os("PATH").unwrap_or_default())
        .map(|d| d.join(program))
        .find(|p| p.is_file())
        .ok_or_else(|| format!("{program} is not on PATH").into())
}

/// The Bubblewrap line for a local server: network, the toolchain and its own cache, no home.
pub fn sandboxed(name: &str, command: &[String]) -> Result<Vec<String>> {
    let home = home()?;
    let text = |p: &Path| p.to_string_lossy().into_owned();
    let program = command.first().ok_or("The server has no command")?;
    let real = on_path(program)?.canonicalize()?;
    // A script needs its interpreter's runtime, which is not always where the script lives.
    let mut first = String::new();
    let _ = std::io::BufRead::read_line(
        &mut std::io::BufReader::new(std::fs::File::open(&real)?).take(256),
        &mut first,
    );
    let runtime = match first.trim().strip_prefix("#!/usr/bin/env ") {
        Some(interpreter) => on_path(interpreter.trim())?.canonicalize()?,
        None => real.clone(),
    };
    let cache = state_dir()?.join("mcp").join(name);
    std::fs::create_dir_all(&cache)?;
    let mut args: Vec<String> = [
        "/usr/bin/bwrap",
        "--unshare-all",
        "--share-net",
        "--die-with-parent",
        "--cap-drop",
        "ALL",
        "--clearenv",
        "--proc",
        "/proc",
        "--dev",
        "/dev",
        "--tmpfs",
        "/tmp",
    ]
    .map(str::to_owned)
    .into();
    let mut bind = |mode: &str, from: &str, to: &str| {
        args.extend([mode.to_owned(), from.to_owned(), to.to_owned()])
    };
    for system in [
        "/usr",
        "/bin",
        "/lib",
        "/lib64",
        "/etc/resolv.conf",
        "/etc/hosts",
        "/etc/ssl",
        "/etc/ca-certificates",
        "/etc/fonts",
        "/etc/alternatives",
        "/etc/ld.so.cache",
        "/etc/nsswitch.conf",
        "/etc/passwd",
        "/run/systemd/resolve",
    ] {
        bind("--ro-bind-try", system, system);
    }
    // Runtimes installed under the home directory: their own prefix, or the one file, read-only.
    let mut search = vec!["/usr/bin".to_owned(), "/bin".to_owned()];
    for file in [&runtime, &real] {
        if !file.starts_with(&home) {
            continue;
        }
        let prefix = file
            .parent()
            .filter(|p| p.ends_with("bin"))
            .and_then(Path::parent)
            .filter(|p| !home.starts_with(p) && *p != home.join(".local"));
        match prefix {
            Some(prefix) => {
                bind("--ro-bind", &text(prefix), &text(prefix));
                search.insert(0, text(&prefix.join("bin")));
            }
            None => bind("--ro-bind-try", &text(file), &text(file)),
        }
    }
    let browsers = home.join(".cache/ms-playwright");
    if browsers.is_dir() {
        bind("--ro-bind", &text(&browsers), "/browsers");
    }
    bind("--bind", &text(&cache), "/cache");
    let environment = [
        ("HOME", "/tmp".to_owned()),
        ("PATH", search.join(":")),
        ("LANG", "C.UTF-8".to_owned()),
        ("npm_config_cache", "/cache/npm".to_owned()),
        ("PLAYWRIGHT_BROWSERS_PATH", "/browsers".to_owned()),
    ];
    for (key, value) in environment {
        args.extend(["--setenv".into(), key.into(), value]);
    }
    args.extend(["--chdir".into(), "/tmp".into(), "--".into()]);
    args.push(text(&real));
    args.extend(command[1..].iter().cloned());
    Ok(args)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn listed_servers_are_parsed_and_none_is_approved() {
        let found = parse_servers(
            "Checking MCP server health…\n\nclaude.ai Claude Docs: https://x/mcp - ✔ Connected\n\
             fusion: /bin/autorouter fusion-mcp - - Not checked (folder not trusted)\n\
             context7: https://mcp.context7.com/mcp (HTTP) - ✔ Connected\n\
             keyed: https://example.com/mcp?key=abc (HTTP) - ✔ Connected\n",
        );
        assert_eq!(found.keys().collect::<Vec<_>>(), ["context7", "fusion"]);
        assert_eq!(found["fusion"].command, ["/bin/autorouter", "fusion-mcp"]);
        assert!(found.values().all(|s| !s.approved && !s.trusted));
    }

    #[test]
    fn a_copied_skill_keeps_its_instructions_and_loses_its_grants() {
        let content = "---\nname: x\ndescription: >\n  Does a thing\n  carefully.\nallowed-tools: Bash\n---\nStep one.\n";
        assert_eq!(field(content, "description"), "Does a thing carefully.");
        assert_eq!(body(content), "Step one.\n");
    }
}
