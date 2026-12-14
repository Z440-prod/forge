//! The daemon against a stand-in `claude`: no network and no plan allowance.

use std::io::{BufRead, BufReader, Write};
use std::os::unix::fs::PermissionsExt;
use std::path::PathBuf;
use std::process::{Command, Output};

const FAKE: &str = r#"#!/bin/sh
echo "args: $*" >> "$FAKE_LOG"
echo "key: ${ANTHROPIC_API_KEY:-none}" >> "$FAKE_LOG"
while IFS= read -r line; do
  echo '{"type":"system","subtype":"init","apiKeySource":"none","model":"fake"}'
  case "$line" in
    *LIMIT*) echo '{"type":"rate_limit_event","rate_limit_info":{"status":"rejected"}}' ;;
    *OVERAGE*) echo '{"type":"rate_limit_event","rate_limit_info":{"status":"allowed","isUsingOverage":true}}' ;;
    *CRASH*) exit 3 ;;
    *SLOW*) sleep 31 ;;
    *) echo '{"type":"assistant","message":{"content":[{"type":"text","text":"done"}]}}'
       echo '{"type":"result","is_error":false,"result":"done","usage":{"output_tokens":1},"num_turns":1}' ;;
  esac
done
"#;

struct Bench {
    base: PathBuf,
}

impl Bench {
    fn new(name: &str) -> Self {
        let base = std::env::temp_dir().join(format!("forge-it-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        std::fs::create_dir_all(base.join("project")).unwrap();
        std::fs::write(base.join("claude"), FAKE).unwrap();
        std::fs::set_permissions(base.join("claude"), std::fs::Permissions::from_mode(0o755))
            .unwrap();
        assert!(
            Command::new("git")
                .args(["init", "-q"])
                .current_dir(base.join("project"))
                .status()
                .unwrap()
                .success()
        );
        Self { base }
    }

    fn forge(&self, args: &[&str]) -> Output {
        Command::new(env!("CARGO_BIN_EXE_forge"))
            .args(args)
            .current_dir(self.base.join("project"))
            .env("FORGE_HOME", self.base.join("home"))
            .env("AUTOROUTER_HOME", self.base.join("autorouter"))
            .env("FORGE_CLAUDE", self.base.join("claude"))
            .env("FAKE_LOG", self.base.join("log"))
            .env("ANTHROPIC_API_KEY", "must-not-reach-the-worker")
            .output()
            .unwrap()
    }

    fn listing(&self) -> String {
        String::from_utf8_lossy(&self.forge(&["ls"]).stdout).into_owned()
    }

    fn log(&self) -> String {
        std::fs::read_to_string(self.base.join("log")).unwrap_or_default()
    }

    fn session(&self) -> String {
        self.listing()
            .split_whitespace()
            .find(|w| w.len() == 8 && w.chars().all(|c| c.is_ascii_hexdigit()))
            .unwrap()
            .to_owned()
    }
}

impl Drop for Bench {
    fn drop(&mut self) {
        self.forge(&["shutdown"]);
        let _ = std::fs::remove_dir_all(&self.base);
    }
}

fn errors(output: &Output) -> String {
    String::from_utf8_lossy(&output.stderr).into_owned()
}

#[test]
fn a_session_survives_a_daemon_restart_and_resumes() {
    let bench = Bench::new("resume");
    let first = bench.forge(&["run", "say done"]);
    assert!(first.status.success(), "{}", errors(&first));
    assert_eq!(String::from_utf8_lossy(&first.stdout).trim(), "done");
    let id = bench.session();
    bench.forge(&["shutdown"]);
    std::thread::sleep(std::time::Duration::from_millis(2600));
    assert!(String::from_utf8_lossy(&bench.forge(&["status"]).stdout).contains("not running"));
    let second = bench.forge(&["run", "--session", &id, "again"]);
    assert!(second.status.success(), "{}", errors(&second));
    let log = bench.log();
    assert!(
        log.contains("--session-id") && log.contains("--resume"),
        "{log}"
    );
    assert!(
        log.contains("--restricted") && !log.contains("must-not-reach"),
        "{log}"
    );
}

#[test]
fn limits_overage_and_crashes_stop_the_work() {
    let bench = Bench::new("limits");
    for (prompt, expected, status) in [
        ("LIMIT", "limit is reached", "limited"),
        ("OVERAGE", "paid usage credits", "limited"),
        ("CRASH", "exited with code 3", "interrupted"),
    ] {
        let output = bench.forge(&["run", prompt]);
        assert!(!output.status.success(), "{prompt}");
        assert!(
            errors(&output).contains(expected),
            "{prompt}: {}",
            errors(&output)
        );
        assert!(
            bench.listing().contains(status),
            "{prompt}: {}",
            bench.listing()
        );
    }
}

#[test]
fn billed_models_and_plain_directories_are_refused() {
    let bench = Bench::new("refuse");
    let billed = bench.forge(&["run", "--model", "fable", "hello"]);
    assert!(
        !billed.status.success() && errors(&billed).contains("--allow-billed"),
        "{}",
        errors(&billed)
    );
    assert!(bench.log().is_empty());
    std::fs::remove_dir_all(bench.base.join("project/.git")).unwrap();
    let plain = bench.forge(&["run", "hello"]);
    assert!(
        !plain.status.success() && errors(&plain).contains("git init"),
        "{}",
        errors(&plain)
    );
}

#[test]
fn a_running_turn_can_be_cancelled_from_another_terminal() {
    let bench = Bench::new("cancel");
    std::thread::scope(|threads| {
        let running = threads.spawn(|| bench.forge(&["run", "SLOW"]));
        let started = std::time::Instant::now();
        while !bench.listing().contains("running") {
            assert!(started.elapsed().as_secs() < 10, "{}", bench.listing());
            std::thread::sleep(std::time::Duration::from_millis(50));
        }
        let cancelled = bench.forge(&["cancel", &bench.session()]);
        assert!(cancelled.status.success(), "{}", errors(&cancelled));
        let output = running.join().unwrap();
        assert!(
            !output.status.success() && errors(&output).contains("Cancelled"),
            "{}",
            errors(&output)
        );
        assert!(started.elapsed().as_secs() < 20);
    });
    assert!(bench.listing().contains("idle"), "{}", bench.listing());
}

#[test]
fn a_headless_run_refuses_permission_questions_instead_of_waiting() {
    let bench = Bench::new("permit");
    std::thread::scope(|threads| {
        let running = threads.spawn(|| bench.forge(&["run", "SLOW"]));
        let started = std::time::Instant::now();
        while !bench.listing().contains("running") {
            assert!(started.elapsed().as_secs() < 10, "{}", bench.listing());
            std::thread::sleep(std::time::Duration::from_millis(50));
        }
        // What the worker's permission tool sends.
        let id = std::fs::read_dir(bench.base.join("home/sessions"))
            .unwrap()
            .flatten()
            .find_map(|e| {
                e.file_name()
                    .to_string_lossy()
                    .strip_suffix(".json")
                    .map(str::to_owned)
            })
            .unwrap();
        let mut socket =
            std::os::unix::net::UnixStream::connect(bench.base.join("home/run/forge.sock"))
                .unwrap();
        socket
            .set_read_timeout(Some(std::time::Duration::from_secs(10)))
            .unwrap();
        writeln!(
            socket,
            r#"{{"op":"permission","id":"{id}","tool":"mcp__x__y","input":{{}}}}"#
        )
        .unwrap();
        let mut reply = String::new();
        BufReader::new(socket).read_line(&mut reply).unwrap();
        assert!(reply.contains("false"), "{reply}");
        bench.forge(&["cancel", &id]);
        let output = running.join().unwrap();
        assert!(
            errors(&output).contains("refused mcp__x__y"),
            "{}",
            errors(&output)
        );
    });
}

impl Bench {
    /// Runs `forge hook` as Claude would, with the given event on standard input.
    fn hook(&self, event: &str) -> String {
        let mut child = Command::new(env!("CARGO_BIN_EXE_forge"))
            .arg("hook")
            .env("FORGE_HOME", self.base.join("home"))
            .env("AUTOROUTER_HOME", self.base.join("autorouter"))
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::piped())
            .spawn()
            .unwrap();
        child
            .stdin
            .take()
            .unwrap()
            .write_all(event.as_bytes())
            .unwrap();
        String::from_utf8_lossy(&child.wait_with_output().unwrap().stdout).into_owned()
    }
}

#[test]
fn a_conversation_open_in_the_client_is_not_run_by_the_daemon_too() {
    let bench = Bench::new("owner");
    assert!(bench.forge(&["run", "say done"]).status.success());
    let id = std::fs::read_dir(bench.base.join("home/sessions"))
        .unwrap()
        .flatten()
        .find_map(|e| {
            e.file_name()
                .to_string_lossy()
                .strip_suffix(".json")
                .map(str::to_owned)
        })
        .unwrap();
    // This test process stands for the Claude that ran the hook.
    let reply = bench.hook(&format!(
        r#"{{"hook_event_name":"SessionStart","session_id":"{id}","cwd":"/"}}"#
    ));
    assert!(reply.contains("standard boundary"), "{reply}");
    let refused = bench.forge(&["run", "--session", &id, "again"]);
    assert!(!refused.status.success(), "{}", errors(&refused));
    assert!(
        bench.listing().contains("interrupted"),
        "{}",
        bench.listing()
    );
}

#[test]
fn nothing_is_chosen_for_the_user_and_a_choice_is_remembered() {
    let bench = Bench::new("boundary");
    let unasked = bench.forge(&[]);
    assert!(
        !unasked.status.success() && errors(&unasked).contains("forge boundary"),
        "{}",
        errors(&unasked)
    );
    assert!(bench.log().is_empty());
    assert!(bench.forge(&["boundary", "sealed"]).status.success());
    assert!(bench.forge(&["--model", "haiku"]).status.success());
    let log = bench.log();
    assert!(
        log.contains("--model haiku") && log.contains("--restricted"),
        "{log}"
    );
    assert!(!log.contains("must-not-reach"), "{log}");
}
