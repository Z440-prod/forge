//! Forge's tools for Claude, as an MCP server on standard input and output. It also answers
//! permission prompts by asking whoever is attached to the session.

use crate::code::{self, Scope};
use crate::util::{Result, socket_path};
use serde_json::{Value, json};
use std::io::{BufRead, BufReader, Write};
use std::os::unix::net::UnixStream;
use std::path::PathBuf;
use std::time::Duration;

const CODE: &str = "Run one JavaScript program over the project, for work that takes several \
steps. The program is the body of a function: use `return` for the result and console.log for \
notes; only those reach you. Synchronous functions on `tools`: list(prefix), read(path, start, \
count), search(regex, prefix) -> [{path,line,text}], replace(path, old, new), write(path, \
content), run(shellCommand, timeoutSeconds) -> {code,output,timed_out}, status(), diff(path), \
log(count), parallel([{tool,args}]) -> [{ok}|{error}] for independent reads and commands. A failed \
call throws. Commands run without network with the project at /repo. There is no require, \
process or filesystem of its own.";

fn tools(read_only: bool, with_code: bool) -> Value {
    let mut tools = vec![
        json!({"name": "run", "description": "Run a shell command in the project sandbox (no network, project at /repo).",
            "inputSchema": {"type": "object", "properties": {"command": {"type": "string"},
                "timeout": {"type": "integer", "description": "Seconds, at most 900"}}, "required": ["command"]}}),
        json!({"name": "remember", "description": "Save one durable, non-obvious project discovery to the user's notes. Give `check` and `depends` when a command proves it depends on those files; otherwise it is stored as unverified.",
            "inputSchema": {"type": "object", "properties": {"text": {"type": "string"},
                "depends": {"type": "array", "items": {"type": "string"}, "description": "Files it is true about"},
                "check": {"type": "string", "description": "A shell command that passes, and fails without those files"}},
                "required": ["text"]}}),
        json!({"name": "approve", "description": "Answers Claude Code's permission prompts.",
            "inputSchema": {"type": "object", "properties": {"tool_name": {"type": "string"},
                "input": {"type": "object"}}, "required": ["tool_name", "input"]}}),
    ];
    if with_code {
        let mut text = CODE.to_owned();
        if read_only {
            text += " This session is read-only: write and replace fail and commands cannot change files.";
        }
        tools.push(json!({"name": "code", "description": text,
            "inputSchema": {"type": "object", "properties": {"program": {"type": "string"},
                "timeout": {"type": "integer", "description": "Seconds, at most 900"}}, "required": ["program"]}}));
    }
    Value::Array(tools)
}

/// Asks the daemon, which asks an attached person. Anything unexpected is a refusal.
fn ask(session: &str, request: &Value) -> Value {
    let answer = || -> Result<bool> {
        let mut stream = UnixStream::connect(socket_path()?)?;
        stream.set_read_timeout(Some(Duration::from_secs(1700)))?;
        let line = json!({"op": "permission", "id": session,
            "tool": request["tool_name"], "input": request["input"]});
        writeln!(stream, "{line}")?;
        let mut reply = String::new();
        BufReader::new(stream).read_line(&mut reply)?;
        Ok(serde_json::from_str::<Value>(&reply)?["allow"] == true)
    };
    if answer().unwrap_or(false) {
        json!({"behavior": "allow", "updatedInput": request["input"]})
    } else {
        json!({"behavior": "deny", "message": "Not approved by the user in Forge."})
    }
}

fn remember(scope: &Scope, args: &Value) -> Result<Value> {
    let files: Vec<String> = args["depends"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .map(str::to_owned)
        .collect();
    let text = args["text"].as_str().unwrap_or("");
    crate::learn::save(&scope.root, text, &files, args["check"].as_str())
}

fn call(scope: &Scope, session: &str, name: &str, args: &Value) -> Result<Value> {
    Ok(match name {
        "code" => {
            let limit = Duration::from_secs(args["timeout"].as_u64().unwrap_or(300).clamp(1, 900));
            code::execute(scope.clone(), args["program"].as_str().unwrap_or(""), limit)?
        }
        "run" => code::tool(scope, "run", args)?,
        "remember" => remember(scope, args)?,
        "approve" => ask(session, args),
        _ => return Err(format!("There is no tool named {name}").into()),
    })
}

fn respond(
    scope: &Scope,
    session: &str,
    with_code: bool,
    relay: bool,
    message: &Value,
) -> Option<Value> {
    let id = message.get("id")?.clone();
    let params = &message["params"];
    let result = match message["method"].as_str().unwrap_or("") {
        "initialize" => json!({
            "protocolVersion": params["protocolVersion"].as_str().unwrap_or("2025-06-18"),
            "capabilities": {"tools": {}},
            "serverInfo": {"name": "forge", "version": env!("CARGO_PKG_VERSION")}
        }),
        "tools/list" => {
            let mut list = tools(!scope.writable, with_code);
            // Interactive Claude Code asks its own permission questions.
            if let Some(list) = list.as_array_mut()
                && !relay
            {
                list.retain(|t| t["name"] != "approve");
            }
            json!({"tools": list})
        }
        "tools/call" => {
            let name = params["name"].as_str().unwrap_or("");
            let (text, failed) = match call(scope, session, name, &params["arguments"]) {
                Ok(value) => {
                    let failed = value.get("error").is_some();
                    (value.to_string(), failed)
                }
                Err(error) => (error.to_string(), true),
            };
            json!({"content": [{"type": "text", "text": text}], "isError": failed})
        }
        "ping" => json!({}),
        _ => {
            return Some(
                json!({"jsonrpc": "2.0", "id": id, "error": {"code": -32601, "message": "Unknown method"}}),
            );
        }
    };
    Some(json!({"jsonrpc": "2.0", "id": id, "result": result}))
}

pub fn serve(
    root: PathBuf,
    session: String,
    writable: bool,
    with_code: bool,
    relay: bool,
) -> Result<()> {
    std::env::set_current_dir(&root)?;
    let scope = Scope { root, writable };
    let mut out = std::io::stdout().lock();
    for line in std::io::stdin().lock().lines() {
        let Ok(message) = serde_json::from_str::<Value>(&line?) else {
            continue;
        };
        if let Some(reply) = respond(&scope, &session, with_code, relay, &message) {
            writeln!(out, "{reply}")?;
            out.flush()?;
        }
    }
    Ok(())
}
