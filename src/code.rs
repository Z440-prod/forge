//! Programmable tool execution: one JavaScript program that searches, reads, edits, builds and
//! branches on results, so a round trip to the model is not needed between steps. QuickJS has no
//! files, network or processes of its own; every effect goes through the functions below, which
//! stay inside the project sandbox.

use crate::sandbox;
use crate::util::{Result, clip};
use rquickjs::{Context, Function, Runtime};
use serde_json::{Map, Value, json};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

const CALLS: usize = 200;
const MEMORY: usize = 128 * 1024 * 1024;
const PARALLEL: usize = 8;

const PRELUDE: &str = r#"
const __unwrap = (r) => { const v = JSON.parse(r); if (v.error !== undefined) throw new Error(v.error); return v.ok; };
const __call = (name, args) => __unwrap(__host(name, JSON.stringify(args)));
globalThis.tools = {
  list: (prefix = "") => __call("list", {prefix}),
  read: (path, start = 1, count = 400) => __call("read", {path, start, count}),
  search: (pattern, prefix = "") => __call("search", {pattern, prefix}),
  write: (path, content) => __call("write", {path, content}),
  replace: (path, old, neu) => __call("replace", {path, old, new: neu}),
  run: (command, timeout = 120) => __call("run", {command, timeout}),
  status: () => __call("status", {}),
  diff: (path = "") => __call("diff", {path}),
  log: (count = 10) => __call("log", {count}),
  parallel: (calls) => __call("parallel", {calls}),
};
const __out = [];
globalThis.console = { log: (...a) => __out.push(a.map(x => typeof x === "string" ? x : JSON.stringify(x)).join(" ")) };
"#;

#[derive(Clone)]
pub struct Scope {
    pub root: PathBuf,
    pub writable: bool,
}

#[derive(Default)]
struct Ledger {
    calls: usize,
    receipts: Vec<Value>,
}

fn text<'a>(args: &'a Value, key: &str) -> &'a str {
    args[key].as_str().unwrap_or("")
}

fn files(root: &Path, prefix: &str) -> Result<Vec<String>> {
    sandbox::project(root)?;
    let listed = sandbox::git_read(root, &["ls-files", "-co", "--exclude-standard", "-z"])?;
    Ok(listed
        .split('\0')
        .filter(|p| {
            !p.is_empty() && p.starts_with(prefix) && !autorouter_core::validity::credential_like(p)
        })
        .map(str::to_owned)
        .collect())
}

fn read_text(root: &Path, path: &str) -> Result<String> {
    let file = sandbox::inside(root, path)?;
    let meta = std::fs::metadata(&file).map_err(|e| format!("{path}: {e}"))?;
    if !meta.is_file() || meta.len() > 2_000_000 {
        return Err(format!("{path}: not a text file under 2 MB").into());
    }
    String::from_utf8(std::fs::read(file)?).map_err(|_| format!("{path}: not UTF-8 text").into())
}

/// One tool call. Shared by programs and by the direct `run` tool.
pub fn tool(scope: &Scope, name: &str, args: &Value) -> Result<Value> {
    let root = &scope.root;
    Ok(match name {
        "list" => {
            let all = files(root, text(args, "prefix"))?;
            json!(all.into_iter().take(2000).collect::<Vec<_>>())
        }
        "read" => {
            let content = read_text(root, text(args, "path"))?;
            let start = args["start"].as_u64().unwrap_or(1).max(1) as usize;
            let count = args["count"].as_u64().unwrap_or(400).min(2000) as usize;
            let chosen: Vec<&str> = content.lines().skip(start - 1).take(count).collect();
            json!(clip(&chosen.join("\n"), sandbox::OUTPUT))
        }
        "search" => {
            let pattern = regex::RegexBuilder::new(text(args, "pattern"))
                .size_limit(1 << 20)
                .build()?;
            let mut found = Vec::new();
            'files: for path in files(root, text(args, "prefix"))? {
                let Ok(content) = read_text(root, &path) else {
                    continue;
                };
                for (number, line) in content.lines().enumerate() {
                    if pattern.is_match(line) {
                        found.push(
                            json!({"path": path, "line": number + 1, "text": clip(line, 240)}),
                        );
                        if found.len() == 200 {
                            break 'files;
                        }
                    }
                }
            }
            json!(found)
        }
        "write" | "replace" => {
            if !scope.writable {
                return Err("This session is read-only".into());
            }
            let path = text(args, "path");
            let file = sandbox::inside(root, path)?;
            sandbox::writable(path)?;
            let content = if name == "write" {
                text(args, "content").to_owned()
            } else {
                let current = read_text(root, path)?;
                let old = text(args, "old");
                match current.matches(old).count() {
                    1 if !old.is_empty() => current.replacen(old, text(args, "new"), 1),
                    n => {
                        return Err(format!(
                            "{path}: the old text occurs {n} times; it must occur once"
                        )
                        .into());
                    }
                }
            };
            if content.len() > 2_000_000 {
                return Err("The new content is larger than 2 MB".into());
            }
            if let Some(parent) = file.parent() {
                std::fs::create_dir_all(parent)?;
            }
            std::fs::write(&file, &content)?;
            json!({"path": path, "bytes": content.len()})
        }
        "run" => {
            let seconds = args["timeout"].as_u64().unwrap_or(120).clamp(1, 900);
            let ran = sandbox::shell(root, text(args, "command"), seconds, scope.writable)?;
            json!({"code": ran.code, "timed_out": ran.timed_out, "output": ran.output})
        }
        "status" | "diff" | "log" if sandbox::project(root).is_err() => {
            return Err("Git queries need the top folder of a git repository".into());
        }
        "status" => json!(clip(
            &sandbox::git_read(root, &["status", "--short", "--ignore-submodules=all"])?,
            sandbox::OUTPUT
        )),
        "diff" => {
            let mut command = vec![
                "diff",
                "--no-ext-diff",
                "--no-textconv",
                "--ignore-submodules=all",
                "HEAD",
            ];
            let path = text(args, "path");
            if !path.is_empty() {
                sandbox::inside(root, path)?;
                command.extend(["--", path]);
            }
            json!(clip(&sandbox::git_read(root, &command)?, sandbox::OUTPUT))
        }
        "log" => {
            let count = format!("-{}", args["count"].as_u64().unwrap_or(10).min(100));
            json!(sandbox::git_read(root, &["log", "--oneline", &count])?)
        }
        _ => return Err(format!("There is no tool named {name}").into()),
    })
}

fn receipt(
    ledger: &Mutex<Ledger>,
    name: &str,
    args: &Value,
    result: &Result<Value>,
    started: Instant,
) {
    let target = ["path", "command", "pattern", "prefix"]
        .iter()
        .find_map(|k| args[*k].as_str().filter(|v| !v.is_empty()))
        .unwrap_or("");
    if let Ok(mut ledger) = ledger.lock() {
        let exit = result.as_ref().ok().and_then(|v| v["code"].as_i64());
        ledger.receipts.push(
            json!({"tool": name, "target": clip(target, 400), "ok": result.is_ok(),
            "exit": exit, "ms": started.elapsed().as_millis() as u64}),
        );
    }
}

fn counted(scope: &Scope, ledger: &Mutex<Ledger>, name: &str, args: &Value) -> Result<Value> {
    let within = ledger.lock().is_ok_and(|mut l| {
        l.calls += 1;
        l.calls <= CALLS
    });
    if !within {
        return Err(format!("A program may make at most {CALLS} tool calls").into());
    }
    let started = Instant::now();
    let result = tool(scope, name, args);
    receipt(ledger, name, args, &result, started);
    result
}

fn dispatch(scope: &Scope, ledger: &Mutex<Ledger>, name: &str, args: &Value) -> Result<Value> {
    if name != "parallel" {
        return counted(scope, ledger, name, args);
    }
    let calls = args["calls"].as_array().cloned().unwrap_or_default();
    if calls.len() > 64 {
        return Err("parallel takes at most 64 calls".into());
    }
    // Writes would race each other, so only independent reads and commands run together.
    if calls
        .iter()
        .any(|c| matches!(text(c, "tool"), "write" | "replace" | "parallel"))
    {
        return Err("parallel runs reads, searches, git queries and commands only".into());
    }
    let mut results = Vec::with_capacity(calls.len());
    for group in calls.chunks(PARALLEL) {
        std::thread::scope(|threads| {
            let running: Vec<_> = group
                .iter()
                .map(|call| {
                    let empty = Value::Object(Map::new());
                    threads.spawn(move || {
                        let args = if call["args"].is_object() {
                            call["args"].clone()
                        } else {
                            empty
                        };
                        match counted(scope, ledger, text(call, "tool"), &args) {
                            Ok(value) => json!({"ok": value}),
                            Err(error) => json!({"error": error.to_string()}),
                        }
                    })
                })
                .collect();
            results.extend(running.into_iter().map(|t| {
                t.join()
                    .unwrap_or_else(|_| json!({"error": "the call failed"}))
            }));
        });
    }
    Ok(Value::Array(results))
}

/// Runs a program. The reply carries what it returned, what it logged and one receipt per call.
pub fn execute(scope: Scope, program: &str, limit: Duration) -> Result<Value> {
    if program.len() > 64_000 {
        return Err("The program is larger than 64 kB".into());
    }
    let runtime = Runtime::new()?;
    runtime.set_memory_limit(MEMORY);
    runtime.set_max_stack_size(1024 * 1024);
    let deadline = Instant::now() + limit;
    runtime.set_interrupt_handler(Some(Box::new(move || Instant::now() > deadline)));
    let context = Context::full(&runtime)?;
    let ledger = Arc::new(Mutex::new(Ledger::default()));
    let outcome: std::result::Result<String, String> = context.with(|ctx| {
        let held = ledger.clone();
        let host = Function::new(ctx.clone(), move |name: String, args: String| -> String {
            let args: Value = serde_json::from_str(&args).unwrap_or_default();
            match dispatch(&scope, &held, &name, &args) {
                Ok(value) => json!({"ok": value}).to_string(),
                Err(error) => json!({"error": error.to_string()}).to_string(),
            }
        })
        .map_err(|e| e.to_string())?;
        ctx.globals()
            .set("__host", host)
            .map_err(|e| e.to_string())?;
        let script = format!(
            "{PRELUDE}\nconst __value = (function () {{\n{program}\n}})();\n\
             JSON.stringify({{value: __value === undefined ? null : __value, log: __out}})"
        );
        ctx.eval::<String, _>(script).map_err(|error| {
            let thrown = ctx.catch();
            thrown
                .as_exception()
                .map(|e| {
                    format!(
                        "{}\n{}",
                        e.message().unwrap_or_default(),
                        e.stack().unwrap_or_default()
                    )
                })
                .unwrap_or_else(|| error.to_string())
        })
    });
    let receipts = ledger
        .lock()
        .map(|l| l.receipts.clone())
        .unwrap_or_default();
    Ok(match outcome {
        Ok(raw) => {
            let mut reply: Value = serde_json::from_str(&raw)?;
            if reply.to_string().len() > 2 * sandbox::OUTPUT {
                reply = json!({"truncated": clip(&reply.to_string(), 2 * sandbox::OUTPUT)});
            }
            reply["calls"] = receipts.into();
            reply
        }
        Err(error) => {
            let error = if Instant::now() > deadline {
                "The program ran past its time limit".into()
            } else {
                clip(&error, 1500)
            };
            json!({"error": error, "calls": receipts})
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn project(name: &str) -> PathBuf {
        let root = std::env::temp_dir().join(format!("forge-code-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();
        std::fs::write(root.join("a.txt"), "one\ntwo\n").unwrap();
        sandbox::git_read(&root, &["init", "-q"]).unwrap();
        root
    }

    fn run(root: &Path, writable: bool, program: &str) -> Value {
        execute(
            Scope {
                root: root.into(),
                writable,
            },
            program,
            Duration::from_secs(5),
        )
        .unwrap()
    }

    #[test]
    fn programs_branch_on_results_and_stay_inside_their_limits() {
        let root = project("flow");
        let reply = run(
            &root,
            true,
            r#"
            const hits = tools.search("two");
            if (hits.length) tools.replace("a.txt", "two", "2");
            const both = tools.parallel([{tool: "read", args: {path: "a.txt"}}, {tool: "read", args: {path: "../x"}}]);
            console.log("done");
            return [hits[0].line, both[0].ok, both[1].error !== undefined, typeof require, typeof process];
        "#,
        );
        assert_eq!(
            reply["value"],
            json!([2, "one\n2", true, "undefined", "undefined"]),
            "{reply}"
        );
        assert_eq!(reply["log"], json!(["done"]));
        assert_eq!(reply["calls"].as_array().unwrap().len(), 4);
        let refused = run(&root, false, r#"tools.write("b.txt", "x")"#);
        assert!(
            refused["error"].as_str().unwrap().contains("read-only"),
            "{refused}"
        );
        let config = run(&root, true, r#"tools.write(".claude/settings.json", "{}")"#);
        assert!(config["error"].as_str().is_some(), "{config}");
        let looped = execute(
            Scope {
                root: root.clone(),
                writable: false,
            },
            "for(;;){}",
            Duration::from_millis(200),
        )
        .unwrap();
        assert!(
            looped["error"].as_str().unwrap().contains("time limit"),
            "{looped}"
        );
        let greedy = run(
            &root,
            false,
            "for (let i = 0; i < 300; i++) tools.list(); return 1;",
        );
        assert!(
            greedy["error"].as_str().unwrap().contains("at most"),
            "{greedy}"
        );
        std::fs::remove_dir_all(root).unwrap();
    }
}
