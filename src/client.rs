//! Talking to the daemon, starting it when it is not running.

use crate::util::{Result, socket_path, state_dir};
use serde_json::{Value, json};
use std::io::{BufRead, BufReader, Write};
use std::os::unix::net::UnixStream;
use std::os::unix::process::CommandExt;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

pub struct Client {
    pub writer: UnixStream,
    pub reader: BufReader<UnixStream>,
}

impl Client {
    pub fn existing() -> Result<Self> {
        let writer = UnixStream::connect(socket_path()?)?;
        let reader = BufReader::new(writer.try_clone()?);
        Ok(Self { writer, reader })
    }

    /// A daemon left running by another build is replaced once none of its turns are running.
    fn retire_stale() -> Result<Option<Self>> {
        let Ok(mut client) = Self::existing() else {
            return Ok(None);
        };
        if client.request(&json!({"op": "ping"}))?["build"] == crate::BUILD {
            return Ok(Some(client));
        }
        let busy = client
            .sessions()?
            .iter()
            .any(|s| matches!(s["status"].as_str(), Some("running" | "waiting")));
        if busy {
            eprintln!("forge: the daemon is an older build with a turn running; it stays for now");
            return Ok(Some(client));
        }
        client.request(&json!({"op": "shutdown"}))?;
        let asked = Instant::now();
        while Self::existing().is_ok() && asked.elapsed() < Duration::from_secs(8) {
            std::thread::sleep(Duration::from_millis(50));
        }
        Ok(None)
    }

    pub fn connect() -> Result<Self> {
        if let Some(client) = Self::retire_stale()? {
            return Ok(client);
        }
        let log = std::fs::File::options()
            .create(true)
            .append(true)
            .open(state_dir()?.join("daemon.log"))?;
        Command::new(std::env::current_exe()?)
            .args(["daemon", "--foreground"])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(log)
            .current_dir("/")
            .process_group(0)
            .spawn()?;
        let started = Instant::now();
        loop {
            std::thread::sleep(Duration::from_millis(2));
            match Self::existing() {
                Ok(client) => return Ok(client),
                Err(error) if started.elapsed() > Duration::from_secs(5) => {
                    return Err(format!("The daemon did not start: {error}").into());
                }
                Err(_) => {}
            }
        }
    }

    pub fn send(&mut self, request: &Value) -> Result<()> {
        writeln!(self.writer, "{request}")?;
        Ok(())
    }

    pub fn receive(&mut self) -> Result<Value> {
        let mut line = String::new();
        if self.reader.read_line(&mut line)? == 0 {
            return Err("The daemon closed the connection".into());
        }
        Ok(serde_json::from_str(&line)?)
    }

    /// Sends a request and returns its first reply, turning error events into errors.
    pub fn request(&mut self, request: &Value) -> Result<Value> {
        self.send(request)?;
        let reply = self.receive()?;
        match reply["ev"].as_str() {
            Some("error") => Err(reply["text"].as_str().unwrap_or("error").into()),
            _ => Ok(reply),
        }
    }

    pub fn sessions(&mut self) -> Result<Vec<Value>> {
        let reply = self.request(&json!({"op": "list"}))?;
        Ok(reply["sessions"].as_array().cloned().unwrap_or_default())
    }
}
