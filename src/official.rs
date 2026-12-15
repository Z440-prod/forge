//! The official interactive Claude Code as Forge's front end. Forge replaces none of it: it starts
//! the unmodified client with documented flags that add its tools and hooks, then gets out of the
//! way (`exec`), so the terminal, commands, plugins and Remote Control are Claude Code's own.

use crate::claude;
use crate::client::Client;
use crate::learn;
use crate::sandbox;
use crate::util::{Result, claude_binary, home, state_dir};
use serde_json::{Map, Value, json};
use std::collections::BTreeMap;
use std::io::{BufRead, IsTerminal, Read, Write};
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};

/// What a session may reach.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Boundary {
    /// The user's own Claude Code: their settings, plugins, commands and permission rules.
    Standard,
    /// Claude Code with your instruction files and note recall, without your settings, plugins,
    /// skills or MCP servers: a smaller prompt.
    Lean,
    /// Claude Code's restricted mode, with commands only inside Forge's sandbox.
    Sealed,
}

impl Boundary {
    pub fn parse(text: &str) -> Option<Self> {
        match text {
            "standard" => Some(Self::Standard),
            "lean" => Some(Self::Lean),
            "sealed" => Some(Self::Sealed),
            _ => None,
        }
    }

    pub fn name(self) -> &'static str {
        match self {
            Self::Standard => "standard",
            Self::Lean => "lean",
            Self::Sealed => "sealed",
        }
    }
}

pub const DIFFERENCE: &str = "\
standard  Your own Claude Code: your settings, plugins, skills, custom commands, MCP servers and
          Remote Control. Commands run as your user, with your files and network, limited only by
          Claude Code's permission mode and rules (/permissions, /sandbox).
lean      Your instruction files and note recall, without your settings, plugins, skills, MCP
          servers or your own permission rules. Commands run as your user. A much smaller prompt.
sealed    Claude Code's restricted mode. Commands run only in Forge's sandbox (project only, no
          network, no home). Your settings, plugins, custom commands and MCP servers do not load.";

fn config() -> Result<PathBuf> {
    Ok(state_dir()?.join("config.json"))
}

pub fn chosen() -> Option<Boundary> {
    let raw = std::fs::read(config().ok()?).ok()?;
    let value: Value = serde_json::from_slice(&raw).ok()?;
    Boundary::parse(value["boundary"].as_str()?)
}

pub fn choose(boundary: Boundary) -> Result<()> {
    std::fs::write(config()?, json!({"boundary": boundary.name()}).to_string())?;
    Ok(())
}

/// The standard boundary is weaker than Forge 0.2's, so a person has to say yes to it once.
fn authorized() -> Result<Boundary> {
    if let Some(boundary) = chosen() {
        return Ok(boundary);
    }
    let input = std::io::stdin();
    if !input.is_terminal() || !std::io::stderr().is_terminal() {
        return Err(
            "No boundary has been chosen. Run `forge boundary standard` or `forge boundary sealed`."
                .into(),
        );
    }
    eprintln!("Forge 0.3 can run Claude Code in one of two ways:\n\n{DIFFERENCE}\n");
    eprint!("Type standard, lean or sealed (anything else cancels): ");
    let mut answer = String::new();
    input.lock().read_line(&mut answer)?;
    let boundary = Boundary::parse(answer.trim()).ok_or("Nothing was chosen")?;
    choose(boundary)?;
    eprintln!("Saved. Change it with `forge boundary`.");
    Ok(boundary)
}

/// Subcommands of `claude` that manage it rather than start a conversation.
const SUBCOMMANDS: [&str; 22] = [
    "accept-program",
    "agents",
    "attach",
    "auth",
    "auto-mode",
    "doctor",
    "gateway",
    "import",
    "install",
    "kill",
    "logs",
    "mcp",
    "plugin",
    "plugins",
    "purge",
    "respawn",
    "rm",
    "setup-token",
    "stop",
    "ultrareview",
    "update",
    "upgrade",
];

/// Flags that would undo the sealed boundary.
const UNSEALING: [&str; 12] = [
    "--chrome",
    "--cloud",
    "--dangerously-skip-permissions",
    "--allow-dangerously-skip-permissions",
    "--tools",
    "--allowedTools",
    "--allowed-tools",
    "--settings",
    "--setting-sources",
    "--mcp-config",
    "--plugin-url",
    "--add-dir",
];

fn flag(args: &[String], names: &[&str]) -> bool {
    args.iter()
        .take_while(|a| *a != "--")
        .any(|a| names.contains(&a.split('=').next().unwrap_or("")))
}

fn hook(forge: &str) -> Value {
    json!([{"hooks": [{"type": "command", "command": forge, "timeout": 20}]}])
}

fn hooks(boundary: Boundary) -> Result<Value> {
    let exe = std::env::current_exe()?;
    let forge = format!("'{}' hook", exe.to_string_lossy().replace('\'', r"'\''"));
    let after = json!([{"matcher": "Bash|mcp__forge__run", "hooks":
        [{"type": "command", "command": forge, "async": true, "timeout": 700}]}]);
    let mut events = Map::new();
    events.insert("SessionStart".into(), hook(&forge));
    events.insert("PostToolUse".into(), after.clone());
    events.insert("PostToolUseFailure".into(), after);
    // Lean and sealed skip the user's settings, and with them the hooks that recall their notes.
    if boundary != Boundary::Standard {
        let recall = home()?.join(".local/bin/autorouter");
        if recall.is_file() {
            let run = |event: &str| {
                json!([{"hooks": [{"type": "command", "timeout": 5,
                    "command": format!("'{}' context hook {event}", recall.to_string_lossy())}]}])
            };
            events.insert("UserPromptSubmit".into(), run("user-prompt"));
            events.insert("PreCompact".into(), run("pre-compact"));
        }
    }
    Ok(Value::Object(events))
}

fn settings(boundary: Boundary, planning: bool) -> Result<Value> {
    let mut permissions = json!({"deny": claude::credential_rules()});
    // Sealed commands have no network and see only the project, so asking adds nothing; without
    // this a `-p` run is refused and retries, and an interactive one prompts for every command.
    if boundary == Boundary::Sealed && !planning {
        permissions["allow"] = json!(["mcp__forge__run", "mcp__forge__code"]);
    }
    Ok(json!({"permissions": permissions, "hooks": hooks(boundary)?}))
}

/// The user's own `--settings` with Forge's deny rules and hooks added; a later flag would
/// otherwise replace one with the other.
fn merge(mut theirs: Value, ours: &Value) -> Value {
    let append = |into: &mut Value, more: &Value| {
        if !into.is_array() {
            *into = json!([]);
        }
        if let (Some(list), Some(more)) = (into.as_array_mut(), more.as_array()) {
            list.extend(more.iter().cloned());
        }
    };
    if !theirs.is_object() {
        theirs = json!({});
    }
    append(
        &mut theirs["permissions"]["deny"],
        &ours["permissions"]["deny"],
    );
    for (event, list) in ours["hooks"].as_object().into_iter().flatten() {
        append(&mut theirs["hooks"][event], list);
    }
    theirs
}

/// Takes `--settings X` or `--settings=X` out of the arguments and returns X parsed.
fn take_settings(args: &mut Vec<String>) -> Result<Option<Value>> {
    let end = args.iter().position(|a| a == "--").unwrap_or(args.len());
    let Some(at) = args[..end]
        .iter()
        .position(|a| a == "--settings" || a.starts_with("--settings="))
    else {
        return Ok(None);
    };
    let flag = args.remove(at);
    let text = match flag.split_once('=') {
        Some((_, value)) => value.to_owned(),
        None if at < args.len() => args.remove(at),
        None => return Err("--settings needs a value".into()),
    };
    let text = if text.trim_start().starts_with('{') {
        text
    } else {
        std::fs::read_to_string(&text).map_err(|e| format!("{text}: {e}"))?
    };
    Ok(Some(serde_json::from_str(&text)?))
}

/// The arguments for `claude`: the user's, then Forge's additions.
pub fn arguments(boundary: Boundary, root: &Path, mut user: Vec<String>) -> Result<Vec<String>> {
    let first = user.first().map(String::as_str).unwrap_or("");
    if first == "remote-control" {
        if boundary == Boundary::Sealed {
            return Err(
                "`claude remote-control` starts sessions of its own, outside the sealed boundary. \
                 Use /remote-control or --remote-control inside `forge`, or run `forge boundary standard`."
                    .into(),
            );
        }
        return Ok(user);
    }
    // Before the subcommands: `claude agents` takes permission flags too.
    if boundary == Boundary::Sealed
        && (flag(&user, &UNSEALING)
            || user
                .iter()
                .any(|a| a.rsplit('=').next() == Some("bypassPermissions")))
    {
        return Err("That flag would undo the sealed boundary; see `forge boundary`".into());
    }
    if SUBCOMMANDS.contains(&first) {
        return Ok(user);
    }
    let forge = std::env::current_exe()?.to_string_lossy().into_owned();
    let server = [
        "mcp".to_owned(),
        "--interactive".into(),
        "--root".into(),
        root.to_string_lossy().into_owned(),
    ];
    let servers = json!({"mcpServers": {"forge": {"command": forge, "args": server}}});
    let planning = user.iter().any(|a| a.rsplit('=').next() == Some("plan"));
    let ours = settings(boundary, planning)?;
    let settings = match take_settings(&mut user)? {
        Some(theirs) => merge(theirs, &ours),
        None => ours,
    };
    let mut added = vec!["--settings".into(), settings.to_string()];
    if boundary == Boundary::Lean {
        if !flag(&user, &["--setting-sources"]) {
            added.extend(["--setting-sources".into(), String::new()]);
        }
        added.extend([
            "--strict-mcp-config".into(),
            "--append-system-prompt".into(),
        ]);
        added.push(claude::lean_guidance(root));
    } else {
        added.insert(0, format!("--mcp-config={servers}"));
    }
    if boundary == Boundary::Sealed {
        added.extend(
            [
                "--restricted",
                "--strict-mcp-config",
                "--tools",
                "Read,Edit,Write,Glob,Grep,WebSearch,AskUserQuestion,TodoWrite,Skill,Agent,ToolSearch",
                "--append-system-prompt",
            ]
            .map(str::to_owned),
        );
        added.push(claude::guidance_for(root));
        if !flag(&user, &["--permission-mode"]) {
            added.extend(["--permission-mode".into(), "acceptEdits".into()]);
        }
    }
    let end = user.iter().position(|a| a == "--").unwrap_or(user.len());
    user.splice(end..end, added);
    Ok(user)
}

/// Replaces this process with the official client. Returns only when that failed.
pub fn launch(boundary: Option<Boundary>, user: Vec<String>) -> Result<()> {
    let managing = user
        .first()
        .is_some_and(|a| SUBCOMMANDS.contains(&a.as_str()));
    let boundary = match boundary {
        Some(boundary) => boundary,
        None if managing => Boundary::Standard,
        None => authorized()?,
    };
    let here = std::env::current_dir()?;
    let root = sandbox::git_read(&here, &["rev-parse", "--show-toplevel"])
        .map_or_else(|_| here.clone(), |r| PathBuf::from(r.trim()));
    let args = arguments(boundary, &root, user)?;
    let mut command = claude::command();
    command.env("FORGE_BOUNDARY", boundary.name()).args(args);
    Err(format!(
        "Could not start {}: {}",
        claude_binary().display(),
        command.exec()
    )
    .into())
}

// ---------------------------------------------------------------- hooks

/// Start time of a process in clock ticks, which tells a reused PID from the original.
fn started(pid: u32) -> Option<String> {
    let stat = std::fs::read_to_string(format!("/proc/{pid}/stat")).ok()?;
    stat.rsplit_once(')')?
        .1
        .split_whitespace()
        .nth(19)
        .map(str::to_owned)
}

/// The nearest ancestor that is not a shell: the Claude process that ran this hook.
fn client_pid() -> Option<u32> {
    let mut pid = std::process::id();
    for _ in 0..6 {
        let stat = std::fs::read_to_string(format!("/proc/{pid}/stat")).ok()?;
        pid = stat
            .rsplit_once(')')?
            .1
            .split_whitespace()
            .nth(1)?
            .parse()
            .ok()?;
        let name = std::fs::read_to_string(format!("/proc/{pid}/comm")).ok()?;
        if !matches!(name.trim(), "sh" | "bash" | "dash") {
            return Some(pid);
        }
    }
    None
}

fn record_path(kind: &str, session: &str) -> Result<Option<PathBuf>> {
    let plain = !session.is_empty()
        && session
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '-');
    if !plain {
        return Ok(None);
    }
    let directory = state_dir()?.join(kind);
    std::fs::create_dir_all(&directory)?;
    Ok(Some(directory.join(format!("{session}.json"))))
}

/// The interactive client that has this conversation open, if one is still running.
pub fn owner(session: &str) -> Option<u32> {
    let path = record_path("owners", session).ok()??;
    let value: Value = serde_json::from_slice(&std::fs::read(path).ok()?).ok()?;
    let pid = u32::try_from(value["pid"].as_u64()?).ok()?;
    (started(pid).as_deref() == value["started"].as_str()).then_some(pid)
}

fn session_start(input: &Value) -> Result<Option<Value>> {
    let session = input["session_id"].as_str().unwrap_or("");
    if let (Some(path), Some(pid)) = (record_path("owners", session)?, client_pid()) {
        std::fs::write(
            path,
            json!({"pid": pid, "started": started(pid), "cwd": input["cwd"]}).to_string(),
        )?;
    }
    let boundary = std::env::var("FORGE_BOUNDARY").unwrap_or_else(|_| "standard".into());
    let mut text = format!("Forge {} · {boundary} boundary", env!("CARGO_PKG_VERSION"));
    // The daemon must stop working on a conversation that is now open here.
    if let Ok(mut client) = Client::existing()
        && let Err(error) = client.request(&json!({"op": "release", "id": session}))
        && error.to_string() != "No such session"
    {
        text += &format!(
            " · WARNING: forge's background worker is still running this conversation ({error})"
        );
    }
    Ok(Some(json!({"systemMessage": text})))
}

/// Remembers a failing check, and saves a note when it later passes after edits.
fn after_command(input: &Value) -> Result<()> {
    let command = input["tool_input"]["command"].as_str().unwrap_or("");
    if !learn::is_check(command)
        || input["is_interrupt"] == true
        || input["tool_input"]["run_in_background"] == true
    {
        return Ok(());
    }
    let here = PathBuf::from(input["cwd"].as_str().ok_or("No directory")?);
    let root = PathBuf::from(sandbox::git_read(&here, &["rev-parse", "--show-toplevel"])?.trim());
    let Some(path) = record_path("checks", input["session_id"].as_str().unwrap_or(""))? else {
        return Ok(());
    };
    let mut broken: BTreeMap<String, BTreeMap<String, String>> = std::fs::read(&path)
        .ok()
        .and_then(|raw| serde_json::from_slice(&raw).ok())
        .unwrap_or_default();
    // Forge's `run` tool reports its exit code in the result; Bash failures are their own event.
    let tool_failed = input["tool_name"] == "mcp__forge__run"
        && input["tool_response"].to_string().contains("\\\"code\\\":")
        && !input["tool_response"]
            .to_string()
            .contains("\\\"code\\\":0");
    let failed = input["hook_event_name"] == "PostToolUseFailure" || tool_failed;
    let mut repaired = None;
    if failed {
        broken
            .entry(command.to_owned())
            .or_insert_with(|| learn::changes(&root));
    } else if let Some(before) = broken.remove(command) {
        let files = learn::between(&before, &learn::changes(&root));
        repaired = (!files.is_empty() && files.len() <= 8).then_some(files);
    }
    std::fs::write(&path, serde_json::to_vec(&broken)?)?;
    if let Some(files) = repaired {
        std::env::set_current_dir(&root)?;
        learn::repaired(command, &files)?;
    }
    Ok(())
}

/// `forge hook`: the event arrives on standard input. A hook never breaks the session.
pub fn hook_command() -> Result<()> {
    let mut raw = String::new();
    std::io::stdin().take(1 << 22).read_to_string(&mut raw)?;
    let input: Value = serde_json::from_str(&raw).unwrap_or_default();
    let outcome = match input["hook_event_name"].as_str().unwrap_or("") {
        "SessionStart" => session_start(&input),
        "PostToolUse" | "PostToolUseFailure" => after_command(&input).map(|()| None),
        _ => Ok(None),
    };
    match outcome {
        Ok(Some(reply)) => writeln!(std::io::stdout(), "{reply}")?,
        Ok(None) => {}
        Err(error) => eprintln!("forge hook: {error}"),
    }
    Ok(())
}

// ---------------------------------------------------------------- official sessions

/// Claude Code's own live and background sessions, as `claude agents` reports them.
pub fn sessions() -> Vec<Value> {
    let Ok(output) = claude::command()
        .args(["agents", "--json", "--all"])
        .output()
    else {
        return Vec::new();
    };
    serde_json::from_slice(&output.stdout).unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn words(line: &str) -> Vec<String> {
        line.split_whitespace().map(str::to_owned).collect()
    }

    fn built(boundary: Boundary, line: &str) -> Result<Vec<String>> {
        arguments(boundary, Path::new("/tmp"), words(line))
    }

    #[test]
    fn the_standard_client_keeps_the_users_configuration() {
        let args = built(Boundary::Standard, "--model haiku -- --settings").unwrap();
        for gone in ["--restricted", "--strict-mcp-config", "--tools"] {
            assert!(!args.iter().any(|a| a == gone), "{gone}");
        }
        assert_eq!(args[..2], words("--model haiku")[..]);
        assert_eq!(args[args.len() - 2..], words("-- --settings")[..]);
        assert!(args.iter().any(|a| a.contains(".ssh")));
        for managing in [
            "plugin list",
            "mcp list",
            "attach abc",
            "remote-control --name x",
        ] {
            assert_eq!(
                built(Boundary::Standard, managing).unwrap(),
                words(managing)
            );
        }
    }

    #[test]
    fn the_sealed_client_cannot_be_unsealed_from_the_command_line() {
        let args = built(Boundary::Sealed, "--remote-control").unwrap();
        for required in ["--restricted", "--strict-mcp-config", "--remote-control"] {
            assert!(args.iter().any(|a| a == required), "{required}");
        }
        let tools = &args[args.iter().position(|a| a == "--tools").unwrap() + 1];
        assert!(!tools.contains("Bash") && !tools.contains("WebFetch"));
        for bad in [
            "--dangerously-skip-permissions",
            "--permission-mode bypassPermissions",
            "--settings={}",
            "--tools Bash",
            "--cloud",
            "--permission-mode=bypassPermissions",
            "agents --dangerously-skip-permissions",
            "--mcp-config x.json",
            "remote-control",
        ] {
            assert!(built(Boundary::Sealed, bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn the_lean_client_drops_configuration_but_keeps_the_deny_rules() {
        let args = built(Boundary::Lean, "--model haiku").unwrap();
        let after = |flag: &str| &args[args.iter().position(|a| a == flag).unwrap() + 1];
        assert_eq!(after("--setting-sources"), "");
        assert!(args.iter().any(|a| a == "--strict-mcp-config"));
        assert!(!args.iter().any(|a| a.starts_with("--mcp-config")));
        assert!(after("--settings").contains(".ssh"));
        assert!(!after("--settings").contains("\"allow\""));
    }

    #[test]
    fn a_users_settings_are_merged_not_replaced() {
        let mut args = words("--settings {\"model\":\"haiku\",\"permissions\":{\"deny\":[\"x\"]}}");
        let theirs = take_settings(&mut args).unwrap().unwrap();
        assert!(args.is_empty());
        let merged = merge(theirs, &settings(Boundary::Standard, false).unwrap());
        assert_eq!(merged["model"], "haiku");
        assert_eq!(merged["permissions"]["deny"][0], "x");
        assert!(merged["hooks"]["SessionStart"].is_array());
    }
}
