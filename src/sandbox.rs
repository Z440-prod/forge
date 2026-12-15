//! Commands and file access confined to one project: Velocity's Bubblewrap line (no network, no
//! capabilities, cleared environment) over the live working tree.

use crate::util::{Result, clip, home, shared, state_dir};
use autorouter_core::validity::{credential_like, digest};
use autorouter_runtime::fusion::{git, toolchain};
use std::io::Read;
use std::os::unix::process::CommandExt;
use std::path::{Component, Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

pub const OUTPUT: usize = 24_000;

pub struct Ran {
    pub code: i32,
    pub output: String,
    pub timed_out: bool,
}

/// Paths a sandboxed command may read but not change: history, hooks and agent configuration.
const PROTECTED: [&str; 4] = [".git", ".claude", ".mcp.json", ".codex"];

/// The sandbox and Forge's host-side git queries work on a real repository only. Without its own
/// `.git`, a command could create one whose settings host git would then run; and a root that
/// holds the home folder would hand over the whole home.
pub fn project(root: &Path) -> Result<()> {
    let real = root.canonicalize()?;
    if home()?.canonicalize()?.starts_with(&real) {
        return Err("Forge does not sandbox your home folder; open a project inside it".into());
    }
    if !real.join(".git").exists() {
        return Err("Forge needs the top folder of a git repository (run `git init`)".into());
    }
    Ok(())
}

pub fn argv(root: &Path, command: &[String], seconds: u64, writable: bool) -> Result<Vec<String>> {
    project(root)?;
    let state = state_dir()?;
    let found = toolchain::discover(root);
    let tools = if found.is_empty() {
        None
    } else {
        Some(toolchain::resolve(&found, &state).map_err(shared)?)
    };
    let build = state
        .join("build")
        .join(&digest(root.as_os_str().as_encoded_bytes())[..16]);
    std::fs::create_dir_all(&build)?;
    let mut args = git::verification_argv(
        command,
        root,
        seconds as f64,
        &git::Sandbox {
            writable,
            mounts: &[],
            toolchain: tools.as_ref(),
            build: tools.as_ref().map(|_| build.as_path()),
        },
    )
    .map_err(shared)?;
    let tree = root.to_str().ok_or("The project path is not valid UTF-8")?;
    let after = args
        .windows(3)
        .position(|w| w[1] == tree && w[2] == "/repo")
        .ok_or("The sandbox command has no project mount")?
        + 3;
    let binds: Vec<String> = PROTECTED
        .iter()
        .filter(|name| root.join(name).exists())
        .flat_map(|name| {
            [
                "--ro-bind".into(),
                format!("{tree}/{name}"),
                format!("/repo/{name}"),
            ]
        })
        .collect();
    let mut binds = binds;
    // Credential files read as empty: the project is mounted whole, so refusing them in the file
    // tools alone would not keep them from a shell command.
    for hidden in credentials(root)? {
        binds.extend([
            "--ro-bind".into(),
            "/dev/null".into(),
            format!("/repo/{hidden}"),
        ]);
    }
    args.splice(after..after, binds);
    Ok(args)
}

/// Credential-like files anywhere in the project, ignored ones included.
fn credentials(root: &Path) -> Result<Vec<String>> {
    const ENTRIES: usize = 200_000;
    const FOUND: usize = 500;
    let mut found = Vec::new();
    let mut pending = vec![PathBuf::new()];
    let mut seen = 0;
    while let Some(directory) = pending.pop() {
        let Ok(entries) = std::fs::read_dir(root.join(&directory)) else {
            continue;
        };
        for entry in entries.flatten() {
            seen += 1;
            if seen > ENTRIES || found.len() > FOUND {
                return Err("The project is too large to check for credential files".into());
            }
            let relative = directory.join(entry.file_name());
            let Ok(kind) = entry.file_type() else {
                continue;
            };
            let name = entry.file_name();
            if kind.is_dir() {
                // Build output and dependencies are large and are not where keys are kept.
                if !matches!(name.to_str(), Some(".git" | "target" | "node_modules")) {
                    pending.push(relative);
                }
            } else if kind.is_file()
                && let Some(text) = relative.to_str()
                && credential_like(text)
            {
                found.push(text.to_owned());
            }
        }
    }
    Ok(found)
}

pub fn kill_group(pid: u32) {
    if let Some(pid) = rustix::process::Pid::from_raw(pid as i32) {
        let _ = rustix::process::kill_process_group(pid, rustix::process::Signal::KILL);
    }
}

fn collect(
    mut stream: impl Read + Send + 'static,
    into: Arc<Mutex<Vec<u8>>>,
) -> std::thread::JoinHandle<()> {
    std::thread::spawn(move || {
        let mut chunk = [0u8; 8192];
        while let Ok(n) = stream.read(&mut chunk) {
            if n == 0 {
                break;
            }
            let Ok(mut all) = into.lock() else { break };
            if all.len() < 4 * OUTPUT {
                all.extend_from_slice(&chunk[..n]);
            }
        }
    })
}

/// Runs a shell command line inside the sandbox.
pub fn shell(root: &Path, line: &str, seconds: u64, writable: bool) -> Result<Ran> {
    let command = ["sh".into(), "-c".into(), line.to_owned()];
    let args = argv(root, &command, seconds, writable)?;
    // A protected path that does not exist yet cannot be mounted read-only, so look again after.
    let absent: Vec<&str> = PROTECTED
        .into_iter()
        .filter(|name| root.join(name).symlink_metadata().is_err())
        .collect();
    let mut ran = spawn(args, seconds)?;
    for name in absent {
        if root.join(name).symlink_metadata().is_ok() {
            // Set aside rather than deleted: the client may have written it during the command.
            let aside = format!("{name}.forge-quarantine-{}", std::process::id());
            std::fs::rename(root.join(name), root.join(&aside))?;
            ran.output += &format!(
                "\nforge: {name} may not be created from the sandbox; it was moved to {aside}"
            );
        }
    }
    Ok(ran)
}

/// A read-only run in which one project file is empty, to learn whether a command depends on it.
pub fn shell_without(root: &Path, line: &str, seconds: u64, file: &str) -> Result<Ran> {
    let command = ["sh".into(), "-c".into(), line.to_owned()];
    let mut args = argv(root, &command, seconds, false)?;
    let end = args
        .iter()
        .position(|a| a == "--")
        .ok_or("The sandbox command has no program")?;
    args.splice(
        end..end,
        [
            "--ro-bind".into(),
            "/dev/null".into(),
            format!("/repo/{file}"),
        ],
    );
    spawn(args, seconds)
}

fn spawn(args: Vec<String>, seconds: u64) -> Result<Ran> {
    let mut child = Command::new(&args[0])
        .args(&args[1..])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .process_group(0)
        .spawn()?;
    let all = Arc::new(Mutex::new(Vec::new()));
    let readers = [
        child.stdout.take().map(|s| collect(s, all.clone())),
        child.stderr.take().map(|s| collect(s, all.clone())),
    ];
    let deadline = Instant::now() + Duration::from_secs(seconds);
    let mut pause = Duration::from_millis(2);
    let (status, timed_out) = loop {
        if let Some(status) = child.try_wait()? {
            break (status.code().unwrap_or(-1), false);
        }
        if Instant::now() > deadline {
            kill_group(child.id());
            let _ = child.wait();
            break (-1, true);
        }
        std::thread::sleep(pause);
        pause = (pause * 2).min(Duration::from_millis(50));
    };
    for reader in readers.into_iter().flatten() {
        let _ = reader.join();
    }
    let bytes = all.lock().map(|a| a.clone()).unwrap_or_default();
    Ok(Ran {
        code: status,
        output: clip(&String::from_utf8_lossy(&bytes), OUTPUT),
        timed_out,
    })
}

/// A project-relative path that stays inside the project, symlinks included, and is neither
/// repository metadata nor credential-like.
pub fn inside(root: &Path, relative: &str) -> Result<PathBuf> {
    let path = Path::new(relative);
    let plain = !relative.is_empty()
        && path
            .components()
            .all(|c| matches!(c, Component::Normal(_) | Component::CurDir));
    if !plain {
        return Err(format!("{relative}: use a path inside the project").into());
    }
    if credential_like(relative) {
        return Err(format!(
            "{relative}: repository metadata and credential files are not available"
        )
        .into());
    }
    let root = root.canonicalize()?;
    let full = root.join(path);
    // The deepest part that exists decides where the rest would really land.
    let mut existing = full.as_path();
    while existing.symlink_metadata().is_err() {
        existing = existing.parent().ok_or("The path has no parent")?;
    }
    let real = existing
        .canonicalize()
        .map_err(|_| format!("{relative}: a symlink on this path leads nowhere"))?;
    if !real.starts_with(&root)
        || real
            .strip_prefix(&root)
            .is_ok_and(|r| credential_like(&r.to_string_lossy()))
    {
        return Err(format!("{relative}: leads outside the project").into());
    }
    Ok(full)
}

/// Writes may not touch history or agent configuration at any depth.
pub fn writable(relative: &str) -> Result<()> {
    if Path::new(relative).components().any(|c| {
        PROTECTED
            .iter()
            .any(|p| c.as_os_str().eq_ignore_ascii_case(p))
    }) {
        return Err(format!(
            "{relative}: repository and agent configuration cannot be changed here"
        )
        .into());
    }
    Ok(())
}

/// Host git, for reading only: repository settings cannot start a monitor, pager or diff driver.
pub fn git_read(root: &Path, args: &[&str]) -> Result<String> {
    let output = Command::new("git")
        .args([
            "-c",
            "core.fsmonitor=false",
            "-c",
            "core.hooksPath=/dev/null",
            "--no-pager",
            "-C",
        ])
        .arg(root)
        .args(args)
        .env("GIT_OPTIONAL_LOCKS", "0")
        .stdin(Stdio::null())
        .output()?;
    if !output.status.success() {
        return Err(clip(&String::from_utf8_lossy(&output.stderr), 600).into());
    }
    Ok(String::from_utf8_lossy(&output.stdout).into_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn credential_files_read_as_empty_inside_the_sandbox() {
        let root = std::env::temp_dir().join(format!("forge-hide-{}", std::process::id()));
        std::fs::create_dir_all(root.join("deploy")).unwrap();
        git_read(&root, &["init", "-q"]).unwrap();
        std::fs::write(root.join(".env"), "KEY=hidden-1").unwrap();
        std::fs::write(root.join("deploy/id_rsa"), "hidden-2").unwrap();
        std::fs::write(root.join("plain.txt"), "visible").unwrap();
        let ran = shell(
            &root,
            "cat .env deploy/id_rsa plain.txt; echo x > .env",
            20,
            true,
        )
        .unwrap();
        assert!(
            ran.output.contains("visible") && !ran.output.contains("hidden"),
            "{}",
            ran.output
        );
        assert_eq!(
            std::fs::read_to_string(root.join(".env")).unwrap(),
            "KEY=hidden-1"
        );
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn a_command_cannot_plant_configuration_the_host_would_act_on() {
        let root = std::env::temp_dir().join(format!("forge-plant-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();
        assert!(shell(&root, "git init -q", 20, true).is_err());
        assert!(!root.join(".git").exists());
        git_read(&root, &["init", "-q"]).unwrap();
        let ran = shell(
            &root,
            "mkdir .claude && echo {} > .claude/settings.local.json",
            20,
            true,
        )
        .unwrap();
        assert!(!root.join(".claude").exists(), "{}", ran.output);
        assert!(ran.output.contains("may not be created"), "{}", ran.output);
        assert!(project(&home().unwrap()).is_err());
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn paths_that_leave_the_project_are_refused() {
        let base = std::env::temp_dir().join(format!("forge-path-{}", std::process::id()));
        let root = base.join("project");
        std::fs::create_dir_all(root.join("src")).unwrap();
        std::os::unix::fs::symlink("/etc", root.join("out")).unwrap();
        std::os::unix::fs::symlink("/nowhere/x", root.join("dangling")).unwrap();
        assert!(inside(&root, "src/new/file.rs").is_ok());
        for bad in [
            "../x",
            "/etc/passwd",
            "out/passwd",
            "dangling",
            ".git/hooks/x",
            ".env",
            "a/id_rsa",
            "",
        ] {
            assert!(inside(&root, bad).is_err(), "{bad}");
        }
        std::fs::remove_dir_all(base).unwrap();
    }
}
