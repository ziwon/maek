//! Every colour and text style the TUI draws with. Views ask for a role and
//! never name a colour.
//!
//! maek draws in three vocabularies, and every role below belongs to one of
//! them:
//!
//! - *status*, green, yellow, magenta, red and gray, says how a thing is
//!   doing: a stream against its thresholds, and maek's own work when it
//!   fails. Nothing else speaks here.
//! - *series*, one colour, draws a measured value over time where no single
//!   stream's health owns it, such as the total bitrate of the site.
//! - *ui*, the accent, the selected row's ground, the key chips, dim and
//!   bold, says where to look and what a thing is called.
//!
//! The rule is that the three never borrow from each other, so a colour on
//! screen always answers one question. A chart of one stream is the one
//! place the line is fine to cross and is not crossed: it wears that
//! stream's status colour, because it is part of that stream's row or panel
//! and has to read with the rest of it.

use maek_core::health::Health;
use ratatui::style::{Color, Modifier, Style};

use super::chrome::symbol;

/// The 16 named terminal colours, so the terminal's own palette applies, or
/// with `NO_COLOR` only bold and dim. The one exception is the selected
/// row's ground, which no named colour can give.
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

    /// A health in the Summary panel, which shows the site's state at a
    /// glance. Where a healthy row recedes, a healthy site shows in green,
    /// so that a panel of healthy streams reads as fine rather than off.
    /// Without colour it is drawn as a row would be.
    pub fn site(self, health: Health) -> Style {
        match health {
            Health::Healthy if self.color => Style::new().fg(Color::Green),
            _ => self.health(health),
        }
    }

    /// How many streams are in a health, in the Summary panel: a bold
    /// number in the health's colour there.
    pub fn count(self, health: Health) -> Style {
        self.site(health)
            .remove_modifier(Modifier::DIM)
            .add_modifier(Modifier::BOLD)
    }

    /// A cell of the health meter for a stream in `health`: a block in the
    /// health's colour in the Summary panel. Without colour a problem's cell
    /// shows its symbol, so the meter reads without colour too. Paused and
    /// unknown cells are shaded lighter in both, since without colour their
    /// style matches healthy's.
    pub fn meter(self, health: Health) -> (&'static str, Style) {
        let cell = match health {
            Health::Healthy => "█",
            Health::Paused => "▒",
            Health::Unknown => "░",
            _ if self.color => "█",
            problem => symbol(problem),
        };
        (cell, self.site(health))
    }

    /// A key on the help line, drawn as a chip. Reversed, it takes the
    /// terminal's own foreground and background, so it reads on a dark
    /// theme and a light one alike.
    pub fn chip(self) -> Style {
        if self.color {
            Style::new().add_modifier(Modifier::REVERSED)
        } else {
            self.strong()
        }
    }

    /// The selected row's name, over the style of its row.
    pub fn selected(self, row: Style) -> Style {
        row.remove_modifier(Modifier::DIM)
            .add_modifier(Modifier::BOLD)
    }

    /// ui. A figure maek has nothing to show for: a `—` where it measured
    /// nothing, or a count of nothing. It takes no status colour at all, so
    /// a colour on a figure always means maek measured something there. A
    /// zero it did measure keeps its health, since 0.0% loss on a stream
    /// maek is measuring is health and not an absence.
    pub fn absent(self) -> Style {
        self.dim()
    }

    /// ui. What the eye should follow: the bar that marks the selected row.
    pub fn accent(self) -> Style {
        self.fg(Color::Cyan)
    }

    /// ui. The ground under each cell of the selected row, which the gutters
    /// between the cells do not take, so that the row reads as a set of
    /// values rather than one stripe. No named colour means "a shade above
    /// the terminal's own ground", so this one is a fixed near-black gray,
    /// which lifts the row on a dark terminal and keeps every status colour
    /// legible on it. Where it does not show, the bar and the bold name
    /// still mark the row.
    pub fn ground(self) -> Style {
        if self.color {
            Style::new().bg(Color::Indexed(236))
        } else {
            Style::new()
        }
    }

    /// series. A measured value drawn over time, such as the total bitrate's
    /// trend while it moves. Blue is the one colour no status role speaks
    /// and is not the accent, so a blue cell can only mean measured data.
    pub fn series(self) -> Style {
        self.fg(Color::Blue)
    }

    /// The active tab.
    pub fn active(self) -> Style {
        self.strong()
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
