//! Every colour and text style the TUI draws with. Views ask for a role and
//! never name a colour.

use maek_core::health::Health;
use ratatui::style::{Color, Modifier, Style};

/// The 16 named terminal colours, so the terminal's own palette applies, or
/// with `NO_COLOR` only bold and dim.
#[derive(Debug, Clone, Copy)]
pub struct Theme {
    color: bool,
}

impl Theme {
    pub fn new(color: bool) -> Self {
        Self { color }
    }

    /// What needs no attention: healthy rows, structure, labels.
    pub fn dim(self) -> Style {
        Style::new().add_modifier(Modifier::DIM)
    }

    /// What names a thing: the app, a stream's title, a heading.
    pub fn strong(self) -> Style {
        Style::new().add_modifier(Modifier::BOLD)
    }

    /// Anything that shows a stream's health. It recedes while the stream
    /// needs nothing, and stands out in its colour at normal weight while it
    /// is a problem.
    pub fn health(self, health: Health) -> Style {
        match health {
            Health::Healthy | Health::Unknown => self.dim(),
            Health::Paused if self.color => Style::new().fg(Color::DarkGray),
            Health::Paused => self.dim(),
            Health::Degraded => self.fg(Color::Yellow),
            Health::Unmeasured => self.fg(Color::Magenta),
            Health::Down => self.fg(Color::Red),
        }
    }

    /// The selected row's name, over the style of its row.
    pub fn selected(self, row: Style) -> Style {
        row.remove_modifier(Modifier::DIM)
            .add_modifier(Modifier::BOLD)
    }

    /// The bar that marks the selected row.
    pub fn accent(self) -> Style {
        self.fg(Color::Cyan)
    }

    /// The active tab.
    pub fn active(self) -> Style {
        Style::new().add_modifier(Modifier::BOLD | Modifier::UNDERLINED)
    }

    /// Trouble the user has to act on: a notice, or an input maek refused.
    pub fn error(self) -> Style {
        if self.color {
            Style::new().fg(Color::Red)
        } else {
            self.strong()
        }
    }

    /// A risk the user chose to take, such as accepting any certificate.
    pub fn warning(self) -> Style {
        self.fg(Color::Yellow)
    }

    fn fg(self, color: Color) -> Style {
        if self.color {
            Style::new().fg(color)
        } else {
            Style::new()
        }
    }
}
