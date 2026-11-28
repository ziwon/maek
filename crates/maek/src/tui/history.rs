//! The history view: each monitored stream's downtime and incidents over the
//! last day, week and month, read from the history off the draw path.

use std::iter;
use std::time::{Duration, SystemTime};

use jiff::tz::TimeZone;
use maek_core::monitor::{Monitor, StreamState};
use ratatui::Frame;
use ratatui::layout::{Constraint, Rect};
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::Line;
use ratatui::widgets::{Cell, Row, Table, TableState};

use super::events::{clock, local_date};
use super::streams::{self, SortKey};
use crate::history::{self, HistoryWriter, Reading, StreamHistory};

/// How often an open History view reads the history again.
const REFRESH: Duration = Duration::from_secs(5);

/// The History view's latest read, and the read on its way.
#[derive(Debug, Default)]
pub struct Past {
    shown: Shown,
    /// A read asked for, and the time it reads up to.
    reading: Option<(Reading, SystemTime)>,
    /// When the last read was asked for. `None` asks at the next tick.
    asked: Option<SystemTime>,
}

#[derive(Debug, Default)]
enum Shown {
    #[default]
    Unread,
    Off,
    Read {
        streams: Vec<StreamHistory>,
        at: SystemTime,
    },
    Failed(String),
}

impl Past {
    /// Has the next tick read the history again, as opening the view does.
    pub fn refresh(&mut self) {
        self.asked = None;
    }

    /// Takes the answer that arrived since the last tick. While the view is
    /// `open`, asks for a new read when it opened or [`REFRESH`] has passed.
    pub fn tick(&mut self, open: bool, history: &HistoryWriter, now: SystemTime) {
        if let Some((reading, at)) = &self.reading
            && let Some(answer) = reading.try_take()
        {
            self.shown = match answer {
                Ok(streams) => Shown::Read { streams, at: *at },
                Err(error) => Shown::Failed(error),
            };
            self.reading = None;
        }
        let due = self.asked.is_none_or(|asked| {
            now.duration_since(asked)
                .map_or(true, |since| since >= REFRESH)
        });
        if open && due && self.reading.is_none() {
            self.asked = Some(now);
            match history.read(now) {
                Some(reading) => self.reading = Some((reading, now)),
                None => self.shown = Shown::Off,
            }
        }
    }

    /// The time the shown summaries reach, if any are shown.
    pub fn as_of(&self) -> Option<SystemTime> {
        match self.shown {
            Shown::Read { at, .. } => Some(at),
            _ => None,
        }
    }
}

/// One row per monitored stream, in the Streams view's order and selection.
pub fn render(
    frame: &mut Frame,
    area: Rect,
    monitor: &Monitor,
    (selected, sort): (usize, SortKey),
    past: &Past,
    now: SystemTime,
    zone: &TimeZone,
) {
    let dim = Style::new().fg(Color::DarkGray);
    let streams_read = match &past.shown {
        Shown::Read { streams, .. } => streams,
        Shown::Unread => {
            frame.render_widget(Line::styled(" reading the history…", dim), area);
            return;
        }
        Shown::Off => {
            let off =
                " history is off: start maek without --no-history or history = false to record it";
            frame.render_widget(Line::styled(off, dim), area);
            return;
        }
        Shown::Failed(error) => {
            let error = Line::styled(format!(" {error}"), Style::new().fg(Color::Red));
            frame.render_widget(error, area);
            return;
        }
    };

    let last_header = if zone.is_unknown() {
        "LAST INCIDENT (UTC)"
    } else {
        "LAST INCIDENT"
    };
    let columns: Vec<String> = history::window_columns().collect();
    let header = Row::new(
        iter::once(Cell::new("NAME"))
            .chain(
                columns
                    .iter()
                    .map(|label| right(label.clone(), Style::new())),
            )
            .chain(iter::once(Cell::new(last_header))),
    )
    .style(Style::new().add_modifier(Modifier::BOLD | Modifier::UNDERLINED));
    let widths = iter::once(Constraint::Length(18))
        .chain(
            columns
                .iter()
                .map(|label| Constraint::Length(label.len() as u16)),
        )
        .chain(iter::once(Constraint::Min(13)));

    let order = streams::order(monitor.streams(), sort);
    let today = local_date(now, zone);
    let rows = order.iter().map(|&index| {
        let stream = &monitor.streams()[index];
        let read = streams_read
            .iter()
            .find(|read| read.stream == stream.spec.id);
        row(stream, read, |at| clock(at, zone, today))
    });
    let table = Table::new(rows, widths)
        .header(header)
        .column_spacing(2)
        .row_highlight_style(Style::new().add_modifier(Modifier::REVERSED));
    let selected_row = order.iter().position(|&index| index == selected);
    frame.render_stateful_widget(
        table,
        area,
        &mut TableState::default().with_selected(selected_row),
    );
}

/// The stream's row, with `—` where the history has nothing on it yet. Zeros
/// are dim, so the eye finds the streams that had trouble.
fn row(
    stream: &StreamState,
    read: Option<&StreamHistory>,
    local: impl Fn(SystemTime) -> String,
) -> Row<'static> {
    let dim = Style::new().fg(Color::DarkGray);
    let mut cells = vec![Cell::new(stream.spec.name.clone())];
    let Some(read) = read else {
        let unread = 2 * history::WINDOWS.len();
        cells.extend(iter::repeat_n(right("—".into(), dim), unread));
        cells.push(Cell::new("—").style(dim));
        return Row::new(cells);
    };
    for summary in &read.windows {
        let down = history::downtime(summary);
        let style = |quiet: bool| if quiet { dim } else { Style::new() };
        cells.push(right(crate::short_duration(down), style(down.is_zero())));
        let incidents = summary.incidents;
        cells.push(right(incidents.to_string(), style(incidents == 0)));
    }
    cells.push(match read.last_incident() {
        Some(at) => Cell::new(local(at)),
        None => Cell::new("—").style(dim),
    });
    Row::new(cells)
}

fn right(text: String, style: Style) -> Cell<'static> {
    Cell::new(Line::styled(text, style).right_aligned())
}
