//! The streams view: one row per stream, in the order the user picked, and
//! under it a strip about the selected stream.

use std::cmp::Ordering;
use std::time::SystemTime;

use maek_core::health::Health;
use maek_core::monitor::{Monitor, StreamState};
use ratatui::Frame;
use ratatui::layout::{Constraint, Layout, Rect};
use ratatui::text::{Line, Span};
use unicode_width::UnicodeWidthStr;

use super::chrome::{self, BITRATE, FPS, JITTER, LOSS, Metric, UNVERIFIED};
use super::cycle;
use super::table::{self, Column};
use super::theme::Theme;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum SortKey {
    /// The order the streams were configured in.
    #[default]
    Config,
    Health,
    Name,
    Loss,
    Bitrate,
}

const SORT_KEYS: [SortKey; 5] = [
    SortKey::Config,
    SortKey::Health,
    SortKey::Name,
    SortKey::Loss,
    SortKey::Bitrate,
];

impl SortKey {
    pub fn next(self) -> Self {
        cycle(&SORT_KEYS, self, 1)
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Config => "config order",
            Self::Health => "health",
            Self::Name => "name",
            Self::Loss => "loss",
            Self::Bitrate => "bitrate",
        }
    }
}

const WORST_FIRST: [Health; 6] = [
    Health::Down,
    Health::Unmeasured,
    Health::Degraded,
    Health::Unknown,
    Health::Healthy,
    Health::Paused,
];

/// Indices into `streams` in the order the view lists them. Health sorts
/// worst first and paused last, then by name. Loss and bitrate sort largest
/// first, with streams that have no current measurement last.
pub fn order(streams: &[StreamState], sort: SortKey) -> Vec<usize> {
    let mut order: Vec<usize> = (0..streams.len()).collect();
    let rank = |stream: &StreamState| WORST_FIRST.iter().position(|&h| h == stream.health);
    let largest_first = |metric: &Metric, a: &StreamState, b: &StreamState| {
        let (a, b) = (metric.latest(a), metric.latest(b));
        b.partial_cmp(&a).unwrap_or(Ordering::Equal)
    };
    match sort {
        SortKey::Config => {}
        SortKey::Health => {
            order.sort_by_key(|&i| (rank(&streams[i]), &streams[i].spec.name));
        }
        SortKey::Name => order.sort_by_key(|&i| &streams[i].spec.name),
        SortKey::Loss => order.sort_by(|&a, &b| largest_first(&LOSS, &streams[a], &streams[b])),
        SortKey::Bitrate => {
            order.sort_by(|&a, &b| largest_first(&BITRATE, &streams[a], &streams[b]));
        }
    }
    order
}

/// The width of a column of stream names: the longest name, but no less than
/// its `title` and no more than 24 cells, past which names end in `…`.
pub fn name_width(streams: &[StreamState], title: &str) -> u16 {
    let longest = streams.iter().map(|s| s.spec.name.width()).max();
    longest.unwrap_or(0).clamp(title.width(), 24) as u16
}

/// Space between column groups: who and how long, what was measured, the
/// trend, and the URL or reason.
const GROUP: u16 = 4;
const LOSS_BAR: usize = 8;
const TREND_WIDTH: usize = 16;

/// The columns in the order of [`row`]'s cells. A narrow terminal drops the
/// URL or reason first, then the trend, the loss bar, fps and jitter.
fn columns(streams: &[StreamState]) -> [Column; 10] {
    [
        Column::left("NAME", name_width(streams, "NAME")),
        Column::left("STATE", 12),
        Column::right("FOR", 6),
        Column::right("BITRATE", 10).gap(GROUP),
        Column::right("LOSS", 6),
        Column::left("", LOSS_BAR as u16).gap(1).drop(2),
        Column::right("JITTER", 8).drop(4),
        Column::right("FPS", 3).drop(3),
        Column::left("TREND", TREND_WIDTH as u16).gap(GROUP).drop(1),
        Column::left("INFO", 10).gap(GROUP).drop(0).fill(),
    ]
}

/// Lines the strip takes: a blank, a rule, the stream's title and its charts.
const STRIP: u16 = 4;
/// The strip shows only while the table keeps all its rows, or this many.
const STRIP_KEEPS: usize = 10;

pub fn render(
    frame: &mut Frame,
    area: Rect,
    monitor: &Monitor,
    selected: usize,
    sort: SortKey,
    now: SystemTime,
    theme: Theme,
) {
    let streams = monitor.streams();
    let order = order(streams, sort);
    let down_pct = monitor.thresholds().loss_down_pct;
    let rows: Vec<Vec<Span>> = order
        .iter()
        .map(|&i| row(&streams[i], now, down_pct, theme))
        .collect();
    let selected_row = order.iter().position(|&i| i == selected);
    let keeps = rows.len().min(STRIP_KEEPS) as u16;
    let strip = selected_row.is_some() && area.height >= STRIP + 1 + keeps;
    let table_height = (rows.len() as u16)
        .saturating_add(1)
        .min(area.height - if strip { STRIP } else { 0 });
    let [table_area, below] =
        Layout::vertical([Constraint::Length(table_height), Constraint::Min(0)]).areas(area);
    table::render(
        frame,
        table_area,
        &columns(streams),
        &rows,
        selected_row,
        theme,
    );
    if strip {
        let area = Rect {
            height: STRIP,
            ..below
        };
        render_strip(frame, area, &streams[selected], now, theme);
    }
}

/// The stream's cells, all in the style of its health.
fn row(stream: &StreamState, now: SystemTime, down_pct: f64, theme: Theme) -> Vec<Span<'static>> {
    let mut info = chrome::reason(stream).unwrap_or_else(|| stream.spec.id.to_string());
    if !stream.spec.tls_verify {
        info = format!("{UNVERIFIED}  {info}");
    }
    let measured = |metric: &Metric| metric.show(metric.latest(stream));
    let style = theme.health(stream.health);
    [
        stream.spec.name.clone(),
        chrome::label(stream.health).to_owned(),
        chrome::health_duration(stream.since, now),
        measured(&BITRATE),
        measured(&LOSS),
        loss_bar(LOSS.latest(stream), down_pct),
        measured(&JITTER),
        measured(&FPS),
        bars(stream, &BITRATE, TREND_WIDTH),
        info,
    ]
    .map(|text| Span::styled(text, style))
    .into()
}

/// Loss as a bar that fills at `down_pct`, so that a full bar always means
/// down by loss. With no measurement there is no bar.
fn loss_bar(loss: Option<f64>, down_pct: f64) -> String {
    let Some(loss) = loss else {
        return String::new();
    };
    let filled = if loss > down_pct {
        LOSS_BAR
    } else {
        ((loss / down_pct * LOSS_BAR as f64) as usize).min(LOSS_BAR - 1)
    };
    "█".repeat(filled) + &"░".repeat(LOSS_BAR - filled)
}

/// The last `width` observations of `metric`, a bar each, scaled from zero
/// to the highest value in the stream's history but never to less than one
/// unit, so that a stream with almost no loss draws low bars. A gap is an
/// observation without a measurement.
fn bars(stream: &StreamState, metric: &Metric, width: usize) -> String {
    const BARS: [char; 8] = ['▁', '▂', '▃', '▄', '▅', '▆', '▇', '█'];
    let history = stream.history();
    let peak = history
        .iter()
        .filter_map(|o| metric.of(o))
        .fold(1.0, f64::max);
    history
        .iter()
        .skip(history.len().saturating_sub(width))
        .map(|observation| match metric.of(observation) {
            Some(value) => BARS[((value / peak * BARS.len() as f64) as usize).min(BARS.len() - 1)],
            None => ' ',
        })
        .collect()
}

/// The selected stream under a rule: its name, URL and what INFO says of it,
/// with how long it has held its health at the right, and over a line of
/// small bitrate, loss and jitter charts with their latest values.
fn render_strip(
    frame: &mut Frame,
    area: Rect,
    stream: &StreamState,
    now: SystemTime,
    theme: Theme,
) {
    let [_, rule, title, charts] = Layout::vertical([Constraint::Length(1); 4]).areas(area);
    frame.render_widget(chrome::rule(theme, area.width), rule);

    let style = theme.health(stream.health);
    let health = crate::health_name(stream.health);
    let held = match stream.since {
        Some(_) => format!(
            "{health} for {} ",
            chrome::health_duration(stream.since, now)
        ),
        None => format!("{health} "),
    };
    let mut left = vec![Span::styled(
        format!(" {}", stream.spec.name),
        theme.strong(),
    )];
    if stream.spec.name != stream.spec.id.as_str() {
        left.push(Span::styled(format!("  {}", stream.spec.id), theme.dim()));
    }
    if let Some(reason) = chrome::reason(stream) {
        left.push(Span::styled(format!("  {reason}"), style));
    }
    if !stream.spec.tls_verify {
        left.push(Span::styled(format!("  {UNVERIFIED}"), theme.warning()));
    }
    let room = usize::from(area.width).saturating_sub(held.width() + 2);
    frame.render_widget(chrome::fit_spans(left, room), title);
    frame.render_widget(Line::from(Span::styled(held, style)).right_aligned(), title);

    let mut line = Line::default();
    for (lead, metric, width) in [
        ("   ", &BITRATE, 10),
        ("    ", &LOSS, 6),
        ("    ", &JITTER, 8),
    ] {
        let latest = metric.show(metric.latest(stream));
        let chart = [
            Span::styled(format!("{lead}{} ", metric.name), theme.dim()),
            Span::styled(
                format!("{:<TREND_WIDTH$}", bars(stream, metric, TREND_WIDTH)),
                style,
            ),
            Span::styled(format!(" {latest:<width$}"), style),
        ];
        let chart_width: usize = chart.iter().map(Span::width).sum();
        if line.width() + chart_width >= usize::from(area.width) {
            break;
        }
        line.spans.extend(chart);
    }
    frame.render_widget(line, charts);
}
