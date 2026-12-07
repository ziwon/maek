//! The history view: each monitored stream's downtime and incidents over the
//! last day, week and month, read from the history off the draw path.

use std::iter;
use std::time::{Duration, SystemTime};

use jiff::tz::TimeZone;
use maek_core::monitor::{Monitor, StreamState};
use ratatui::Frame;
use ratatui::layout::Rect;
use ratatui::style::Style;
use ratatui::text::{Line, Span};

use super::Ui;
use super::chrome::{clock, local_date};
use super::streams;
use super::table::{self, Column};
use super::theme::Theme;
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

/// One row per monitored stream, in the Streams view's order and selection,
/// from the `ui`'s latest read. A narrow terminal drops the 30-day columns,
/// then the 7-day ones.
pub fn render(
    frame: &mut Frame,
    area: Rect,
    monitor: &Monitor,
    ui: &Ui,
    now: SystemTime,
    zone: &TimeZone,
    theme: Theme,
) {
    let streams_read = match &ui.past.shown {
        Shown::Read { streams, .. } => streams,
        Shown::Unread => {
            let reading = Span::styled(" reading the history…", theme.dim());
            frame.render_widget(Line::from(reading), area);
            return;
        }
        Shown::Off => {
            let off =
                " history is off: start maek without --no-history or history = false to record it";
            frame.render_widget(Line::from(Span::styled(off, theme.dim())), area);
            return;
        }
        Shown::Failed(error) => {
            let error = Span::styled(format!(" {error}"), theme.error());
            frame.render_widget(Line::from(error), area);
            return;
        }
    };

    let order = streams::order(monitor.streams(), ui.sort);
    let today = local_date(now, zone);
    let rows: Vec<Vec<Span>> = order
        .iter()
        .map(|&index| {
            let stream = &monitor.streams()[index];
            let read = streams_read
                .iter()
                .find(|read| read.stream == stream.spec.id);
            row(stream, read, |at| clock(at, zone, today), theme)
        })
        .collect();

    let last = if zone.is_unknown() {
        "LAST INCIDENT (UTC)"
    } else {
        "LAST INCIDENT"
    };
    let last_width = rows.iter().filter_map(|row| row.last()).map(Span::width);
    let names = streams::names(monitor.streams());
    let windows = history::window_columns().enumerate().map(|(index, title)| {
        let column = Column::right(title.clone(), title.len() as u16);
        match index / 2 {
            0 => column,
            window => column.drop((history::WINDOWS.len() - window) as u8),
        }
    });
    let columns: Vec<Column> = iter::once(Column::left("NAME", table::name_width("NAME", names)))
        .chain(windows)
        .chain(iter::once(Column::left(
            last,
            last_width.chain([last.len()]).max().unwrap_or(0) as u16,
        )))
        .collect();
    let selected_row = order.iter().position(|&index| index == ui.selected);
    table::render(frame, area, &columns, &rows, selected_row, theme);
}

/// The stream's row, with `—` where the history has nothing on it yet. What
/// is zero is dim, and so is the name of a stream that had no trouble, so
/// the eye finds the streams that had some.
fn row(
    stream: &StreamState,
    read: Option<&StreamHistory>,
    local: impl Fn(SystemTime) -> String,
    theme: Theme,
) -> Vec<Span<'static>> {
    let quiet = |text: String, zero: bool| {
        let style = if zero { theme.absent() } else { Style::new() };
        Span::styled(text, style)
    };
    let Some(read) = read else {
        let unread = iter::repeat_n("—".to_owned(), 2 * history::WINDOWS.len() + 1);
        let cells = iter::once(stream.spec.name.clone()).chain(unread);
        return cells.map(|text| quiet(text, true)).collect();
    };
    let mut cells = Vec::new();
    for summary in &read.windows {
        let down = history::downtime(summary);
        cells.push(quiet(crate::short_duration(down), down.is_zero()));
        cells.push(quiet(summary.incidents.to_string(), summary.incidents == 0));
    }
    let last = read.last_incident();
    cells.push(quiet(last.map_or("—".into(), local), last.is_none()));
    let calm = read
        .windows
        .iter()
        .all(|summary| history::downtime(summary).is_zero() && summary.incidents == 0);
    iter::once(quiet(stream.spec.name.clone(), calm))
        .chain(cells)
        .collect()
}
