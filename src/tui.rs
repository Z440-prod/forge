//! The terminal client. It draws only when something happens: a key, or an event from the daemon.

use crate::claude;
use crate::client::Client;
use crate::markdown;
use crate::util::Result;
use crossterm::event::{self, Event, KeyCode, KeyEvent, KeyEventKind, KeyModifiers};
use ratatui::DefaultTerminal;
use ratatui::layout::{Constraint, Layout, Position};
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, Borders, Clear, Paragraph};
use serde_json::{Value, json};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, Sender, channel};
use std::time::Duration;
use unicode_width::UnicodeWidthChar;

/// How long a permission question is shown before "y" can answer it.
const ARMING: Duration = Duration::from_millis(600);

const HELP: &str = "\
Enter send · Alt+Enter new line · PgUp/PgDn scroll · Ctrl+O expand tools · Ctrl+S sessions
Ctrl+C cancel the running turn, or detach (the session keeps running)
/model NAME|auto · /effort LEVEL · /mode read|edit|ask · /code on|off
/profile quick|standard|deep|auto · /use NAME · /drop NAME · /agents off|auto|on · /caps
/new · /sessions · /usage · /context · /compact · /diff · /resume · /cancel · /claude · /quit
/claude opens this conversation in the official Claude Code (your chosen boundary) and returns here.";

enum Input {
    Terminal(Event),
    Daemon(Value),
    Lost,
}

enum Kind {
    User,
    Text,
    Tool {
        id: String,
        name: String,
        input: Value,
        result: Option<(bool, String)>,
    },
    Note,
}

struct Item {
    kind: Kind,
    text: String,
    cache: Option<(usize, bool, Vec<Line<'static>>)>,
}

fn dim() -> Style {
    Style::default().fg(Color::DarkGray)
}

fn color(color: Color) -> Style {
    Style::default().fg(color)
}

fn summary(name: &str, input: &Value) -> String {
    let field = |key: &str| input[key].as_str().unwrap_or("");
    let name = name.strip_prefix("mcp__forge__").unwrap_or(name);
    let detail = match name {
        "run" => field("command").to_owned(),
        "code" => format!("{} lines", field("program").lines().count()),
        "remember" => field("text").to_owned(),
        _ => ["file_path", "pattern", "query", "path"]
            .iter()
            .map(|k| field(k))
            .find(|v| !v.is_empty())
            .unwrap_or("")
            .to_owned(),
    };
    format!("{name}  {}", detail.lines().next().unwrap_or(""))
}

fn fenced(language: &str, body: &str) -> String {
    format!("```{language}\n{body}\n```")
}

/// What a call asked for, shown when expanded and when asking permission.
fn detail(name: &str, input: &Value) -> String {
    let field = |key: &str| input[key].as_str().unwrap_or("");
    let prefixed = |mark: &str, text: &str| {
        text.lines()
            .map(|l| format!("{mark}{l}"))
            .collect::<Vec<_>>()
            .join("\n")
    };
    match name.strip_prefix("mcp__forge__").unwrap_or(name) {
        "Edit" => fenced(
            "diff",
            &format!(
                "{}\n{}",
                prefixed("-", field("old_string")),
                prefixed("+", field("new_string"))
            ),
        ),
        "Write" => fenced("diff", &prefixed("+", field("content"))),
        "code" => fenced("js", field("program")),
        "run" => fenced("sh", field("command")),
        _ => fenced(
            "json",
            &serde_json::to_string_pretty(input).unwrap_or_default(),
        ),
    }
}

impl Item {
    fn lines(&mut self, width: usize, expanded: bool) -> &[Line<'static>] {
        if self
            .cache
            .as_ref()
            .is_none_or(|c| c.0 != width || c.1 != expanded)
        {
            let mut out = Vec::new();
            match &self.kind {
                Kind::User => {
                    out.push(Line::default());
                    for line in markdown::clean(&self.text).lines() {
                        let style = color(Color::Green).add_modifier(Modifier::BOLD);
                        markdown::wrap(
                            vec![Span::styled(format!("› {line}"), style)],
                            width,
                            &mut out,
                        );
                    }
                }
                Kind::Text => markdown::render(&self.text, width, &mut out),
                Kind::Note => {
                    for line in markdown::clean(&self.text).lines() {
                        markdown::wrap(vec![Span::styled(line.to_owned(), dim())], width, &mut out);
                    }
                }
                Kind::Tool {
                    name,
                    input,
                    result,
                    ..
                } => {
                    let (mark, style) = match result {
                        None => ("…", color(Color::Yellow)),
                        Some((true, _)) => ("✓", color(Color::Green)),
                        Some((false, _)) => ("✗", color(Color::Red)),
                    };
                    let title = markdown::clean(&summary(name, input));
                    let title: String = title.chars().take(width.saturating_sub(4)).collect();
                    out.push(Line::from(vec![
                        Span::styled(format!("{mark} "), style),
                        Span::styled(title, dim()),
                    ]));
                    let short = name.strip_prefix("mcp__forge__").unwrap_or(name);
                    // Edits show their diff without being asked.
                    if expanded || matches!(short, "Edit" | "Write") {
                        let mut body = Vec::new();
                        markdown::render(&detail(name, input), width.saturating_sub(2), &mut body);
                        let limit = if expanded { 400 } else { 14 };
                        let hidden = body.len().saturating_sub(limit);
                        body.truncate(limit);
                        out.extend(body);
                        if hidden > 0 {
                            out.push(Line::styled(
                                format!("  … {hidden} more lines (Ctrl+O)"),
                                dim(),
                            ));
                        }
                    }
                    if expanded && let Some((_, text)) = result {
                        for line in markdown::clean(text).lines().take(200) {
                            markdown::wrap(
                                vec![Span::styled(format!("  {line}"), dim())],
                                width,
                                &mut out,
                            );
                        }
                    }
                }
            }
            self.cache = Some((width, expanded, out));
        }
        self.cache.as_ref().map_or(&[], |c| &c.2)
    }
}

#[derive(Default)]
struct App {
    id: String,
    session: Value,
    items: Vec<Item>,
    /// Text still arriving, replaced by the whole block when it lands.
    streaming: Option<usize>,
    thinking: bool,
    input: String,
    cursor: usize,
    history: Vec<String>,
    recalled: usize,
    /// What was typed before history was browsed.
    draft: String,
    /// When the question now showing appeared.
    asked: Option<std::time::Instant>,
    expanded: bool,
    scroll: usize,
    permissions: Vec<(u64, String, Value)>,
    picker: Option<(Vec<Value>, usize)>,
    limit: String,
    quit: bool,
}

impl App {
    fn push(&mut self, kind: Kind, text: impl Into<String>) {
        self.items.push(Item {
            kind,
            text: text.into(),
            cache: None,
        });
    }

    fn note(&mut self, text: impl Into<String>) {
        self.push(Kind::Note, text);
    }

    fn event(&mut self, event: &Value) {
        let text = |key: &str| event[key].as_str().unwrap_or("").to_owned();
        match event["ev"].as_str().unwrap_or("") {
            "user" => {
                self.history.push(text("text"));
                self.push(Kind::User, text("text"));
                if event["notes"].as_u64().unwrap_or(0) > 0 {
                    self.note(format!("{} saved project note(s) included", event["notes"]));
                }
            }
            "delta" => {
                self.thinking = false;
                match self.streaming {
                    Some(at) => {
                        self.items[at]
                            .text
                            .push_str(event["text"].as_str().unwrap_or(""));
                        self.items[at].cache = None;
                    }
                    None => {
                        self.streaming = Some(self.items.len());
                        self.push(Kind::Text, text("text"));
                    }
                }
            }
            "thinking" => self.thinking = true,
            "text" => match self.streaming.take() {
                Some(at) => {
                    self.items[at].text = text("text");
                    self.items[at].cache = None;
                }
                None => self.push(Kind::Text, text("text")),
            },
            "tool" => {
                self.streaming = None;
                self.thinking = false;
                let kind = Kind::Tool {
                    id: text("id"),
                    name: text("name"),
                    input: event["input"].clone(),
                    result: None,
                };
                self.push(kind, "");
            }
            "tool_result" => {
                for item in self.items.iter_mut().rev() {
                    if let Kind::Tool { id, result, .. } = &mut item.kind
                        && event["id"] == id.as_str()
                    {
                        *result = Some((event["ok"] == true, text("text")));
                        item.cache = None;
                        break;
                    }
                }
            }
            "turn" => {
                self.streaming = None;
                self.thinking = false;
                let usage = &event["usage"];
                let count = |key: &str| usage[key].as_u64().unwrap_or(0);
                if event["ok"] != true {
                    self.note(format!("Turn failed: {}", text("error")));
                }
                self.note(format!(
                    "{:.1}s · in {} new, {} cached · out {} · {} request(s)",
                    event["ms"].as_f64().unwrap_or(0.0) / 1000.0,
                    count("input_tokens") + count("cache_creation_input_tokens"),
                    count("cache_read_input_tokens"),
                    count("output_tokens"),
                    event["requests"],
                ));
            }
            "init" => {}
            "subtool" => {
                let name = text("name");
                self.note(format!("  ↳ {}", summary(&name, &event["input"])));
            }
            "ended" => {
                self.streaming = None;
                self.thinking = false;
            }
            "compacted" => self.note("Claude compacted the conversation."),
            "limit" => {
                let windows = &event["info"]["unifiedWindows"];
                let percent = |key: &str| {
                    windows[key]["utilization"]
                        .as_f64()
                        .map(|u| (u * 100.0).round())
                };
                if let (Some(five), Some(seven)) = (percent("five_hour"), percent("seven_day")) {
                    self.limit = format!("plan 5h {five}% · 7d {seven}%");
                }
            }
            "note" | "error" => self.note(text("text")),
            "state" => {
                self.session = event["session"].clone();
                if !matches!(self.session["status"].as_str(), Some("running" | "waiting")) {
                    self.thinking = false;
                    self.permissions.clear();
                }
            }
            "permission" => {
                let number = event["request"].as_u64().unwrap_or(0);
                if self.permissions.is_empty() {
                    self.asked = Some(std::time::Instant::now());
                }
                self.permissions
                    .push((number, text("tool"), event["input"].clone()));
            }
            "permitted" => self.permissions.retain(|p| event["request"] != p.0),
            _ => {}
        }
    }

    fn set(&mut self, client: &mut Client, mut request: Value) -> Result<()> {
        request["id"] = json!(self.id);
        client.send(&request)
    }

    fn command(&mut self, client: &mut Client, line: &str) -> Result<Option<Action>> {
        let (name, argument) = line.split_once(' ').unwrap_or((line, ""));
        let argument = argument.trim();
        match name {
            "/help" => self.note(HELP),
            "/quit" | "/detach" => self.quit = true,
            "/model" if !argument.is_empty() => {
                self.set(client, json!({"op": "set", "model": argument}))?
            }
            "/effort" if !argument.is_empty() => {
                self.set(client, json!({"op": "set", "effort": argument}))?
            }
            "/mode" if !argument.is_empty() => {
                self.set(client, json!({"op": "set", "mode": argument}))?
            }
            "/code" if !argument.is_empty() => {
                self.set(client, json!({"op": "set", "code_mode": argument == "on"}))?
            }
            "/profile" if !argument.is_empty() => {
                self.set(client, json!({"op": "set", "profile": argument}))?
            }
            "/use" if !argument.is_empty() => {
                self.set(client, json!({"op": "set", "use": argument}))?
            }
            "/drop" if !argument.is_empty() => {
                self.set(client, json!({"op": "set", "drop": argument}))?
            }
            "/agents" if !argument.is_empty() => {
                self.set(client, json!({"op": "set", "agents": argument}))?
            }
            "/caps" => {
                let registry = crate::caps::Registry::load();
                let approved: Vec<&str> = registry
                    .mcp
                    .iter()
                    .filter(|(_, s)| s.approved)
                    .map(|(n, _)| n.as_str())
                    .collect();
                let skills = registry.skills.values().filter(|s| s.approved).count();
                self.note(format!(
                    "Active: {}\nApproved: {}, skills ({skills}), agents\nMCP at last start: {}\nCode mode: {}",
                    self.session["active"], approved.join(", "), self.session["mcp"], self.session["code_mode"]
                ));
            }
            "/compact" => self.set(client, json!({"op": "prompt", "text": line}))?,
            "/cancel" => self.set(client, json!({"op": "cancel"}))?,
            "/resume" => self.set(client, json!({"op": "resume"}))?,
            "/new" => return Ok(Some(Action::New)),
            "/claude" => return Ok(Some(Action::Official)),
            "/sessions" => {
                let sessions = Client::connect()?.sessions()?;
                self.picker = Some((sessions, 0));
            }
            "/usage" => {
                let usage = &self.session["usage"];
                self.note(format!(
                    "This session: {} turns, {} requests · input {} new + {} cache write + {} cache read · output {}\n{}",
                    self.session["turns"], usage["requests"], usage["input"], usage["cache_write"],
                    usage["cache_read"], usage["output"], self.limit
                ));
            }
            "/context" => {
                let root = std::path::PathBuf::from(self.session["root"].as_str().unwrap_or("."));
                self.note(crate::context_report(&root));
            }
            "/diff" => {
                let root = std::path::PathBuf::from(self.session["root"].as_str().unwrap_or("."));
                let diff = crate::sandbox::git_read(
                    &root,
                    &[
                        "diff",
                        "--no-ext-diff",
                        "--no-textconv",
                        "--ignore-submodules=all",
                        "HEAD",
                    ],
                )
                .unwrap_or_else(|e| e.to_string());
                let text = if diff.trim().is_empty() {
                    "No changes to tracked files.".into()
                } else {
                    fenced("diff", &crate::util::clip(&diff, 60_000))
                };
                self.push(Kind::Text, text);
            }
            _ => self.note("Unknown command; /help lists them."),
        }
        Ok(None)
    }

    fn key(&mut self, client: &mut Client, key: KeyEvent) -> Result<Option<Action>> {
        let control = key.modifiers.contains(KeyModifiers::CONTROL);
        if control && key.code == KeyCode::Char('c') && !self.permissions.is_empty() {
            self.permissions.clear();
            self.set(client, json!({"op": "cancel"}))?;
            return Ok(None);
        }
        if let Some((number, ..)) = self.permissions.first() {
            // A "y" still being typed when the question appears must not answer it.
            if key.code == KeyCode::Char('y') && self.asked.is_some_and(|at| at.elapsed() < ARMING)
            {
                return Ok(None);
            }
            let allow = match key.code {
                KeyCode::Char('y') => true,
                KeyCode::Char('n') | KeyCode::Esc => false,
                KeyCode::PageUp => {
                    self.scroll += 8;
                    return Ok(None);
                }
                _ => return Ok(None),
            };
            let request = json!({"op": "permit", "request": number, "allow": allow});
            self.permissions.remove(0);
            self.asked = Some(std::time::Instant::now());
            self.set(client, request)?;
            return Ok(None);
        }
        if let Some((sessions, at)) = &mut self.picker {
            match key.code {
                KeyCode::Char('c') if control => self.picker = None,
                KeyCode::Up => *at = at.saturating_sub(1),
                KeyCode::Down => *at = (*at + 1).min(sessions.len().saturating_sub(1)),
                KeyCode::Enter => {
                    let chosen = sessions
                        .get(*at)
                        .and_then(|s| s["id"].as_str())
                        .map(str::to_owned);
                    self.picker = None;
                    return Ok(chosen.map(Action::Attach));
                }
                KeyCode::Esc => self.picker = None,
                _ => {}
            }
            return Ok(None);
        }
        match key.code {
            KeyCode::Char('c') if control => {
                if matches!(self.session["status"].as_str(), Some("running" | "waiting")) {
                    self.set(client, json!({"op": "cancel"}))?;
                } else if !self.input.is_empty() {
                    self.input.clear();
                    self.cursor = 0;
                } else {
                    self.quit = true;
                }
            }
            KeyCode::Char('d') if control && self.input.is_empty() => self.quit = true,
            KeyCode::Char('o') if control => self.expanded = !self.expanded,
            KeyCode::Char('s') if control => return self.command(client, "/sessions"),
            KeyCode::Char('u') if control => {
                self.input.clear();
                self.cursor = 0;
            }
            KeyCode::Enter
                if key.modifiers.contains(KeyModifiers::ALT)
                    || key.modifiers.contains(KeyModifiers::SHIFT) =>
            {
                self.insert("\n");
            }
            KeyCode::Enter => {
                let line = std::mem::take(&mut self.input).trim().to_owned();
                self.cursor = 0;
                self.recalled = 0;
                self.scroll = 0;
                if line.starts_with('/') {
                    return self.command(client, &line);
                }
                if !line.is_empty() {
                    self.set(client, json!({"op": "prompt", "text": line}))?;
                }
            }
            KeyCode::Char(c) if !control => self.insert(c.encode_utf8(&mut [0; 4])),
            KeyCode::Backspace if self.cursor > 0 => {
                let at = self.input[..self.cursor]
                    .char_indices()
                    .last()
                    .map_or(0, |c| c.0);
                self.input.remove(at);
                self.cursor = at;
            }
            KeyCode::Delete if self.cursor < self.input.len() => {
                self.input.remove(self.cursor);
            }
            KeyCode::Left => {
                self.cursor = self.input[..self.cursor]
                    .char_indices()
                    .last()
                    .map_or(0, |c| c.0)
            }
            KeyCode::Right => {
                self.cursor += self.input[self.cursor..]
                    .chars()
                    .next()
                    .map_or(0, char::len_utf8)
            }
            KeyCode::Home => self.cursor = 0,
            KeyCode::End => self.cursor = self.input.len(),
            KeyCode::Up | KeyCode::Down => {
                if self.recalled == 0 {
                    if key.code == KeyCode::Down {
                        return Ok(None);
                    }
                    self.draft = self.input.clone();
                }
                self.recalled = if key.code == KeyCode::Up {
                    (self.recalled + 1).min(self.history.len())
                } else {
                    self.recalled.saturating_sub(1)
                };
                self.input = match self.recalled {
                    0 => self.draft.clone(),
                    n => self.history[self.history.len() - n].clone(),
                };
                self.cursor = self.input.len();
            }
            KeyCode::PageUp => self.scroll += 12,
            KeyCode::PageDown => self.scroll = self.scroll.saturating_sub(12),
            _ => {}
        }
        Ok(None)
    }

    fn insert(&mut self, text: &str) {
        self.input.insert_str(self.cursor, text);
        self.cursor += text.len();
    }

    /// The input wrapped to the box, and where the cursor falls in it.
    fn prompt_lines(&self, width: usize) -> (Vec<String>, (u16, u16)) {
        let mut lines = vec![String::new()];
        let (mut used, mut cursor) = (0, (0, 0));
        for (at, c) in self.input.char_indices().chain([(self.input.len(), '\0')]) {
            let cells = c.width().unwrap_or(0);
            if used + cells > width {
                lines.push(String::new());
                used = 0;
            }
            if at == self.cursor {
                cursor = (used as u16, lines.len() as u16 - 1);
            }
            if c == '\n' {
                lines.push(String::new());
                used = 0;
            } else if c != '\0' {
                if let Some(line) = lines.last_mut() {
                    line.push(c);
                }
                used += cells;
            }
        }
        (lines, cursor)
    }

    fn draw(&mut self, frame: &mut ratatui::Frame) {
        let area = frame.area();
        let width = area.width.saturating_sub(2) as usize;
        let (input, cursor) = self.prompt_lines(width.max(8));
        let input_height = (input.len() as u16).min(8) + 2;
        let [header, body, prompt] = Layout::vertical([
            Constraint::Length(1),
            Constraint::Min(3),
            Constraint::Length(input_height),
        ])
        .areas(area);

        let field = |key: &str| self.session[key].as_str().unwrap_or("");
        let status = match field("status") {
            "running" if self.thinking => "thinking",
            status => status,
        };
        let queued = self.session["queue"].as_array().map_or(0, Vec::len);
        let mut title = vec![
            Span::styled("forge ", Style::default().add_modifier(Modifier::BOLD)),
            Span::styled(
                format!(
                    "{} · {} {}{} · {} · mode {} · ",
                    claude::BACKEND,
                    field("model"),
                    field("effort"),
                    if self.session["manual"] == true {
                        ""
                    } else {
                        " (auto)"
                    },
                    field("profile"),
                    field("mode")
                ),
                dim(),
            ),
            Span::styled(
                status.to_owned(),
                color(if status == "idle" {
                    Color::Green
                } else {
                    Color::Yellow
                }),
            ),
        ];
        if queued > 0 {
            title.push(Span::styled(format!(" · {queued} queued"), dim()));
        }
        let context = self.session["context"].as_u64().unwrap_or(0);
        if context > 0 {
            title.push(Span::styled(
                format!(" · ctx {}k", context.div_ceil(1000)),
                dim(),
            ));
        }
        for name in self.session["active"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(Value::as_str)
        {
            title.push(Span::styled(format!(" +{name}"), color(Color::Cyan)));
        }
        title.push(Span::styled(format!("  {}", self.limit), dim()));
        frame.render_widget(Paragraph::new(Line::from(title)), header);

        // Only what is on screen is collected, counting back from the newest line.
        let height = body.height as usize;
        let wanted = height + self.scroll;
        let mut visible: Vec<Line> = Vec::new();
        let expanded = self.expanded;
        for item in self.items.iter_mut().rev() {
            visible.extend(
                item.lines(area.width as usize, expanded)
                    .iter()
                    .rev()
                    .cloned(),
            );
            if visible.len() >= wanted {
                break;
            }
        }
        self.scroll = self.scroll.min(visible.len().saturating_sub(height));
        let mut window: Vec<Line> = visible.into_iter().skip(self.scroll).take(height).collect();
        window.reverse();
        frame.render_widget(Paragraph::new(window), body);

        let hint = if self.scroll > 0 {
            " scrolled · PgDn to return "
        } else {
            " /help "
        };
        let skip = cursor.1.saturating_sub(7);
        let shown: Vec<Line> = input
            .iter()
            .skip(skip as usize)
            .map(|l| Line::raw(l.clone()))
            .collect();
        let block = Block::default()
            .borders(Borders::ALL)
            .border_style(dim())
            .title_bottom(hint);
        frame.render_widget(Paragraph::new(shown).block(block), prompt);
        frame.set_cursor_position(Position::new(
            prompt.x + 1 + cursor.0,
            prompt.y + 1 + cursor.1 - skip,
        ));

        if let Some((_, tool, request)) = self.permissions.first() {
            let mut lines = vec![Line::styled(
                format!("Allow {}?  y = yes, n = no", summary(tool, request)),
                color(Color::Yellow).add_modifier(Modifier::BOLD),
            )];
            markdown::render(&detail(tool, request), width, &mut lines);
            popup(frame, body, " permission ", lines);
        } else if let Some((sessions, at)) = &self.picker {
            let start = at.saturating_sub(body.height.saturating_sub(3) as usize);
            let lines = sessions
                .iter()
                .enumerate()
                .skip(start)
                .map(|(number, s)| {
                    let field = |key: &str| s[key].as_str().unwrap_or("");
                    let text = format!(
                        "{} {:<11} {}  {}",
                        &field("id")[..field("id").len().min(8)],
                        field("status"),
                        field("root"),
                        field("title")
                    );
                    let style = if number == *at {
                        Style::default().add_modifier(Modifier::REVERSED)
                    } else {
                        Style::default()
                    };
                    Line::styled(markdown::clean(&text), style)
                })
                .collect();
            popup(frame, body, " sessions · Enter attach · Esc close ", lines);
        }
    }
}

fn popup(
    frame: &mut ratatui::Frame,
    body: ratatui::layout::Rect,
    title: &str,
    lines: Vec<Line<'static>>,
) {
    let height = (lines.len() as u16 + 2).min(body.height);
    let area = ratatui::layout::Rect {
        x: body.x,
        y: body.y + body.height - height,
        width: body.width,
        height,
    };
    frame.render_widget(Clear, area);
    let block = Block::default()
        .borders(Borders::ALL)
        .title(title.to_owned());
    frame.render_widget(Paragraph::new(lines).block(block), area);
}

enum Action {
    New,
    Attach(String),
    Official,
}

/// Attaches to one session: its history first, then live events, forwarded to the channel.
fn attach(id: &str, inputs: &Sender<(u64, Input)>, generation: u64) -> Result<Client> {
    let mut client = Client::connect()?;
    client.send(&json!({"op": "attach", "id": id}))?;
    let reading = client.writer.try_clone()?;
    let inputs = inputs.clone();
    std::thread::spawn(move || {
        let mut reader = std::io::BufReader::new(reading);
        let mut line = String::new();
        loop {
            line.clear();
            if std::io::BufRead::read_line(&mut reader, &mut line).unwrap_or(0) == 0 {
                let _ = inputs.send((generation, Input::Lost));
                break;
            }
            let Ok(event) = serde_json::from_str(&line) else {
                continue;
            };
            if inputs.send((generation, Input::Daemon(event))).is_err() {
                break;
            }
        }
    });
    Ok(client)
}

/// Reads keys on its own thread; stands aside while another program owns the terminal.
fn read_terminal(inputs: Sender<(u64, Input)>, paused: Arc<AtomicBool>, idle: Arc<AtomicBool>) {
    std::thread::spawn(move || {
        loop {
            if paused.load(Ordering::SeqCst) {
                idle.store(true, Ordering::SeqCst);
                std::thread::sleep(Duration::from_millis(50));
                continue;
            }
            idle.store(false, Ordering::SeqCst);
            if event::poll(Duration::from_millis(250)).unwrap_or(false)
                && let Ok(event) = event::read()
                && inputs.send((0, Input::Terminal(event))).is_err()
            {
                break;
            }
        }
    });
}

fn official(app: &App) -> Result<()> {
    let id = app.id.clone();
    let root = app.session["root"]
        .as_str()
        .ok_or("The session has no directory")?;
    Client::connect()?.send(&json!({"op": "release", "id": id}))?;
    std::thread::sleep(Duration::from_millis(300));
    let flag = if app.session["started"] == true {
        "--resume"
    } else {
        "--session-id"
    };
    std::process::Command::new(std::env::current_exe()?)
        .args([flag, &id])
        .current_dir(root)
        .status()?;
    Ok(())
}

fn event_loop(
    terminal: &mut DefaultTerminal,
    first: String,
    root: &str,
    inputs: &Sender<(u64, Input)>,
    queued: Receiver<(u64, Input)>,
    paused: &Arc<AtomicBool>,
    idle: &Arc<AtomicBool>,
) -> Result<String> {
    let mut generation = 1;
    let mut app = App {
        id: first,
        ..App::default()
    };
    let mut client = attach(&app.id, inputs, generation)?;
    while !app.quit {
        terminal.draw(|frame| app.draw(frame))?;
        let mut next = queued.recv().ok();
        let mut action = None;
        // Everything already waiting is applied before the next frame.
        while let Some((from, input)) = next {
            match input {
                Input::Terminal(Event::Key(key)) if key.kind != KeyEventKind::Release => {
                    action = app.key(&mut client, key)?.or(action);
                }
                Input::Terminal(Event::Paste(text)) => app.insert(&text.replace('\r', "\n")),
                Input::Daemon(event) if from == generation => app.event(&event),
                Input::Lost if from == generation => {
                    app.note("The daemon stopped. /quit and start forge again.")
                }
                _ => {}
            }
            next = if app.quit {
                None
            } else {
                queued.try_recv().ok()
            };
        }
        let switch = match action {
            Some(Action::Attach(id)) => Some(id),
            Some(Action::New) => {
                let dir = app.session["root"].as_str().unwrap_or(root).to_owned();
                let reply = Client::connect()?.request(&json!({"op": "new", "dir": dir}))?;
                reply["id"].as_str().map(str::to_owned)
            }
            Some(Action::Official) => {
                paused.store(true, Ordering::SeqCst);
                while !idle.load(Ordering::SeqCst) {
                    std::thread::sleep(Duration::from_millis(10));
                }
                leave();
                let outcome = official(&app);
                *terminal = enter()?;
                paused.store(false, Ordering::SeqCst);
                if let Err(error) = outcome {
                    app.note(error.to_string());
                }
                app.note(
                    "Back from Claude Code. Its turns are in the conversation but not listed here.",
                );
                None
            }
            None => None,
        };
        if let Some(id) = switch {
            generation += 1;
            let _ = client.writer.shutdown(std::net::Shutdown::Both);
            app = App {
                id,
                ..App::default()
            };
            client = attach(&app.id, inputs, generation)?;
        }
    }
    let _ = client.writer.shutdown(std::net::Shutdown::Both);
    Ok(app.id)
}

fn enter() -> Result<DefaultTerminal> {
    let terminal = ratatui::try_init()?;
    crossterm::execute!(std::io::stdout(), event::EnableBracketedPaste)?;
    Ok(terminal)
}

fn leave() {
    let _ = crossterm::execute!(std::io::stdout(), event::DisableBracketedPaste);
    ratatui::restore();
}

/// Runs until the user detaches. Returns the session last shown.
pub fn run(id: String, root: &str) -> Result<String> {
    let (inputs, queued) = channel();
    let paused = Arc::new(AtomicBool::new(false));
    let idle = Arc::new(AtomicBool::new(false));
    // While the official client owns the terminal, its Ctrl+C must not end this one. Catching
    // (not ignoring) the signal leaves the default in place for child processes.
    signal_hook::flag::register(
        signal_hook::consts::SIGINT,
        Arc::new(AtomicBool::new(false)),
    )?;
    let mut terminal = enter()?;
    read_terminal(inputs.clone(), paused.clone(), idle.clone());
    let result = event_loop(&mut terminal, id, root, &inputs, queued, &paused, &idle);
    leave();
    result
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{BufRead, BufReader};
    use std::os::unix::net::UnixStream;

    fn client() -> (Client, BufReader<UnixStream>) {
        let (near, far) = UnixStream::pair().unwrap();
        let reader = BufReader::new(near.try_clone().unwrap());
        (
            Client {
                writer: near,
                reader,
            },
            BufReader::new(far),
        )
    }

    fn press(app: &mut App, client: &mut Client, code: KeyCode, control: bool) {
        let modifiers = if control {
            KeyModifiers::CONTROL
        } else {
            KeyModifiers::NONE
        };
        app.key(client, KeyEvent::new(code, modifiers)).unwrap();
    }

    fn sent(daemon: &mut BufReader<UnixStream>) -> Value {
        let mut line = String::new();
        daemon.read_line(&mut line).unwrap();
        serde_json::from_str(&line).unwrap()
    }

    fn asking() -> App {
        let mut app = App::default();
        app.event(&json!({"ev": "permission", "request": 7, "tool": "x", "input": {}}));
        app
    }

    #[test]
    fn a_permission_question_is_not_answered_by_typing_and_can_be_cancelled() {
        let (mut client, mut daemon) = client();
        let mut app = asking();
        press(&mut app, &mut client, KeyCode::Char('y'), false);
        assert_eq!(app.permissions.len(), 1, "typed ahead");
        std::thread::sleep(ARMING);
        press(&mut app, &mut client, KeyCode::Char('y'), false);
        assert_eq!(sent(&mut daemon)["allow"], true);
        let mut app = asking();
        press(&mut app, &mut client, KeyCode::Char('c'), true);
        assert_eq!(sent(&mut daemon)["op"], "cancel");
        assert!(app.permissions.is_empty());
    }

    #[test]
    fn browsing_history_keeps_the_draft() {
        let (mut client, _daemon) = client();
        let mut app = App {
            history: vec!["earlier".into()],
            ..App::default()
        };
        app.insert("unsent");
        press(&mut app, &mut client, KeyCode::Down, false);
        assert_eq!(app.input, "unsent");
        press(&mut app, &mut client, KeyCode::Up, false);
        assert_eq!(app.input, "earlier");
        press(&mut app, &mut client, KeyCode::Down, false);
        assert_eq!(app.input, "unsent");
    }
}
