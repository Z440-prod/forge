mod claude;
mod client;
mod code;
mod daemon;
mod markdown;
mod mcp;
mod route;
mod sandbox;
mod tui;
mod util;

use client::Client;
use serde_json::{Value, json};
use std::io::{IsTerminal, Write};
use std::path::{Path, PathBuf};
use util::{Result, state_dir};

/// The revision this binary was installed from.
pub const BUILD: &str = match option_env!("FORGE_BUILD") {
    Some(build) => build,
    None => "dev",
};

const USAGE: &str = "forge: a persistent, sandboxed environment around the official Claude Code

  forge [DIR]                     open the newest session for this project, or start one
  forge new [DIR]                 start a new session
  forge attach ID                 attach to a session
  forge run [OPTIONS] PROMPT      run one prompt and print the result
  forge ls                        list sessions
  forge cancel ID | rm ID         stop a turn, or forget a session
  forge status | shutdown         the daemon
  forge doctor                    check the installation and the sandbox
  forge claude [ARGS]             the official claude, unchanged

Options for new and run: --model NAME|auto, --effort LEVEL, --mode read|edit|ask,
--no-code, --allow-billed (models that can use paid usage credits), --json, --session ID";

/// What Forge adds to a conversation in this project, by size.
pub fn context_report(root: &Path) -> String {
    let size = |path: PathBuf| std::fs::metadata(path).map_or(0, |m| m.len());
    let personal = util::home()
        .map(|h| size(h.join(".claude/CLAUDE.md")))
        .unwrap_or(0);
    let mut notes = Vec::new();
    let recalled =
        autorouter_runtime::recall::turn(root, "anthropic", "review this project", &mut notes);
    format!(
        "Added to each conversation: context policy {} B, ~/.claude/CLAUDE.md {} B, project CLAUDE.md {} B, AGENTS.md {} B.\n\
         Saved notes: {}.",
        autorouter_core::context::section().len(),
        personal,
        size(root.join("CLAUDE.md")),
        size(root.join("AGENTS.md")),
        match recalled {
            Some(text) => format!("{} relevant here, {} B", notes.len(), text.len()),
            None => "none for a general prompt; grant a folder with `autorouter workspace --target claude-code --vault DIR`".into(),
        }
    )
}

struct Options {
    request: serde_json::Map<String, Value>,
    json: bool,
    session: Option<String>,
    words: Vec<String>,
}

fn options(args: &[String]) -> Result<Options> {
    let mut found = Options {
        request: Default::default(),
        json: false,
        session: None,
        words: Vec::new(),
    };
    let mut rest = args.iter();
    while let Some(arg) = rest.next() {
        let mut value = || {
            rest.next()
                .cloned()
                .ok_or_else(|| format!("{arg} needs a value"))
        };
        match arg.as_str() {
            "--model" | "--effort" | "--mode" => {
                let v = value()?;
                found.request.insert(arg[2..].into(), v.into());
            }
            "--session" => found.session = Some(value()?),
            "--no-code" => {
                found.request.insert("code_mode".into(), false.into());
            }
            "--allow-billed" => {
                found.request.insert("allow_billed".into(), true.into());
            }
            "--json" => found.json = true,
            "--" => found.words.extend(rest.by_ref().cloned()),
            a if a.starts_with("--") => return Err(format!("Unknown option {a}").into()),
            _ => found.words.push(arg.clone()),
        }
    }
    Ok(found)
}

fn create(client: &mut Client, directory: &Path, options: &Options) -> Result<String> {
    let mut request = Value::Object(options.request.clone());
    request["op"] = "new".into();
    request["dir"] = json!(directory.canonicalize()?);
    let reply = client.request(&request)?;
    Ok(reply["id"]
        .as_str()
        .ok_or("The daemon did not create a session")?
        .to_owned())
}

/// A session ID from its beginning.
fn find(client: &mut Client, prefix: &str) -> Result<String> {
    let matching: Vec<String> = client
        .sessions()?
        .iter()
        .filter_map(|s| s["id"].as_str())
        .filter(|id| id.starts_with(prefix))
        .map(str::to_owned)
        .collect();
    match matching.as_slice() {
        [one] => Ok(one.clone()),
        [] => Err(format!("No session starts with {prefix}").into()),
        _ => Err(format!("{prefix} matches several sessions").into()),
    }
}

fn interactive(directory: &Path, id: Option<String>, options: &Options) -> Result<()> {
    if !std::io::stdout().is_terminal() {
        return Err("The terminal client needs a terminal; use forge run".into());
    }
    let mut client = Client::connect()?;
    let id = match id {
        Some(id) => id,
        None => create(&mut client, directory, options)?,
    };
    let shown = tui::run(id, &directory.to_string_lossy())?;
    println!("Detached. forge attach {}", &shown[..shown.len().min(8)]);
    Ok(())
}

fn newest(directory: &Path) -> Result<Option<String>> {
    let directory = directory.canonicalize()?;
    Ok(Client::connect()?
        .sessions()?
        .iter()
        .find(|s| {
            s["root"]
                .as_str()
                .is_some_and(|root| directory.starts_with(root))
        })
        .and_then(|s| s["id"].as_str())
        .map(str::to_owned))
}

/// One prompt, streamed to standard output. Exit 0 only when the turn succeeded.
fn headless(options: &Options) -> Result<bool> {
    let prompt = options.words.join(" ");
    if prompt.trim().is_empty() {
        return Err("A prompt is required".into());
    }
    let mut client = Client::connect()?;
    let id = match &options.session {
        Some(prefix) => {
            let id = find(&mut client, prefix)?;
            let mut request = Value::Object(options.request.clone());
            if !options.request.is_empty() {
                request["op"] = "set".into();
                request["id"] = json!(id);
                client.request(&request)?;
            }
            id
        }
        None => create(&mut client, &std::env::current_dir()?, options)?,
    };
    let mut stream = Client::connect()?;
    stream.send(&json!({"op": "attach", "id": id}))?;
    while stream.receive()?["ev"] != "ready" {}
    let started = std::time::Instant::now();
    client.request(&json!({"op": "prompt", "id": id, "text": prompt}))?;
    let mut out = std::io::stdout();
    let mut seen_prompt = false;
    let mut answer = String::new();
    let mut tools = Vec::new();
    let mut first = None;
    let mut model = String::new();
    loop {
        let event = stream.receive()?;
        match event["ev"].as_str().unwrap_or("") {
            "user" => seen_prompt |= event["text"] == prompt.trim(),
            "init" => model = event["model"].as_str().unwrap_or("").to_owned(),
            "delta" => {
                first.get_or_insert_with(|| started.elapsed().as_millis() as u64);
            }
            "text" if seen_prompt => {
                answer = event["text"].as_str().unwrap_or("").to_owned();
                if !options.json {
                    writeln!(out, "{}", markdown::clean(&answer))?;
                }
            }
            "tool" if seen_prompt => {
                let name = event["name"].as_str().unwrap_or("").to_owned();
                if !options.json {
                    eprintln!("· {name}");
                }
                tools.push(name);
            }
            "note" if seen_prompt => {
                let text = event["text"].as_str().unwrap_or("");
                eprintln!("forge: {}", markdown::clean(text));
            }
            "turn" if seen_prompt => {
                if options.json {
                    let report = json!({"session": id, "ok": event["ok"], "result": answer, "model": model,
                        "tools": tools, "usage": event["usage"], "requests": event["requests"],
                        "wall_ms": started.elapsed().as_millis() as u64, "first_token_ms": first,
                        "claude_ms": event["ms"], "api_ms": event["api_ms"], "denials": event["denials"]});
                    writeln!(out, "{report}")?;
                }
                return Ok(event["ok"] == true);
            }
            // Cancelled, limited or the worker died: no result is coming.
            "ended" if seen_prompt => return Ok(false),
            "state" if !seen_prompt && event["session"]["status"] == "interrupted" => {
                return Ok(false);
            }
            _ => {}
        }
    }
}

fn doctor() -> Result<()> {
    let claude = claude::command().arg("--version").output()?;
    println!(
        "claude   {}",
        String::from_utf8_lossy(&claude.stdout).trim()
    );
    // Only the account type is read; no identifiers are printed and no file is opened.
    let auth = claude::command().args(["auth", "status"]).output()?;
    let auth: Value = serde_json::from_slice(&auth.stdout).unwrap_or_default();
    println!(
        "sign-in  {} {}",
        auth["authMethod"].as_str().unwrap_or("none"),
        auth["subscriptionType"].as_str().unwrap_or("")
    );
    println!("state    {}", state_dir()?.display());
    let probe = std::env::temp_dir().join(format!("forge-doctor-{}", std::process::id()));
    std::fs::create_dir_all(&probe)?;
    std::fs::create_dir_all(probe.join(".git"))?;
    let check = "test ! -e \"$HOME/.ssh\" && test ! -e /home && ! touch .git/x 2>/dev/null \
                 && test $(tail -n +3 /proc/net/dev | grep -vc ' lo:') -eq 0 && touch ok";
    let ran = sandbox::shell(&probe, check, 20, true);
    let _ = std::fs::remove_dir_all(&probe);
    match ran {
        Ok(ran) if ran.code == 0 => {
            println!("sandbox  ok: no home directory, no network, .git read-only")
        }
        Ok(ran) => return Err(format!("The sandbox check failed: {}", ran.output).into()),
        Err(error) => return Err(error),
    }
    Ok(())
}

fn dispatch() -> Result<bool> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let verb = args.first().map_or("", String::as_str);
    let rest = args.get(1..).unwrap_or(&[]);
    let here = std::env::current_dir()?;
    match verb {
        "-h" | "--help" | "help" => println!("{USAGE}"),
        "-V" | "--version" => println!("forge {} ({BUILD})", env!("CARGO_PKG_VERSION")),
        "daemon" => daemon::run()?,
        "mcp" => {
            let value = |name: &str| {
                rest.iter()
                    .position(|a| a == name)
                    .and_then(|at| rest.get(at + 1))
                    .cloned()
            };
            let root = PathBuf::from(value("--root").ok_or("--root is required")?);
            let flag = |name: &str| rest.iter().any(|a| a == name);
            mcp::serve(
                root,
                value("--session").unwrap_or_default(),
                !flag("--read-only"),
                !flag("--no-code"),
            )?;
        }
        "claude" => {
            use std::os::unix::process::CommandExt;
            return Err(std::process::Command::new(util::claude_binary())
                .args(rest)
                .exec()
                .into());
        }
        "doctor" => doctor()?,
        "ls" => {
            for s in Client::connect()?.sessions()? {
                let field = |key: &str| s[key].as_str().unwrap_or("").to_owned();
                println!(
                    "{}  {:<11} {}  {}",
                    &field("id")[..8],
                    field("status"),
                    field("root"),
                    markdown::clean(&field("title"))
                );
            }
        }
        "new" => {
            let found = options(rest)?;
            let directory = found.words.first().map_or(here, PathBuf::from);
            interactive(&directory, None, &found)?;
        }
        "attach" => {
            let id = find(
                &mut Client::connect()?,
                rest.first().ok_or("A session ID is required")?,
            )?;
            interactive(&here, Some(id), &options(&[])?)?;
        }
        "cancel" | "rm" => {
            let mut client = Client::connect()?;
            let id = find(&mut client, rest.first().ok_or("A session ID is required")?)?;
            let op = if verb == "rm" { "remove" } else { "cancel" };
            client.request(&json!({"op": op, "id": id}))?;
        }
        "run" => return headless(&options(rest)?),
        "status" => match Client::existing() {
            Ok(mut client) => {
                let pong = client.request(&json!({"op": "ping"}))?;
                let build = pong["build"].as_str().unwrap_or("?");
                println!("running, pid {}, build {build}", pong["pid"]);
                if build != BUILD {
                    println!(
                        "this client is build {BUILD}; `forge shutdown` when no turn is running to switch"
                    );
                }
            }
            Err(_) => println!("not running"),
        },
        "shutdown" => match Client::existing() {
            Ok(mut client) => {
                client.request(&json!({"op": "shutdown"}))?;
            }
            Err(_) => println!("not running"),
        },
        other => {
            let found = options(&args)?;
            let directory = if other.is_empty() || other.starts_with("--") {
                here
            } else {
                PathBuf::from(other)
            };
            if !directory.is_dir() {
                return Err(format!("Unknown command {other}\n\n{USAGE}").into());
            }
            let existing = if found.request.is_empty() {
                newest(&directory)?
            } else {
                None
            };
            interactive(&directory, existing, &found)?;
        }
    }
    Ok(true)
}

fn main() -> std::process::ExitCode {
    match dispatch() {
        Ok(true) => std::process::ExitCode::SUCCESS,
        Ok(false) => std::process::ExitCode::FAILURE,
        Err(error) => {
            eprintln!("forge: {error}");
            std::process::ExitCode::FAILURE
        }
    }
}
