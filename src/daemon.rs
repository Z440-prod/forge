//! The persistent runtime: sessions that outlive their terminals. Only prompts a person submitted
//! are ever sent, so an idle daemon consumes no allowance.

use crate::caps::Registry;
use crate::claude::{self, Mode, Spec};
use crate::learn;
use crate::profile::{self, Delegation, Profile};
use crate::route::{self, Choice};
use crate::sandbox::kill_group;
use crate::util::{Result, clip, now, socket_path, state_dir, uuid};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet, HashMap, VecDeque};
use std::io::{BufRead, BufReader, Read, Write};
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::{Path, PathBuf};
use std::process::ChildStdin;
use std::sync::mpsc::{Sender, SyncSender, sync_channel};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant};

const QUEUE: usize = 32;
const PROMPT: usize = 256 * 1024;
const REPLAY: usize = 2000;
const IDLE_WORKER: Duration = Duration::from_secs(15 * 60);

#[derive(Clone, Default, Serialize, Deserialize)]
pub struct Usage {
    pub input: u64,
    pub cache_read: u64,
    pub cache_write: u64,
    pub output: u64,
    pub requests: u64,
}

#[derive(Clone, Serialize, Deserialize)]
pub struct Meta {
    pub id: String,
    pub root: PathBuf,
    pub title: String,
    pub model: String,
    pub effort: String,
    /// The operator chose the model or effort; routing leaves them alone.
    pub manual: bool,
    pub mode: Mode,
    pub code_mode: bool,
    pub allow_billed: bool,
    /// Claude has a conversation under this ID, so the next worker resumes it.
    pub started: bool,
    pub updated: u64,
    pub turns: u64,
    pub failures: u8,
    /// idle, running, waiting, limited or interrupted.
    pub status: String,
    pub queue: VecDeque<String>,
    pub usage: Usage,
    #[serde(default)]
    pub profile: Profile,
    #[serde(default)]
    pub profile_manual: bool,
    #[serde(default)]
    pub delegation: Delegation,
    /// Capabilities this conversation has; it only grows unless the operator drops one.
    #[serde(default)]
    pub active: BTreeSet<String>,
    #[serde(default)]
    pub dropped: BTreeSet<String>,
    /// Tokens the last request carried.
    #[serde(default)]
    pub context: u64,
    /// What Claude reported about each MCP server at start.
    #[serde(default)]
    pub mcp: BTreeMap<String, String>,
}

struct Worker {
    stdin: ChildStdin,
    pid: u32,
    generation: u64,
    config: String,
}

/// Anything here differing means the worker must be restarted to match.
fn configuration(meta: &Meta) -> String {
    format!(
        "{} {} {:?} {} {} {:?}",
        meta.model,
        meta.effort,
        meta.mode,
        meta.code_mode,
        meta.profile == Profile::Quick,
        meta.active
    )
}

struct Session {
    meta: Meta,
    worker: Option<Worker>,
    /// Attached clients by connection number.
    subscribers: Vec<(u64, SyncSender<String>)>,
    pending: HashMap<u64, Sender<bool>>,
    /// Notes this conversation carries, and the text last sent for them.
    notes: Vec<Value>,
    sent_notes: Option<String>,
    touched: Instant,
    turn: Option<Instant>,
    /// Checks that are failing, with what had changed when each first did.
    broken: BTreeMap<String, BTreeMap<String, String>>,
    /// Commands of `run` calls that have not returned.
    running: HashMap<String, String>,
    changed_at_start: BTreeMap<String, String>,
    passed: bool,
}

impl Session {
    fn new(meta: Meta) -> Self {
        Self {
            meta,
            worker: None,
            subscribers: Vec::new(),
            pending: HashMap::new(),
            notes: Vec::new(),
            sent_notes: None,
            touched: Instant::now(),
            turn: None,
            broken: BTreeMap::new(),
            running: HashMap::new(),
            changed_at_start: BTreeMap::new(),
            passed: false,
        }
    }

    /// Notes a check's outcome. Returns the files that repaired it, when it just went from failing
    /// to passing with edits in between.
    fn checked(&mut self, command: &str, exit: i64) -> Option<Vec<String>> {
        if !learn::is_check(command) {
            return None;
        }
        if exit != 0 {
            if !self.broken.contains_key(command) {
                let now = learn::changes(&self.meta.root);
                self.broken.insert(command.into(), now);
            }
            return None;
        }
        self.passed = true;
        let before = self.broken.remove(command)?;
        let files = learn::between(&before, &learn::changes(&self.meta.root));
        (!files.is_empty() && files.len() <= 8).then_some(files)
    }
}

struct Hub {
    directory: PathBuf,
    sessions: BTreeMap<String, Session>,
    counter: u64,
}

type Shared = Arc<Mutex<Hub>>;

fn lock(hub: &Shared) -> MutexGuard<'_, Hub> {
    hub.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
}

impl Hub {
    fn save(&self, id: &str) {
        let Some(session) = self.sessions.get(id) else {
            return;
        };
        let path = self.directory.join(format!("{id}.json"));
        let temporary = path.with_extension("tmp");
        if let Ok(raw) = serde_json::to_vec(&session.meta)
            && std::fs::write(&temporary, raw).is_ok()
        {
            let _ = std::fs::rename(temporary, path);
        }
    }

    /// Sends to everyone attached; a client that stopped reading is dropped.
    fn broadcast(&mut self, id: &str, event: &Value) {
        if let Some(session) = self.sessions.get_mut(id) {
            let line = event.to_string();
            session
                .subscribers
                .retain(|(_, s)| s.try_send(line.clone()).is_ok());
        }
    }

    /// Broadcasts and keeps the event for later attachers.
    fn record(&mut self, id: &str, event: &Value) {
        let path = self.directory.join(format!("{id}.jsonl"));
        if let Ok(mut file) = std::fs::File::options()
            .create(true)
            .append(true)
            .open(path)
        {
            let _ = writeln!(file, "{event}");
        }
        self.broadcast(id, event);
    }

    fn state(&mut self, id: &str) {
        let Some(session) = self.sessions.get_mut(id) else {
            return;
        };
        session.meta.updated = now();
        let event = json!({"ev": "state", "session": session.meta, "backend": claude::BACKEND,
            "worker": session.worker.is_some()});
        self.save(id);
        self.broadcast(id, &event);
    }

    fn note(&mut self, id: &str, text: impl Into<String>) {
        self.record(id, &json!({"ev": "note", "text": text.into()}));
    }

    /// A turn that stops without a result. Attached clients are told it is over.
    fn abort(&mut self, id: &str, why: String, status: &str) {
        self.stop_worker(id);
        self.note(id, why);
        self.record(id, &json!({"ev": "ended", "status": status}));
        finish(self, id, status);
    }

    /// Ends the worker process. A later prompt resumes the same conversation in a new one.
    fn stop_worker(&mut self, id: &str) {
        let Some(session) = self.sessions.get_mut(id) else {
            return;
        };
        session.turn = None;
        for (_, waiting) in session.pending.drain() {
            let _ = waiting.send(false);
        }
        if let Some(worker) = session.worker.take() {
            let pid = worker.pid;
            drop(worker.stdin);
            if let Some(process) = rustix::process::Pid::from_raw(pid as i32) {
                let _ = rustix::process::kill_process_group(process, rustix::process::Signal::TERM);
            }
            std::thread::spawn(move || {
                std::thread::sleep(Duration::from_secs(2));
                kill_group(pid);
            });
        }
    }
}

fn start_worker(shared: &Shared, hub: &mut Hub, id: &str) -> Result<()> {
    hub.counter += 1;
    let generation = hub.counter;
    let session = hub.sessions.get_mut(id).ok_or("No such session")?;
    let meta = session.meta.clone();
    let registry = Registry::load();
    let mut child = claude::spawn(&Spec {
        profile: meta.profile,
        active: &meta.active,
        registry: &registry,
        root: &meta.root,
        session: &meta.id,
        resume: meta.started,
        model: &meta.model,
        effort: &meta.effort,
        mode: meta.mode,
        code_mode: meta.code_mode,
    })?;
    let stdin = child.stdin.take().ok_or("The worker has no input")?;
    let stdout = child.stdout.take().ok_or("The worker has no output")?;
    let mut stderr = child
        .stderr
        .take()
        .ok_or("The worker has no error stream")?;
    session.worker = Some(Worker {
        stdin,
        pid: child.id(),
        generation,
        config: configuration(&meta),
    });
    let tail = Arc::new(Mutex::new(Vec::new()));
    let held = tail.clone();
    std::thread::spawn(move || {
        let mut chunk = [0u8; 1024];
        while let Ok(n) = stderr.read(&mut chunk) {
            if n == 0 {
                break;
            }
            if let Ok(mut all) = held.lock() {
                all.extend_from_slice(&chunk[..n]);
                let excess = all.len().saturating_sub(2000);
                all.drain(..excess);
            }
        }
    });
    let shared = shared.clone();
    let id = id.to_owned();
    std::thread::spawn(move || {
        for line in BufReader::new(stdout).lines() {
            let Ok(line) = line else { break };
            let Ok(message) = serde_json::from_str::<Value>(&line) else {
                continue;
            };
            for event in claude::events(&message) {
                on_event(&shared, &id, generation, event);
            }
        }
        let code = child.wait().ok().and_then(|s| s.code()).unwrap_or(-1);
        let errors = tail
            .lock()
            .map(|t| String::from_utf8_lossy(&t).trim().to_owned())
            .unwrap_or_default();
        worker_ended(&shared, &id, generation, code, &errors);
    });
    Ok(())
}

fn current(hub: &Hub, id: &str, generation: u64) -> bool {
    hub.sessions
        .get(id)
        .and_then(|s| s.worker.as_ref())
        .is_some_and(|w| w.generation == generation)
}

fn on_event(shared: &Shared, id: &str, generation: u64, event: Value) {
    let mut hub = lock(shared);
    if !current(&hub, id, generation) {
        return;
    }
    let Some(session) = hub.sessions.get_mut(id) else {
        return;
    };
    session.touched = Instant::now();
    match event["ev"].as_str().unwrap_or("") {
        "delta" | "thinking" => hub.broadcast(id, &event),
        "init" => {
            session.meta.started = true;
            session.meta.mcp = event["mcp"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(|s| Some((s["name"].as_str()?.into(), s["status"].as_str()?.into())))
                .filter(|(name, _): &(String, String)| name != "forge")
                .collect();
            let billed = event["key_source"] != "none" && !session.meta.allow_billed;
            hub.record(id, &event);
            if billed {
                hub.abort(
                    id,
                    "Stopped: Claude reported an API key, which would bill separately.".into(),
                    "idle",
                );
            }
        }
        "limit" => {
            let info = &event["info"];
            let overage = info["isUsingOverage"] == true && !session.meta.allow_billed;
            let refused = info["status"]
                .as_str()
                .is_some_and(|s| !s.starts_with("allowed"));
            hub.broadcast(id, &event);
            if overage || refused {
                let why = if overage {
                    "it would now use paid usage credits"
                } else {
                    "the plan's limit is reached"
                };
                hub.abort(
                    id,
                    format!("Stopped because {why}. Queued work waits for /resume."),
                    "limited",
                );
            }
        }
        "compacted" => {
            // The conversation no longer holds what was sent before.
            session.sent_notes = None;
            hub.record(id, &event);
        }
        "tool" => {
            let input = &event["input"];
            if event["name"] == "mcp__forge__run"
                && let (Some(call), Some(command)) =
                    (event["id"].as_str(), input["command"].as_str())
            {
                session.running.insert(call.into(), command.into());
            }
            hub.record(id, &event);
        }
        "tool_result" => {
            let mut repaired = Vec::new();
            if let Some(command) = event["id"].as_str().and_then(|c| session.running.remove(c))
                && let Some(exit) = event["exit"].as_i64()
                && let Some(files) = session.checked(&command, exit)
            {
                repaired.push((command, files));
            }
            for call in event["calls"].as_array().into_iter().flatten() {
                let target = call["target"].as_str().unwrap_or("");
                if call["tool"] == "run"
                    && let Some(exit) = call["exit"].as_i64()
                    && let Some(files) = session.checked(target, exit)
                {
                    repaired.push((target.to_owned(), files));
                }
            }
            let root = session.meta.root.clone();
            hub.record(id, &event);
            for (check, files) in repaired {
                remember(shared.clone(), id.to_owned(), root.clone(), check, files);
            }
        }
        "turn" => {
            let usage = &event["usage"];
            let total = &mut session.meta.usage;
            let add = |key: &str| usage[key].as_u64().unwrap_or(0);
            total.input += add("input_tokens");
            total.cache_read += add("cache_read_input_tokens");
            total.cache_write += add("cache_creation_input_tokens");
            total.output += add("output_tokens");
            total.requests += event["requests"].as_u64().unwrap_or(0);
            session.meta.turns += 1;
            if let Some(last) = usage["iterations"].as_array().and_then(|i| i.last()) {
                let part = |key: &str| last[key].as_u64().unwrap_or(0);
                session.meta.context = part("input_tokens")
                    + part("cache_read_input_tokens")
                    + part("cache_creation_input_tokens");
            }
            // Only a check left failing after edits counts against the model; a command that
            // fails while looking around means nothing.
            if !session.broken.is_empty()
                && learn::changes(&session.meta.root) != session.changed_at_start
            {
                session.meta.failures = session.meta.failures.saturating_add(1);
            } else if session.passed && session.broken.is_empty() {
                session.meta.failures = 0;
            }
            hub.record(id, &event);
            finish(&mut hub, id, "idle");
            pump(shared, &mut hub, id);
        }
        _ => hub.record(id, &event),
    }
}

/// Saves a repair to the shared notes, in its own process: recording reads the working directory.
fn remember(shared: Shared, id: String, root: PathBuf, check: String, files: Vec<String>) {
    std::thread::spawn(move || {
        let saved = std::env::current_exe().and_then(|forge| {
            std::process::Command::new(forge)
                .args(["learn", "--check", &check, "--"])
                .args(&files)
                .current_dir(&root)
                .stdin(std::process::Stdio::null())
                .output()
        });
        if saved.is_ok_and(|o| o.status.success()) {
            let text = format!("Saved a verified repair of `{check}` to the project notes.");
            lock(&shared).note(&id, text);
        }
    });
}

fn finish(hub: &mut Hub, id: &str, status: &str) {
    if let Some(session) = hub.sessions.get_mut(id) {
        session.turn = None;
        session.meta.status = status.into();
    }
    hub.state(id);
}

fn worker_ended(shared: &Shared, id: &str, generation: u64, code: i32, errors: &str) {
    let mut hub = lock(shared);
    if !current(&hub, id, generation) {
        return;
    }
    let Some(session) = hub.sessions.get_mut(id) else {
        return;
    };
    session.worker = None;
    let busy = session.turn.is_some();
    // The two ways a conversation ID and its history can disagree are both repairable.
    if errors.contains("No conversation found") {
        session.meta.started = false;
    } else if errors.contains("already in use") {
        session.meta.started = true;
    }
    if busy {
        hub.abort(
            id,
            format!("Claude exited with code {code}. {}", clip(errors, 800)),
            "interrupted",
        );
    } else {
        hub.state(id);
    }
}

/// Sends the next queued prompt if the session is free.
fn pump(shared: &Shared, hub: &mut Hub, id: &str) {
    let Some(session) = hub.sessions.get_mut(id) else {
        return;
    };
    if session.turn.is_some() || session.meta.status != "idle" {
        return;
    }
    let Some(prompt) = session.meta.queue.pop_front() else {
        return;
    };
    // Two workers writing one conversation would interleave it.
    if let Some(pid) = crate::official::owner(id) {
        session.meta.queue.push_front(prompt);
        session.meta.status = "interrupted".into();
        hub.note(id, format!("This conversation is open in the interactive client (process {pid}). Close it there, then /resume."));
        hub.record(id, &json!({"ev": "ended", "status": "interrupted"}));
        hub.state(id);
        return;
    }
    let Some(session) = hub.sessions.get_mut(id) else {
        return;
    };
    session.changed_at_start = learn::changes(&session.meta.root);
    session.passed = false;
    let meta = &mut session.meta;
    if !meta.profile_manual {
        let asked = Profile::classify(&prompt, meta.failures);
        meta.profile = if meta.turns == 0 {
            asked
        } else {
            meta.profile.max(asked)
        };
    }
    if !meta.manual {
        let choice = if meta.profile_manual {
            route::for_profile(meta.profile)
        } else if meta.turns == 0 {
            route::choose(&prompt, meta.failures)
        } else {
            let held = Choice {
                model: meta.model.clone(),
                effort: meta.effort.clone(),
                reason: String::new(),
            };
            route::follow_up(&held, &prompt, meta.failures)
        };
        meta.model = choice.model;
        meta.effort = choice.effort;
    }
    let wanted = profile::wanted(&prompt, meta.profile, meta.delegation, &Registry::load());
    meta.active
        .extend(wanted.difference(&meta.dropped).cloned());
    let wanted = configuration(meta);
    if session.worker.as_ref().is_some_and(|w| w.config != wanted) {
        hub.stop_worker(id);
    }
    if hub.sessions.get(id).is_some_and(|s| s.worker.is_none())
        && let Err(error) = start_worker(shared, hub, id)
    {
        if let Some(session) = hub.sessions.get_mut(id) {
            session.meta.queue.push_front(prompt);
        }
        hub.abort(id, error.to_string(), "interrupted");
        return;
    }
    let Some(session) = hub.sessions.get_mut(id) else {
        return;
    };
    // A command for Claude Code itself must arrive alone.
    let recalled = (!prompt.starts_with('/'))
        .then(|| {
            autorouter_runtime::recall::turn(
                &session.meta.root,
                "anthropic",
                &prompt,
                &mut session.notes,
            )
        })
        .flatten();
    // Unchanged notes are already in the conversation.
    let context = recalled.filter(|text| session.sent_notes.as_ref() != Some(text));
    if let Some(text) = &context {
        session.sent_notes = Some(text.clone());
    }
    let line = claude::user_message(context.as_deref(), &prompt);
    session.turn = Some(Instant::now());
    session.meta.status = "running".into();
    let written = session.worker.as_mut().is_some_and(|w| {
        writeln!(w.stdin, "{line}")
            .and_then(|()| w.stdin.flush())
            .is_ok()
    });
    let notes = context.as_ref().map_or(0, |_| session.notes.len());
    hub.record(id, &json!({"ev": "user", "text": prompt, "notes": notes}));
    hub.state(id);
    if !written {
        hub.abort(id, "Claude stopped accepting input.".into(), "interrupted");
    }
}

fn repository(directory: &Path) -> Result<PathBuf> {
    let directory = directory.canonicalize()?;
    let root = crate::sandbox::git_read(&directory, &["rev-parse", "--show-toplevel"])
        .map_err(|_| "Forge works in a git repository; run git init here first")?;
    Ok(PathBuf::from(root.trim()))
}

fn settings(meta: &mut Meta, request: &Value) -> Result<()> {
    if request["allow_billed"] == true {
        meta.allow_billed = true;
    }
    if let Some(model) = request["model"].as_str() {
        if model == "auto" {
            meta.manual = false;
        } else {
            if route::billed(model) && !meta.allow_billed {
                return Err(format!(
                    "{model} can bill usage credits; allow it explicitly with --allow-billed"
                )
                .into());
            }
            meta.model = model.into();
            meta.manual = true;
        }
    }
    if let Some(effort) = request["effort"].as_str() {
        if !route::EFFORTS.contains(&effort) {
            return Err("Effort is low, medium, high, xhigh or max".into());
        }
        meta.effort = effort.into();
        meta.manual = true;
    }
    if let Some(mode) = request["mode"].as_str() {
        meta.mode = Mode::parse(mode).ok_or("Mode is read, edit or ask")?;
    }
    if let Some(name) = request["profile"].as_str() {
        if name == "auto" {
            meta.profile_manual = false;
        } else {
            meta.profile =
                Profile::parse(name).ok_or("Profile is quick, standard, deep or auto")?;
            meta.profile_manual = true;
        }
    }
    if let Some(policy) = request["agents"].as_str() {
        meta.delegation = Delegation::parse(policy).ok_or("Agents is off, auto or on")?;
        if meta.delegation == Delegation::Off {
            meta.active.remove(profile::AGENTS);
        }
    }
    for name in request["use"]
        .as_str()
        .into_iter()
        .flat_map(|s| s.split(','))
    {
        let registry = Registry::load();
        let known = [profile::SKILLS, profile::AGENTS].contains(&name)
            || registry.mcp.get(name).is_some_and(|s| s.approved);
        if !known {
            return Err(
                format!("{name} is not an approved capability; see forge capabilities").into(),
            );
        }
        meta.active.insert(name.into());
        meta.dropped.remove(name);
    }
    if let Some(name) = request["drop"].as_str() {
        meta.active.remove(name);
        meta.dropped.insert(name.into());
    }
    if let Some(code_mode) = request["code_mode"].as_bool() {
        meta.code_mode = code_mode;
    }
    Ok(())
}

fn send(stream: &SyncSender<String>, event: Value) {
    let _ = stream.send(event.to_string());
}

fn handle(shared: &Shared, client: u64, out: &SyncSender<String>, request: &Value) -> Result<()> {
    let op = request["op"].as_str().unwrap_or("");
    let id = request["id"].as_str().unwrap_or("").to_owned();
    if op == "permission" {
        return permission(shared, out, &id, request);
    }
    let mut hub = lock(shared);
    match op {
        "ping" => send(
            out,
            json!({"ev": "pong", "pid": std::process::id(), "version": env!("CARGO_PKG_VERSION"), "build": crate::BUILD}),
        ),
        "list" => {
            let mut all: Vec<&Meta> = hub.sessions.values().map(|s| &s.meta).collect();
            all.sort_by_key(|m| std::cmp::Reverse(m.updated));
            send(out, json!({"ev": "sessions", "sessions": all}));
        }
        "new" => {
            let root = repository(Path::new(
                request["dir"].as_str().ok_or("A directory is required")?,
            ))?;
            let mut meta = Meta {
                id: uuid()?,
                root,
                title: String::new(),
                model: "sonnet".into(),
                effort: "medium".into(),
                manual: false,
                mode: Mode::Edit,
                code_mode: true,
                allow_billed: false,
                started: false,
                updated: now(),
                turns: 0,
                failures: 0,
                status: "idle".into(),
                queue: VecDeque::new(),
                usage: Usage::default(),
                profile: Profile::default(),
                profile_manual: false,
                delegation: Delegation::default(),
                active: BTreeSet::new(),
                dropped: BTreeSet::new(),
                context: 0,
                mcp: BTreeMap::new(),
            };
            settings(&mut meta, request)?;
            // Continue a conversation that began in the interactive client.
            if let Some(adopted) = request["adopt"].as_str() {
                let plain = adopted.len() == 36
                    && adopted.chars().all(|c| c.is_ascii_hexdigit() || c == '-');
                if !plain {
                    return Err("A full session ID is required".into());
                }
                if hub.sessions.contains_key(adopted) {
                    send(out, json!({"ev": "created", "id": adopted}));
                    return Ok(());
                }
                meta.id = adopted.into();
                meta.started = true;
            }
            let id = meta.id.clone();
            hub.sessions.insert(id.clone(), Session::new(meta));
            hub.save(&id);
            send(out, json!({"ev": "created", "id": id}));
        }
        "shutdown" => {
            let ids: Vec<String> = hub.sessions.keys().cloned().collect();
            for id in ids {
                hub.stop_worker(&id);
            }
            send(out, json!({"ev": "bye"}));
            let socket = socket_path();
            std::thread::spawn(move || {
                std::thread::sleep(Duration::from_millis(2300));
                if let Ok(socket) = socket {
                    let _ = std::fs::remove_file(socket);
                }
                std::process::exit(0);
            });
        }
        _ => {
            let session = hub.sessions.get_mut(&id).ok_or("No such session")?;
            match op {
                "attach" => {
                    // Holding the hub while replaying keeps history and live events in order.
                    let path = state_dir()?.join("sessions").join(format!("{id}.jsonl"));
                    let history = std::fs::read_to_string(path).unwrap_or_default();
                    let lines: Vec<&str> = history.lines().collect();
                    for line in &lines[lines.len().saturating_sub(REPLAY)..] {
                        let _ = out.send((*line).to_owned());
                    }
                    let state = json!({"ev": "state", "session": session.meta, "backend": claude::BACKEND,
                        "worker": session.worker.is_some()});
                    send(out, state);
                    send(out, json!({"ev": "ready"}));
                    session.subscribers.push((client, out.clone()));
                }
                "prompt" => {
                    let text = request["text"].as_str().unwrap_or("").trim().to_owned();
                    if text.is_empty() || text.len() > PROMPT {
                        return Err("A prompt of at most 256 KiB is required".into());
                    }
                    if session.meta.queue.len() >= QUEUE {
                        return Err("The queue is full".into());
                    }
                    if session.meta.title.is_empty() {
                        session.meta.title =
                            text.lines().next().unwrap_or("").chars().take(72).collect();
                    }
                    session.meta.queue.push_back(text);
                    if session.meta.status == "interrupted" {
                        session.meta.status = "idle".into();
                    }
                    send(
                        out,
                        json!({"ev": "accepted", "queued": session.meta.queue.len()}),
                    );
                    hub.state(&id);
                    pump(shared, &mut hub, &id);
                }
                "resume" => {
                    if session.turn.is_none() {
                        session.meta.status = "idle".into();
                        hub.state(&id);
                        pump(shared, &mut hub, &id);
                    }
                }
                "cancel" => {
                    let dropped = session.meta.queue.len();
                    session.meta.queue.clear();
                    if session.turn.is_some() {
                        hub.abort(
                            &id,
                            format!("Cancelled. {dropped} queued prompt(s) dropped."),
                            "idle",
                        );
                    } else {
                        hub.state(&id);
                    }
                    send(out, json!({"ev": "cancelled"}));
                }
                "set" => {
                    let mut meta = session.meta.clone();
                    settings(&mut meta, request)?;
                    session.meta = meta;
                    hub.state(&id);
                    send(out, json!({"ev": "accepted"}));
                }
                "permit" => {
                    let number = request["request"].as_u64().unwrap_or(0);
                    let allow = request["allow"] == true;
                    if let Some(waiting) = session.pending.remove(&number) {
                        let _ = waiting.send(allow);
                        hub.record(
                            &id,
                            &json!({"ev": "permitted", "request": number, "allow": allow}),
                        );
                    }
                }
                // The terminal is handing the conversation to the official client.
                "release" => {
                    if session.turn.is_some() {
                        return Err("Cancel the running turn first".into());
                    }
                    session.meta.started = true;
                    hub.stop_worker(&id);
                    hub.state(&id);
                    send(out, json!({"ev": "accepted"}));
                }
                "remove" => {
                    if session.turn.is_some() {
                        return Err("Cancel the running turn first".into());
                    }
                    hub.stop_worker(&id);
                    hub.sessions.remove(&id);
                    for extension in ["json", "jsonl"] {
                        let _ =
                            std::fs::remove_file(hub.directory.join(format!("{id}.{extension}")));
                    }
                    send(out, json!({"ev": "removed"}));
                }
                _ => return Err(format!("Unknown operation {op}").into()),
            }
        }
    }
    Ok(())
}

/// Puts a permission question to whoever is attached; with nobody there the answer is no.
fn permission(shared: &Shared, out: &SyncSender<String>, id: &str, request: &Value) -> Result<()> {
    let (answer, waiting) = std::sync::mpsc::channel();
    {
        let mut hub = lock(shared);
        hub.counter += 1;
        let number = hub.counter;
        let session = hub.sessions.get_mut(id).ok_or("No such session")?;
        if session.subscribers.is_empty() {
            hub.note(
                id,
                format!(
                    "Refused {} because nobody was attached to approve it.",
                    request["tool"].as_str().unwrap_or("a tool")
                ),
            );
            send(out, json!({"allow": false}));
            return Ok(());
        }
        session.pending.insert(number, answer);
        session.meta.status = "waiting".into();
        hub.state(id);
        hub.broadcast(id, &json!({"ev": "permission", "request": number, "tool": request["tool"], "input": request["input"]}));
    }
    let allow = waiting
        .recv_timeout(Duration::from_secs(1650))
        .unwrap_or(false);
    let mut hub = lock(shared);
    if let Some(session) = hub.sessions.get_mut(id)
        && session.meta.status == "waiting"
    {
        session.meta.status = "running".into();
        hub.state(id);
    }
    send(out, json!({"allow": allow}));
    Ok(())
}

fn serve_client(shared: Shared, client: u64, stream: UnixStream) {
    let Ok(mut writer) = stream.try_clone() else {
        return;
    };
    let (out, queued) = sync_channel::<String>(REPLAY + 4096);
    std::thread::spawn(move || {
        while let Ok(line) = queued.recv() {
            if writeln!(writer, "{line}").is_err() {
                break;
            }
        }
    });
    let mut reader = BufReader::new(stream);
    loop {
        let mut line = String::new();
        match (&mut reader).take(PROMPT as u64 * 8).read_line(&mut line) {
            Ok(n) if n > 0 && line.ends_with('\n') => {}
            _ => break,
        }
        let Ok(request) = serde_json::from_str::<Value>(&line) else {
            break;
        };
        if let Err(error) = handle(&shared, client, &out, &request) {
            send(&out, json!({"ev": "error", "text": error.to_string()}));
        }
    }
    detach(&shared, client);
}

/// Forgets a client. Questions that now have nobody to answer them are refused.
fn detach(shared: &Shared, client: u64) {
    let mut hub = lock(shared);
    for session in hub.sessions.values_mut() {
        let attached = session.subscribers.len();
        session.subscribers.retain(|(number, _)| *number != client);
        if attached > 0 && session.subscribers.is_empty() {
            for (_, waiting) in session.pending.drain() {
                let _ = waiting.send(false);
            }
        }
    }
}

fn load(directory: &Path) -> BTreeMap<String, Session> {
    let mut sessions = BTreeMap::new();
    for entry in std::fs::read_dir(directory).into_iter().flatten().flatten() {
        let path = entry.path();
        if path.extension().is_none_or(|e| e != "json") {
            continue;
        }
        let Some(mut meta) = std::fs::read(&path)
            .ok()
            .and_then(|raw| serde_json::from_slice::<Meta>(&raw).ok())
        else {
            continue;
        };
        if meta.status == "running" || meta.status == "waiting" {
            meta.status = "interrupted".into();
        }
        sessions.insert(meta.id.clone(), Session::new(meta));
    }
    sessions
}

/// Ends turns that ran too long and lets idle workers go.
fn supervise(shared: &Shared, limit: Duration) {
    loop {
        std::thread::sleep(Duration::from_secs(5));
        let mut hub = lock(shared);
        let overdue: Vec<(String, bool)> = hub
            .sessions
            .iter()
            .filter_map(|(id, s)| match s.turn {
                Some(started) if started.elapsed() > limit => Some((id.clone(), true)),
                None if s.worker.is_some() && s.touched.elapsed() > IDLE_WORKER => {
                    Some((id.clone(), false))
                }
                _ => None,
            })
            .collect();
        for (id, running) in overdue {
            if running {
                hub.abort(
                    &id,
                    "Stopped: the turn exceeded its time budget.".into(),
                    "interrupted",
                );
            } else {
                hub.stop_worker(&id);
                hub.state(&id);
            }
        }
    }
}

pub fn run() -> Result<()> {
    let state = state_dir()?;
    let single = std::fs::File::options()
        .create(true)
        .append(true)
        .open(state.join("daemon.lock"))?;
    if single.try_lock().is_err() {
        return Ok(());
    }
    let directory = state.join("sessions");
    std::fs::create_dir_all(&directory)?;
    let socket = socket_path()?;
    let _ = std::fs::remove_file(&socket);
    let listener = UnixListener::bind(&socket)?;
    let shared: Shared = Arc::new(Mutex::new(Hub {
        sessions: load(&directory),
        directory,
        counter: 0,
    }));
    let minutes = std::env::var("FORGE_TURN_MINUTES")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(30u64);
    let watched = shared.clone();
    std::thread::spawn(move || supervise(&watched, Duration::from_secs(minutes * 60)));
    for (client, stream) in listener.incoming().enumerate() {
        let Ok(stream) = stream else { continue };
        let shared = shared.clone();
        std::thread::Builder::new()
            .stack_size(512 * 1024)
            .spawn(move || serve_client(shared, client as u64, stream))?;
    }
    drop(single);
    Ok(())
}
