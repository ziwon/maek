//! The Summary panel: the site at a glance. A meter splits the streams by
//! health and a chart follows their total bitrate, and beside them it says
//! whether history records and how alerts fared.

use std::cmp::Ordering;
use std::time::SystemTime;

use jiff::tz::TimeZone;
use maek_core::health::Health;
use maek_core::monitor::{Monitor, StreamState};
use ratatui::Frame;
use ratatui::layout::Rect;
use ratatui::style::Style;
use ratatui::text::{Line, Span};

use super::chrome::{self, BITRATE, Recording, Status};
use super::panels::Note;
use super::theme::Theme;

/// The panel's title, and the time at the right of its border, which in a
/// replay is capture time.
pub fn title(now: SystemTime, zone: &TimeZone, theme: Theme) -> (Vec<Span<'static>>, Note) {
    let time = Span::styled(chrome::time(now, zone), theme.dim());
    let title = vec![Span::styled("maek", theme.strong())];
    (title, Note::Aside(vec![time]))
}

/// Blank cells between the labels, the meter or chart, and the words.
const GAP: u16 = 3;

/// Two lines: the stream count, the health meter and the count in each
/// health, then the total bitrate, its chart, and the state of history and
/// alerts. The meter and the chart start in the same column and fill the
/// room the words leave them. Each figure is a bold number before a dim
/// label or unit, a count in its health's colour.
pub fn render(frame: &mut Frame, area: Rect, monitor: &Monitor, status: &Status, theme: Theme) {
    let streams = monitor.streams();
    let watching = if streams.is_empty() {
        theme.absent()
    } else {
        theme.strong()
    };
    let count = number(streams.len().to_string(), "streams", watching, theme);
    let total = match chrome::total_bitrate(streams) {
        Some((number, unit)) => self::number(number, unit, theme.strong(), theme),
        None => Line::styled(chrome::MISSING, theme.absent()),
    };
    let label_width = count.width().max(total.width()) as u16;
    let mut counts = Vec::new();
    for (index, (health, n)) in chrome::counts(streams).into_iter().enumerate() {
        if index > 0 {
            counts.push(Span::raw("  "));
        }
        let name = crate::health_name(health);
        counts.extend(number(n.to_string(), name, theme.count(health), theme).spans);
    }

    let start = area.x + 1;
    let end = area.right().saturating_sub(1);
    let fill_x = start + label_width + GAP;
    let lines = [(count, counts), (total, upkeep(status, theme))];
    for (line, (y, (label, words))) in (area.y..area.bottom()).zip(lines).enumerate() {
        let room = end.saturating_sub(fill_x);
        let words = chrome::fit_spans(words, usize::from(room));
        let words_width = words.width() as u16;
        let fill = usize::from(room.saturating_sub(words_width + GAP));
        let fill = match line {
            0 => meter(streams, fill, theme),
            _ => Line::from(chart(streams, fill, theme)),
        };
        let at = |x: u16, width: u16| Rect::new(x, y, width, 1).intersection(area);
        frame.render_widget(label, at(start, label_width));
        frame.render_widget(fill, at(fill_x, room));
        frame.render_widget(words, at(end.saturating_sub(words_width), words_width));
    }
}

/// `number` in `style`, then a space and `label`, dim.
fn number(number: String, label: &str, style: Style, theme: Theme) -> Line<'static> {
    Line::from(vec![
        Span::styled(number, style),
        Span::styled(format!(" {label}"), theme.dim()),
    ])
}

/// `width` cells split among the healths in proportion to their streams, in
/// [`chrome::HEALTH_ORDER`], each health with a stream getting a cell at
/// least, or no cells when there are fewer than healths to show.
fn meter(streams: &[StreamState], width: usize, theme: Theme) -> Line<'static> {
    let counts = chrome::counts(streams);
    let numbers: Vec<usize> = counts.iter().map(|&(_, count)| count).collect();
    let cells = counts
        .iter()
        .zip(shares(&numbers, width))
        .map(|(&(health, _), cells)| {
            let (cell, style) = theme.meter(health);
            Span::styled(cell.repeat(cells), style)
        });
    Line::from(cells.collect::<Vec<_>>())
}

/// Splits `width` cells among `counts` in proportion, each count getting a
/// cell at least: every count its whole share, then the cells left over to
/// the counts whose share lost most to rounding, or the cells over taken
/// back from those it gained most. No cells when they are fewer than the
/// counts.
fn shares(counts: &[usize], width: usize) -> Vec<usize> {
    let total: usize = counts.iter().sum();
    if total == 0 || width < counts.len() {
        return vec![0; counts.len()];
    }
    let quota = |index: usize| (counts[index] * width) as f64 / total as f64;
    let mut cells: Vec<usize> = (0..counts.len())
        .map(|index| (quota(index) as usize).max(1))
        .collect();
    loop {
        let short = |index: &usize| quota(*index) - cells[*index] as f64;
        let by_short = |a: &usize, b: &usize| short(a).total_cmp(&short(b));
        let used: usize = cells.iter().sum();
        match used.cmp(&width) {
            Ordering::Equal => return cells,
            Ordering::Less => {
                let index = (0..counts.len()).rev().max_by(by_short).unwrap_or(0);
                cells[index] += 1;
            }
            Ordering::Greater => {
                let over = (0..counts.len()).filter(|&index| cells[index] > 1);
                let index = over.min_by(by_short).unwrap_or(0);
                cells[index] -= 1;
            }
        }
    }
}

/// The total bitrate at each observation the streams hold, oldest first: the
/// sum of what each measured that many observations before its latest. Only
/// streams with a current observation count, since a paused or unknown
/// stream's observations stopped when it did, and would land at the wrong
/// time.
fn totals(streams: &[StreamState]) -> Vec<Option<f64>> {
    let current: Vec<_> = streams
        .iter()
        .filter(|stream| crate::current(stream).is_some())
        .map(StreamState::history)
        .collect();
    let longest = current
        .iter()
        .map(|history| history.len())
        .max()
        .unwrap_or(0);
    (0..longest)
        .rev()
        .map(|back| {
            let then = current.iter().filter_map(|history| {
                let at = history.len().checked_sub(back + 1)?;
                BITRATE.of(&history[at])
            });
            then.reduce(|sum, kbps| sum + kbps)
        })
        .collect()
}

/// The trend of the last `width` totals, as the Streams view draws a
/// stream's: a line while the total holds steady, and bars from zero to the
/// largest total once it moves. A gap is an observation where no stream
/// measured anything.
fn chart(streams: &[StreamState], width: usize, theme: Theme) -> Span<'static> {
    let totals = totals(streams);
    let top = totals.iter().flatten().copied().fold(1.0, f64::max);
    let shown = &totals[totals.len().saturating_sub(width)..];
    let style = if chrome::steady(shown, top) {
        theme.dim()
    } else {
        theme.series()
    };
    Span::styled(chrome::trend(shown, top), style)
}

/// Whether history records, the word in green while it does, and when
/// alerts are configured, how many were delivered and how many failed,
/// across the webhooks.
fn upkeep(status: &Status, theme: Theme) -> Vec<Span<'static>> {
    let state = match &status.history {
        Recording::Off => Span::styled("off", theme.dim()),
        Recording::On => Span::styled("on", theme.site(Health::Healthy)),
        Recording::Stopped(_) => Span::styled("stopped", theme.error()),
    };
    let mut words = vec![Span::styled("history ", theme.dim()), state];
    if !status.webhooks.is_empty() {
        let sent: u64 = status.webhooks.iter().map(|delivery| delivery.sent).sum();
        let failed: u64 = status.webhooks.iter().map(|delivery| delivery.failed).sum();
        let delivered = if sent == 0 {
            theme.absent()
        } else {
            Style::new()
        };
        words.push(Span::styled(format!("   alerts {sent} sent"), delivered));
        if failed > 0 {
            words.push(Span::styled(format!(" · {failed} failed"), theme.error()));
        }
    }
    words
}
