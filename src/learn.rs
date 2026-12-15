//! Saving discoveries to the shared notes. A note is marked verified only for a statement the
//! check itself establishes; what a model wrote beside it stays an observation.

use crate::sandbox;
use crate::util::{Result, shared};
use autorouter_core::validity::digest;
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

const SECONDS: u64 = 600;

/// The check passes, and fails when any one of the files it is said to depend on is empty.
fn depends_on(root: &Path, check: &str, files: &[String]) -> Result<bool> {
    if sandbox::shell(root, check, SECONDS, false)?.code != 0 {
        return Ok(false);
    }
    for file in files {
        sandbox::inside(root, file)?;
        if !root.join(file).is_file()
            || sandbox::shell_without(root, check, SECONDS, file)?.code == 0
        {
            return Ok(false);
        }
    }
    Ok(true)
}

/// How a saved check names this program: `forge` when that is what would run, so that the note
/// still works after an upgrade.
fn own_name() -> Result<String> {
    let this = std::env::current_exe()?;
    let installed = crate::util::home()?.join(".local/bin/forge");
    Ok(if installed.canonicalize().is_ok_and(|p| p == this) {
        "forge".into()
    } else {
        this.to_string_lossy().into_owned()
    })
}

fn record(words: Vec<String>) -> Result<Value> {
    autorouter_runtime::fusion::knowledge::record(&words).map_err(shared)
}

/// Must run with the project as the working directory.
pub fn save(root: &Path, text: &str, files: &[String], check: Option<&str>) -> Result<Value> {
    let text = text.replace('\n', " ");
    if text.starts_with("--") || text.trim().is_empty() || text.len() > 2000 {
        return Err("A note is one plain statement of at most 2000 characters".into());
    }
    let mut words = vec!["--class".to_owned(), "finding".into()];
    for file in files.iter().take(8) {
        words.extend(["--depends".into(), file.clone()]);
    }
    let check = check
        .map(str::trim)
        .filter(|c| !c.is_empty() && !c.contains('\n'));
    let relevant = match check {
        Some(line) if !files.is_empty() && files.len() <= 8 => depends_on(root, line, files)?,
        _ => false,
    };
    let Some(line) = check.filter(|_| relevant) else {
        words.push(text);
        let mut saved = record(words)?;
        if check.is_some() {
            saved["why_unverified"] =
                json!("the check does not pass, or does not depend on every listed file");
        }
        return Ok(saved);
    };
    words.push(format!(
        "`{line}` passes and fails without {}. Unproven observation alongside it: {text}",
        files.join(", ")
    ));
    // Recording runs the check again, inside the sandbox rather than on the host.
    let forge = own_name()?;
    words.extend([
        "--".into(),
        forge,
        "check".into(),
        "--".into(),
        line.to_owned(),
    ]);
    record(words)
}

/// A check that failed, then passed after only these files changed: the statement is what was seen.
pub fn repaired(check: &str, files: &[String]) -> Result<Value> {
    let mut words = vec!["--class".to_owned(), "bugfix".into()];
    for file in files.iter().take(8) {
        words.extend(["--depends".into(), file.clone()]);
    }
    words.push(format!(
        "`{}` failed, then passed after changes to {}.",
        check.replace('\n', " "),
        files.join(", ")
    ));
    let forge = own_name()?;
    words.extend([
        "--".into(),
        forge,
        "check".into(),
        "--".into(),
        check.to_owned(),
    ]);
    record(words)
}

/// Whether a command line's exit status says whether a test or build passed. In `test; echo` or
/// `test | tail` it says nothing, so those do not count.
pub fn is_check(command: &str) -> bool {
    const CHECKS: [&str; 14] = [
        "cargo test",
        "cargo build",
        "cargo check",
        "cargo clippy",
        "pytest",
        "python3 -m unittest",
        "python3 test",
        "python test",
        "npm test",
        "go test",
        "make test",
        "make check",
        "tsc ",
        "ctest",
    ];
    let line = command.trim().replace("2>&1", "");
    let chain = line.replace("&&", "\u{1}");
    !chain.contains([';', '|', '\n', '&'])
        && chain
            .split('\u{1}')
            .any(|part| CHECKS.iter().any(|c| part.trim_start().starts_with(c)))
}

/// What differs from the last commit, by content, so that two moments can be compared whatever
/// made the edit.
pub fn changes(root: &Path) -> BTreeMap<String, String> {
    let listed = sandbox::git_read(
        root,
        &[
            "ls-files",
            "-z",
            "--modified",
            "--others",
            "--deleted",
            "--exclude-standard",
        ],
    )
    .unwrap_or_default();
    listed
        .split('\0')
        .filter(|p| !p.is_empty() && !autorouter_core::validity::credential_like(p))
        .take(400)
        .map(|p| {
            let file = root.join(p);
            let small = file
                .metadata()
                .is_ok_and(|m| m.is_file() && m.len() < 2_000_000);
            let mark = small
                .then(|| std::fs::read(&file).ok())
                .flatten()
                .map(|raw| digest(&raw))
                .unwrap_or_default();
            (p.to_owned(), mark)
        })
        .collect()
}

/// Files whose content is not what it was.
pub fn between(before: &BTreeMap<String, String>, after: &BTreeMap<String, String>) -> Vec<String> {
    let names: BTreeSet<&String> = before.keys().chain(after.keys()).collect();
    names
        .into_iter()
        .filter(|n| before.get(*n) != after.get(*n))
        .cloned()
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn exploration_is_not_a_check_and_an_unrelated_pass_proves_nothing() {
        assert!(is_check("cd x && cargo test --offline") && is_check("python3 test_cart.py"));
        for exploring in [
            "ls missing",
            "grep -r foo .",
            "cat nothing",
            "test -f x",
            "git log",
            "cargo test; echo done",
            "pytest | tail -3",
            "make test || true",
        ] {
            assert!(!is_check(exploring), "{exploring}");
        }
        let root = std::env::temp_dir().join(format!("forge-learn-{}", std::process::id()));
        std::fs::create_dir_all(&root).unwrap();
        sandbox::git_read(&root, &["init", "-q"]).unwrap();
        std::fs::write(root.join("value"), "7\n").unwrap();
        let files = ["value".to_owned()];
        assert!(depends_on(&root, "grep -q 7 value", &files).unwrap());
        assert!(!depends_on(&root, "true", &files).unwrap());
        assert!(!depends_on(&root, "false", &files).unwrap());
        std::fs::remove_dir_all(root).unwrap();
    }
}
