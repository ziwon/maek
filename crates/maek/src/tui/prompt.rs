//! The question on the bottom line while the user adds or removes a stream.
//! It takes every key until it is answered.

use std::ops::Range;

use maek_core::model::StreamSpec;
use maek_core::monitor::StreamState;
use ratatui::Frame;
use ratatui::layout::Rect;
use ratatui::style::{Color, Style};
use ratatui::text::{Line, Span};

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Prompt {
    /// A URL, optionally followed by a space and a display name, and why the
    /// last attempt to add it failed.
    Add {
        input: String,
        error: Option<String>,
    },
    /// Whether to remove the selected stream.
    Remove,
}

impl Prompt {
    pub fn add() -> Self {
        Self::Add {
            input: String::new(),
            error: None,
        }
    }
}

/// The stream the add line describes.
pub fn spec(input: &str) -> StreamSpec {
    match split(input) {
        (_, url, "") => StreamSpec::from_url(url),
        (_, url, name) => StreamSpec::new(name, url),
    }
}

/// The URL in the add line with its byte offset, and the name after it.
fn split(input: &str) -> (usize, &str, &str) {
    let trimmed = input.trim_start();
    let (url, name) = trimmed.split_once(' ').unwrap_or((trimmed, ""));
    (input.len() - trimmed.len(), url, name.trim())
}

pub fn render(frame: &mut Frame, area: Rect, prompt: &Prompt, selected: Option<&StreamState>) {
    match prompt {
        Prompt::Add { input, error } => {
            let mut line = Line::from(vec![Span::raw(" add stream: "), Span::raw(masked(input))]);
            let cursor = area.x + line.width() as u16;
            line.push_span(match error {
                Some(error) => Span::styled(format!("   {error}"), Style::new().fg(Color::Red)),
                None => Span::styled(
                    "   enter add   esc cancel",
                    Style::new().fg(Color::DarkGray),
                ),
            });
            frame.render_widget(line, area);
            frame.set_cursor_position((cursor.min(area.right().saturating_sub(1)), area.y));
        }
        Prompt::Remove => {
            let name = selected.map_or("", |stream| &stream.spec.name);
            frame.render_widget(Line::raw(format!(" remove {name}? y/n")), area);
        }
    }
}

/// The add line as shown, with each character of a password as `•`.
fn masked(input: &str) -> String {
    let (offset, url, _) = split(input);
    let secret = secret(url);
    let secret = offset + secret.start..offset + secret.end;
    input
        .char_indices()
        .map(|(at, c)| if secret.contains(&at) { '•' } else { c })
        .collect()
}

/// Where `url` holds the password of the userinfo that `redact` hides. Until
/// `@` or `/` follows the host part, the text after its `:` may be a password
/// still being typed rather than a port, so it counts too. An `rtp://` URL
/// carries no password, so its port always shows.
fn secret(url: &str) -> Range<usize> {
    let after_colon = |part: Range<usize>| {
        url[part.clone()]
            .find(':')
            .map_or(0..0, |colon| part.start + colon + 1..part.end)
    };
    if let Some(user_info) = maek_proto::url::user_info(url) {
        return after_colon(user_info);
    }
    match url.split_once("://") {
        Some((scheme, rest))
            if !rest.contains(['/', '?', '#']) && !scheme.eq_ignore_ascii_case("rtp") =>
        {
            after_colon(scheme.len() + "://".len()..url.len())
        }
        _ => 0..0,
    }
}
