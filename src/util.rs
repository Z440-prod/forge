use std::path::PathBuf;
use std::time::{SystemTime, UNIX_EPOCH};

pub type Result<T> = std::result::Result<T, Box<dyn std::error::Error + Send + Sync>>;

/// Velocity's errors are not `Send`; keep their text.
pub fn shared<E: std::fmt::Display>(error: E) -> Box<dyn std::error::Error + Send + Sync> {
    error.to_string().into()
}

pub fn home() -> Result<PathBuf> {
    std::env::var_os("HOME")
        .map(PathBuf::from)
        .ok_or_else(|| "HOME is not set".into())
}

fn variable(name: &str) -> Option<PathBuf> {
    std::env::var_os(name)
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
}

/// Private (0700) state: sessions, jobs, receipts.
pub fn state_dir() -> Result<PathBuf> {
    let path = match variable("FORGE_HOME") {
        Some(path) => path,
        None => home()?.join(".local/state/forge"),
    };
    autorouter_core::State::open(path.clone()).map_err(shared)?;
    Ok(path)
}

pub fn socket_path() -> Result<PathBuf> {
    let directory = match (variable("FORGE_HOME"), variable("XDG_RUNTIME_DIR")) {
        (None, Some(runtime)) => runtime.join("forge"),
        _ => state_dir()?.join("run"),
    };
    autorouter_core::State::open(directory.clone()).map_err(shared)?;
    Ok(directory.join("forge.sock"))
}

pub fn claude_binary() -> PathBuf {
    variable("FORGE_CLAUDE").unwrap_or_else(|| {
        home()
            .map(|h| h.join(".local/bin/claude"))
            .ok()
            .filter(|p| p.exists())
            .unwrap_or_else(|| "claude".into())
    })
}

pub fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs())
}

/// A random version 4 UUID, which Claude Code requires for a chosen session ID.
pub fn uuid() -> Result<String> {
    let mut bytes = [0u8; 16];
    std::io::Read::read_exact(&mut std::fs::File::open("/dev/urandom")?, &mut bytes)?;
    bytes[6] = (bytes[6] & 0x0f) | 0x40;
    bytes[8] = (bytes[8] & 0x3f) | 0x80;
    let hex: String = bytes.iter().map(|b| format!("{b:02x}")).collect();
    Ok(format!(
        "{}-{}-{}-{}-{}",
        &hex[..8],
        &hex[8..12],
        &hex[12..16],
        &hex[16..20],
        &hex[20..]
    ))
}

pub fn clip(text: &str, limit: usize) -> String {
    match text.char_indices().nth(limit) {
        Some((at, _)) => format!("{}\n[{} more bytes cut]", &text[..at], text.len() - at),
        None => text.to_owned(),
    }
}
