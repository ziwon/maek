//! The history view: each monitored stream's downtime and incidents over the
//! last day, week and month, read from the history off the draw path.
//!
//! A column every stream leaves at zero is left out, and the panel's border
//! says in words what the column would have said, because these numbers are
//! a settled read of the past and a screen of `0s` tells the user nothing.
//! The Streams view keeps its columns instead: a measurement missing now
//! arrives with the next observation, and a table whose columns moved every
//! interval would cost the reader more than a column of dashes does.

use std::iter;
use std::time::{Duration, SystemTime};

use jiff::tz::TimeZone;
use maek_core::monitor::Monitor;
use ratatui::Frame;
use ratatui::layout::Rect;
use ratatui::style::Style;
use ratatui::text::{Line, Span};

use unicode_width::UnicodeWidthStr;

use super::Ui;
use super::chrome::{self, clock, local_date};
use super::panels::Body;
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

    /// How many lines the view fills: a row per stream once it has a read
    /// to show, or the one line it says why on.
    pub fn body(&self, streams: usize) -> Body {
        match self.shown {
            Shown::Read { .. } => Body::table(streams),
            _ => Body::Rows(1),
        }
    }

    /// The summaries the view draws, while it has a read to draw.
    fn read(&self) -> Option<&[StreamHistory]> {
        match &self.shown {
            Shown::Read { streams, .. } => Some(streams),
            _ => None,
        }
    }
}

/// How many numbers the view holds for each stream: downtime and incidents
/// over each of [`history::WINDOWS`], then its last incident.
const NUMBERS: usize = 2 * history::WINDOWS.len() + 1;

/// One number in the History view: a value maek read, a zero it read, or a
/// stream it has not read yet.
enum Figure {
    Read(String),
    Zero(String),
    Unread,
}

impl Figure {
    fn of(text: String, zero: bool) -> Self {
        if zero {
            Self::Zero(text)
        } else {
            Self::Read(text)
        }
    }

    fn text(&self) -> &str {
        match self {
            Self::Read(text) | Self::Zero(text) => text,
            Self::Unread => chrome::MISSING,
        }
    }

    /// The number as the view draws it: what maek read plainly, and what it
    /// read as nothing dim.
    fn span(&self, theme: Theme) -> Span<'static> {
        let style = match self {
            Self::Read(_) => Style::new(),
            Self::Zero(_) | Self::Unread => theme.absent(),
        };
        Span::styled(self.text().to_owned(), style)
    }
}

/// Each listed stream's name and its [`NUMBERS`] numbers, in the Streams
/// view's order.
fn rows(
    monitor: &Monitor,
    order: &[usize],
    read: &[StreamHistory],
    local: impl Fn(SystemTime) -> String,
) -> Vec<(String, Vec<Figure>)> {
    order
        .iter()
        .map(|&index| {
            let stream = &monitor.streams()[index];
            let read = read.iter().find(|read| read.stream == stream.spec.id);
            (stream.spec.name.clone(), figures(read, &local))
        })
        .collect()
}

/// A stream's numbers, or [`Figure::Unread`] for each where the history has
/// nothing on it yet.
fn figures(read: Option<&StreamHistory>, local: impl Fn(SystemTime) -> String) -> Vec<Figure> {
    let Some(read) = read else {
        return (0..NUMBERS).map(|_| Figure::Unread).collect();
    };
    let mut figures = Vec::with_capacity(NUMBERS);
    for summary in &read.windows {
        // The column counts in whole seconds, so downtime it draws as `0s`
        // is a zero to it, and the note that stands in for the column says
        // what the column would have said.
        let down = history::downtime(summary);
        figures.push(Figure::of(crate::short_duration(down), down.as_secs() == 0));
        figures.push(Figure::of(
            summary.incidents.to_string(),
            summary.incidents == 0,
        ));
    }
    figures.push(match read.last_incident() {
        Some(at) => Figure::Read(local(at)),
        None => Figure::Zero(chrome::MISSING.to_owned()),
    });
    figures
}

/// Which number columns the view shows: all but those every stream leaves
/// at a zero maek read, since a column of zeros says nothing that the
/// panel's border cannot say in words. A stream maek has not read yet keeps
/// every column, because nothing read is not a zero.
fn shown(rows: &[(String, Vec<Figure>)]) -> [bool; NUMBERS] {
    let mut shown = [true; NUMBERS];
    for (column, shown) in shown.iter_mut().enumerate() {
        let zero =
            |(_, figures): &(String, Vec<Figure>)| matches!(figures[column], Figure::Zero(_));
        *shown = rows.is_empty() || !rows.iter().all(zero);
    }
    shown
}

/// The items of `all` whose column the view shows.
fn kept<T>(all: impl Iterator<Item = T>, shown: [bool; NUMBERS]) -> impl Iterator<Item = T> {
    all.zip(shown)
        .filter(|(_, shown)| *shown)
        .map(|(item, _)| item)
}

/// Why the view left columns out, in the panel's own voice: the widest
/// window it has no downtime for, and the widest it has no incident for.
/// The last incident goes with the incidents, which explain it.
fn left_out(shown: [bool; NUMBERS]) -> Option<String> {
    let widest = |offset: usize| {
        (0..history::WINDOWS.len())
            .take_while(|window| !shown[2 * window + offset])
            .last()
            .map(|window| history::WINDOWS[window].1)
    };
    match (widest(0), widest(1)) {
        (Some(window), Some(same)) if window == same => {
            Some(format!("no downtime or incident in {window}"))
        }
        (Some(down), Some(incidents)) => Some(format!(
            "no downtime in {down} ─ no incident in {incidents}"
        )),
        (Some(down), None) => Some(format!("no downtime in {down}")),
        (None, Some(incidents)) => Some(format!("no incident in {incidents}")),
        (None, None) => None,
    }
}

/// What the Views panel's border says about the History view: which columns
/// it left out and why, then the time its numbers reach.
pub fn note(monitor: &Monitor, ui: &Ui, now: SystemTime, zone: &TimeZone) -> Option<String> {
    let (as_of, read) = (ui.past.as_of()?, ui.past.read()?);
    let today = local_date(now, zone);
    let order = streams::order(monitor.streams(), ui.sort);
    let rows = rows(monitor, &order, read, |at| clock(at, zone, today));
    let as_of = format!("as of {}", clock(as_of, zone, today));
    Some(match left_out(shown(&rows)) {
        Some(reason) => format!("{reason} ─ {as_of}"),
        None => as_of,
    })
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
    let rows = rows(monitor, &order, streams_read, |at| clock(at, zone, today));
    let shown = shown(&rows);

    let last = if zone.is_unknown() {
        "LAST INCIDENT (UTC)"
    } else {
        "LAST INCIDENT"
    };
    let last_width = rows
        .iter()
        .filter_map(|(_, figures)| figures.last())
        .map(|figure| figure.text().width());
    let names = streams::names(monitor.streams());
    let numbers = history::window_columns()
        .enumerate()
        .map(|(index, title)| {
            let column = Column::right(title.clone(), title.len() as u16);
            match index / 2 {
                0 => column,
                window => column.drop((history::WINDOWS.len() - window) as u8),
            }
        })
        .chain(iter::once(Column::left(
            last,
            last_width.chain([last.len()]).max().unwrap_or(0) as u16,
        )));
    let columns: Vec<Column> = iter::once(Column::left("NAME", table::name_width("NAME", names)))
        .chain(kept(numbers, shown))
        .collect();
    let cells: Vec<Vec<Span>> = rows
        .iter()
        .map(|(name, figures)| {
            iter::once(name_cell(name, figures, theme))
                .chain(kept(figures.iter(), shown).map(|figure| figure.span(theme)))
                .collect()
        })
        .collect();
    let selected_row = order.iter().position(|&index| index == ui.selected);
    table::render(frame, area, &columns, &cells, selected_row, theme);
}

/// The stream's name, dim while nothing happened to it, so that the eye
/// finds the streams something did happen to.
fn name_cell(name: &str, figures: &[Figure], theme: Theme) -> Span<'static> {
    let calm = !figures
        .iter()
        .any(|figure| matches!(figure, Figure::Read(_)));
    let style = if calm { theme.absent() } else { Style::new() };
    Span::styled(name.to_owned(), style)
}
