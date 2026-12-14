//! Enough Markdown for a coding transcript, wrapped to the terminal width.

use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use unicode_width::UnicodeWidthChar;

const KEYWORDS: [&str; 44] = [
    "as", "async", "await", "break", "class", "const", "continue", "def", "elif", "else", "enum",
    "export", "false", "fn", "for", "from", "func", "function", "if", "impl", "import", "in",
    "let", "loop", "match", "mod", "mut", "new", "None", "pub", "return", "self", "static",
    "struct", "trait", "true", "try", "type", "use", "var", "while", "with", "yield", "except",
];

fn style(color: Color) -> Style {
    Style::default().fg(color)
}

fn code(line: &str, language: &str) -> Vec<Span<'static>> {
    if language == "diff" {
        let color = match line.chars().next() {
            Some('+') => Color::Green,
            Some('-') => Color::Red,
            Some('@') => Color::Cyan,
            _ => Color::Gray,
        };
        return vec![Span::styled(line.to_owned(), style(color))];
    }
    let hash = matches!(
        language,
        "py" | "python" | "sh" | "bash" | "toml" | "yaml" | "yml"
    );
    let mut spans = Vec::new();
    let mut plain = String::new();
    let mut rest = line;
    while let Some(c) = rest.chars().next() {
        let comment = rest.starts_with("//") || (hash && c == '#');
        let (length, color) = if comment {
            (rest.len(), Some(Color::DarkGray))
        } else if c == '"' || c == '`' {
            let end = rest[1..].find(c).map_or(rest.len(), |at| at + 2);
            (end, Some(Color::Yellow))
        } else if c.is_alphanumeric() || c == '_' {
            let end = rest
                .find(|c: char| !c.is_alphanumeric() && c != '_')
                .unwrap_or(rest.len());
            let word = &rest[..end];
            let color = if KEYWORDS.contains(&word) {
                Some(Color::Magenta)
            } else {
                c.is_ascii_digit().then_some(Color::Cyan)
            };
            (end, color)
        } else {
            (c.len_utf8(), None)
        };
        match color {
            Some(color) => {
                if !plain.is_empty() {
                    spans.push(Span::raw(std::mem::take(&mut plain)));
                }
                spans.push(Span::styled(rest[..length].to_owned(), style(color)));
            }
            None => plain.push_str(&rest[..length]),
        }
        rest = &rest[length..];
    }
    if !plain.is_empty() {
        spans.push(Span::raw(plain));
    }
    spans
}

fn inline(line: &str, base: Style) -> Vec<Span<'static>> {
    let mut spans = Vec::new();
    let mut rest = line;
    loop {
        let next = [("`", rest.find('`')), ("**", rest.find("**"))]
            .into_iter()
            .filter_map(|(mark, at)| at.map(|at| (at, mark)))
            .min();
        let Some((at, mark)) = next else { break };
        let after = &rest[at + mark.len()..];
        let Some(end) = after.find(mark) else { break };
        spans.push(Span::styled(rest[..at].to_owned(), base));
        let marked = if mark == "`" {
            base.fg(Color::Cyan)
        } else {
            base.add_modifier(Modifier::BOLD)
        };
        spans.push(Span::styled(after[..end].to_owned(), marked));
        rest = &after[end + mark.len()..];
    }
    spans.push(Span::styled(rest.to_owned(), base));
    spans
}

/// Removes control characters, which could otherwise drive the terminal.
pub fn clean(text: &str) -> String {
    text.replace('\t', "    ")
        .chars()
        .filter(|c| !c.is_control() || *c == '\n')
        .collect()
}

pub fn wrap(spans: Vec<Span<'static>>, width: usize, out: &mut Vec<Line<'static>>) {
    let width = width.max(8);
    let mut line: Vec<Span<'static>> = Vec::new();
    let mut used = 0;
    for span in spans {
        let mut piece = String::new();
        for c in span.content.chars() {
            let cells = c.width().unwrap_or(0);
            if used + cells > width {
                // Break after the last space of this piece when there is one.
                let carry = match piece.rfind(' ') {
                    Some(at) if c != ' ' => piece.split_off(at + 1),
                    _ => String::new(),
                };
                line.push(Span::styled(std::mem::take(&mut piece), span.style));
                out.push(Line::from(std::mem::take(&mut line)));
                used = carry.chars().filter_map(|c| c.width()).sum();
                piece = carry;
                if c == ' ' && piece.is_empty() {
                    continue;
                }
            }
            piece.push(c);
            used += cells;
        }
        if !piece.is_empty() {
            line.push(Span::styled(piece, span.style));
        }
    }
    out.push(Line::from(line));
}

pub fn render(text: &str, width: usize, out: &mut Vec<Line<'static>>) {
    let mut fence: Option<String> = None;
    for line in clean(text).lines() {
        if let Some(language) = line.trim_start().strip_prefix("```") {
            fence = match fence {
                Some(_) => None,
                None => Some(language.trim().to_lowercase()),
            };
            continue;
        }
        let spans = if let Some(language) = &fence {
            let mut spans = vec![Span::styled("│ ", style(Color::DarkGray))];
            spans.extend(code(line, language));
            spans
        } else if line.starts_with('#') {
            vec![Span::styled(
                line.trim_start_matches('#').trim().to_owned(),
                style(Color::Cyan).add_modifier(Modifier::BOLD),
            )]
        } else {
            inline(line, Style::default())
        };
        wrap(spans, width, out);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn text(lines: &[Line]) -> Vec<String> {
        lines.iter().map(Line::to_string).collect()
    }

    #[test]
    fn wraps_on_words_and_strips_terminal_control() {
        let mut out = Vec::new();
        render("alpha beta gamma\n```diff\n-a\n+b\n```", 11, &mut out);
        assert_eq!(text(&out), ["alpha beta ", "gamma", "│ -a", "│ +b"]);
        assert_eq!(clean("a\x1b]0;x\x07b"), "a]0;xb");
    }
}
