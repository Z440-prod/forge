//! The official Claude Code binary as a worker, driven only through its documented print-mode
//! interfaces. Forge never touches credentials: the binary signs in with its own stored login, and
//! every variable that could switch it to separately billed inference is removed.

use crate::util::{Result, claude_binary, clip, home};
use serde_json::{Value, json};
use std::os::unix::process::CommandExt;
use std::path::Path;
use std::process::{Child, Command, Stdio};

pub const BACKEND: &str = "claude-code (subscription login)";

#[derive(Clone, Copy, Debug, Default, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Mode {
    /// Inspect only.
    Read,
    /// Project edits and sandboxed commands run; anything else asks.
    #[default]
    Edit,
    /// Every edit and command asks.
    Ask,
}

impl Mode {
    pub fn parse(text: &str) -> Option<Self> {
        match text {
            "read" => Some(Self::Read),
            "edit" => Some(Self::Edit),
            "ask" => Some(Self::Ask),
            _ => None,
        }
    }
}

pub struct Spec<'a> {
    pub root: &'a Path,
    /// Forge's session ID, which is also Claude's.
    pub session: &'a str,
    pub resume: bool,
    pub model: &'a str,
    pub effort: &'a str,
    pub mode: Mode,
    pub code_mode: bool,
}

/// Project and personal instructions, which restricted mode does not load by itself.
fn instructions(root: &Path) -> String {
    let mut text = String::new();
    let personal = home().map(|h| h.join(".claude/CLAUDE.md"));
    let files = personal
        .into_iter()
        .chain([root.join("CLAUDE.md"), root.join("AGENTS.md")]);
    for file in files {
        let inside =
            !file.starts_with(root) || file.canonicalize().is_ok_and(|f| f.starts_with(root));
        if let (true, Ok(content)) = (inside, std::fs::read_to_string(&file)) {
            text += &format!(
                "\n# Instructions from {}\n{}\n",
                file.display(),
                clip(&content, 12_000)
            );
        }
    }
    text
}

fn guidance(spec: &Spec) -> String {
    let mut text = String::from(
        "You are running inside Forge. Commands run only through the forge tools, in a sandbox \
         with no network in which the project is mounted at /repo.",
    );
    if spec.code_mode {
        text += " Prefer one forge `code` program over a series of separate calls whenever the \
                 next step depends only on what the previous one returned.";
    }
    text.push('\n');
    text += &autorouter_core::context::section();
    text += &instructions(spec.root);
    text
}

pub fn arguments(spec: &Spec) -> Result<Vec<String>> {
    let forge = std::env::current_exe()?;
    let mut server = vec![
        "mcp".to_owned(),
        "--root".into(),
        spec.root.to_string_lossy().into_owned(),
        "--session".into(),
        spec.session.into(),
    ];
    if spec.mode == Mode::Read {
        server.push("--read-only".into());
    }
    if !spec.code_mode {
        server.push("--no-code".into());
    }
    let servers = json!({"mcpServers": {"forge": {"command": forge, "args": server}}});
    let mut allowed = Vec::new();
    let tools = if spec.mode == Mode::Read {
        allowed.extend(["mcp__forge__code", "mcp__forge__run"]);
        "Read,Glob,Grep"
    } else {
        if spec.mode == Mode::Edit {
            allowed.extend([
                "mcp__forge__code",
                "mcp__forge__run",
                "mcp__forge__remember",
            ]);
        }
        "Read,Edit,Write,Glob,Grep,WebSearch"
    };
    let permission = if spec.mode == Mode::Edit {
        "acceptEdits"
    } else {
        "default"
    };
    let settings = json!({"permissions": {"deny": [
        "Read(~/.claude/.credentials.json)", "Read(~/.codex/auth.json)", "Read(~/.ssh/**)",
        "Read(**/.env)", "Read(**/.env.*)", "Read(**/id_rsa*)", "Read(**/id_ed25519*)", "Read(**/*.pem)",
        "Read(**/*.key)", "Read(**/.netrc)", "Read(**/.npmrc)", "Read(**/.pypirc)", "Read(**/*credentials*.json)"
    ]}});
    let mut args: Vec<String> = [
        "-p",
        "--input-format",
        "stream-json",
        "--output-format",
        "stream-json",
        "--verbose",
        "--include-partial-messages",
        "--restricted",
        "--strict-mcp-config",
        "--model",
        spec.model,
        "--effort",
        spec.effort,
        "--permission-mode",
        permission,
        "--permission-prompt-tool",
        "mcp__forge__approve",
        "--tools",
        tools,
        "--allowedTools",
        &allowed.join(","),
        if spec.resume {
            "--resume"
        } else {
            "--session-id"
        },
        spec.session,
    ]
    .iter()
    .map(|s| (*s).to_owned())
    .collect();
    args.extend([
        "--mcp-config".into(),
        servers.to_string(),
        "--settings".into(),
        settings.to_string(),
        "--append-system-prompt".into(),
        guidance(spec),
    ]);
    Ok(args)
}

/// Variables that would move inference off the subscription or join an outer Claude session.
pub fn removed_variable(name: &str) -> bool {
    (name.starts_with("ANTHROPIC_"))
        || name == "CLAUDECODE"
        || (name.starts_with("CLAUDE_CODE_") && name != "CLAUDE_CODE_TMPDIR")
        || name == "CLAUDE_EFFORT"
}

pub fn command() -> Command {
    let mut command = Command::new(claude_binary());
    for (name, _) in std::env::vars_os() {
        if removed_variable(&name.to_string_lossy()) {
            command.env_remove(&name);
        }
    }
    command
}

pub fn spawn(spec: &Spec) -> Result<Child> {
    command()
        .args(arguments(spec)?)
        .current_dir(spec.root)
        .env("MCP_TOOL_TIMEOUT", "1800000")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .process_group(0)
        .spawn()
        .map_err(|e| format!("Could not start {}: {e}", claude_binary().display()).into())
}

pub fn user_message(context: Option<&str>, prompt: &str) -> String {
    let mut content = Vec::new();
    if let Some(context) = context {
        content.push(
            json!({"type": "text", "text": format!("<saved-notes>\n{context}</saved-notes>")}),
        );
    }
    content.push(json!({"type": "text", "text": prompt}));
    json!({"type": "user", "message": {"role": "user", "content": content}}).to_string()
}

fn result_text(content: &Value) -> String {
    match content {
        Value::String(text) => text.clone(),
        Value::Array(parts) => parts
            .iter()
            .filter_map(|p| p["text"].as_str())
            .collect::<Vec<_>>()
            .join("\n"),
        _ => String::new(),
    }
}

/// One line of Claude's output as Forge's own events. Unknown messages yield nothing.
pub fn events(message: &Value) -> Vec<Value> {
    // A subagent's traffic carries the ID of the call that started it.
    if !message["parent_tool_use_id"].is_null() {
        return Vec::new();
    }
    let blocks = || {
        message["message"]["content"]
            .as_array()
            .cloned()
            .unwrap_or_default()
    };
    match message["type"].as_str().unwrap_or("") {
        "system" => match message["subtype"].as_str().unwrap_or("") {
            "init" => vec![json!({"ev": "init", "model": message["model"],
                "key_source": message["apiKeySource"], "version": message["claude_code_version"]})],
            "compact_boundary" => vec![json!({"ev": "compacted"})],
            _ => Vec::new(),
        },
        "stream_event" => {
            let delta = &message["event"]["delta"];
            match delta["type"].as_str() {
                Some("text_delta") => vec![json!({"ev": "delta", "text": delta["text"]})],
                Some("thinking_delta") => vec![json!({"ev": "thinking"})],
                _ => Vec::new(),
            }
        }
        "assistant" => blocks()
            .iter()
            .filter_map(|b| match b["type"].as_str()? {
                "text" => Some(json!({"ev": "text", "text": b["text"]})),
                "tool_use" => Some(
                    json!({"ev": "tool", "id": b["id"], "name": b["name"], "input": b["input"]}),
                ),
                _ => None,
            })
            .collect(),
        "user" => blocks()
            .iter()
            .filter(|b| b["type"] == "tool_result")
            .map(|b| {
                json!({"ev": "tool_result", "id": b["tool_use_id"],
                "ok": b["is_error"] != true, "text": clip(&result_text(&b["content"]), 4000)})
            })
            .collect(),
        "rate_limit_event" => vec![json!({"ev": "limit", "info": message["rate_limit_info"]})],
        "result" => vec![json!({"ev": "turn",
            "ok": message["is_error"] != true,
            "error": if message["is_error"] == true { message["result"].clone() } else { Value::Null },
            "usage": message["usage"], "ms": message["duration_ms"], "api_ms": message["duration_api_ms"],
            "requests": message["num_turns"], "cost_estimate_usd": message["total_cost_usd"],
            "denials": message["permission_denials"].as_array().map_or(0, Vec::len)})],
        _ => Vec::new(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_worker_is_restricted_and_cannot_be_billed_by_the_environment() {
        let spec = Spec {
            root: Path::new("/tmp"),
            session: "s",
            resume: false,
            model: "sonnet",
            effort: "medium",
            mode: Mode::Read,
            code_mode: true,
        };
        let args = arguments(&spec).unwrap();
        for required in [
            "--restricted",
            "--strict-mcp-config",
            "Read,Glob,Grep",
            "--session-id",
        ] {
            assert!(args.iter().any(|a| a == required), "{required}");
        }
        assert!(
            !args
                .iter()
                .any(|a| a.contains("bypass") || a == "--bare" || a.contains("skip-permissions"))
        );
        for name in [
            "ANTHROPIC_API_KEY",
            "ANTHROPIC_BASE_URL",
            "CLAUDE_CODE_USE_BEDROCK",
            "CLAUDECODE",
        ] {
            assert!(removed_variable(name), "{name}");
        }
        assert!(!removed_variable("PATH"));
    }
}
