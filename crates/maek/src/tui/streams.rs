//! The streams view: one row per stream, in the order the user picked, and
//! the Selected stream panel about the stream its bar is on.

use std::cmp::Ordering;
use std::time::SystemTime;

use maek_core::health::{Health, Thresholds};
use maek_core::model::Observation;
use maek_core::monitor::{Monitor, StreamState};
use ratatui::Frame;
use ratatui::layout::Rect;
use ratatui::text::{Line, Span};

use super::chrome::{self, BITRATE, FPS, JITTER, LOSS, Metric, UNVERIFIED};
use super::cycle;
use super::panels::Note;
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

/// Space between column groups: who and how long, what was measured, the
/// trend, and the URL or reason.
const GROUP: u16 = 4;
const LOSS_BAR: usize = 8;
const TREND_WIDTH: usize = 16;

/// The columns in the order of [`row`]'s cells. A narrow terminal drops the
/// URL or reason first, then the trend, the loss bar, fps and jitter.
fn columns(streams: &[StreamState]) -> [Column; 10] {
    [
        Column::left("NAME", table::name_width("NAME", names(streams))),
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

pub fn names(streams: &[StreamState]) -> impl Iterator<Item = &str> {
    streams.iter().map(|stream| stream.spec.name.as_str())
}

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
    let limits = monitor.thresholds();
    let rows: Vec<Vec<Span>> = order
        .iter()
        .map(|&i| row(&streams[i], now, limits, theme))
        .collect();
    let selected_row = order.iter().position(|&i| i == selected);
    table::render(frame, area, &columns(streams), &rows, selected_row, theme);
}

/// The stream's cells, all in the style of its health.
fn row(
    stream: &StreamState,
    now: SystemTime,
    limits: &Thresholds,
    theme: Theme,
) -> Vec<Span<'static>> {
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
        loss_bar(LOSS.latest(stream), limits.loss_down_pct),
        measured(&JITTER),
        measured(&FPS),
        trend(stream, limits),
        info,
    ]
    .map(|text| Span::styled(text, style))
    .into()
}

/// Loss as a bar that fills at `down_pct`, so that a full bar always means
/// down by loss. With no measurement, or too little loss to fill a cell,
/// there is no bar.
fn loss_bar(loss: Option<f64>, down_pct: f64) -> String {
    let Some(loss) = loss else {
        return String::new();
    };
    let filled = if loss > down_pct {
        LOSS_BAR
    } else {
        ((loss / down_pct * LOSS_BAR as f64) as usize).min(LOSS_BAR - 1)
    };
    if filled == 0 {
        return String::new();
    }
    "█".repeat(filled) + &"░".repeat(LOSS_BAR - filled)
}

const BARS: [char; 8] = ['▁', '▂', '▃', '▄', '▅', '▆', '▇', '█'];

/// The stream's last `width` observations, oldest first.
fn recent(stream: &StreamState, width: usize) -> impl Iterator<Item = &Observation> + Clone {
    let history = stream.history();
    history.iter().skip(history.len().saturating_sub(width))
}

/// The top of a chart of `metric` over the stream's history, as Detail
/// draws it, so that the strip and Detail agree.
fn top(stream: &StreamState, metric: &Metric, limits: &Thresholds) -> f64 {
    let history = stream.history().iter();
    metric.top(limits, history.filter_map(|o| metric.of(o)))
}

/// The last `width` observations of `metric`, a bar each, scaled from zero
/// to its [`top`]. A gap is an observation without a measurement.
fn bars(stream: &StreamState, metric: &Metric, width: usize, limits: &Thresholds) -> String {
    let top = top(stream, metric, limits);
    recent(stream, width)
        .map(|observation| match metric.of(observation) {
            Some(value) => BARS[((value / top * BARS.len() as f64) as usize).min(BARS.len() - 1)],
            None => ' ',
        })
        .collect()
}

/// The bitrate trend: a steady line while the bitrates in its window stay
/// within one bar level of each other, so a steady stream says nothing, and
/// bars once they move more, so a dip shows. A gap is an observation without
/// a measurement in both.
fn trend(stream: &StreamState, limits: &Thresholds) -> String {
    let level = top(stream, &BITRATE, limits) / BARS.len() as f64;
    let measured = recent(stream, TREND_WIDTH).filter_map(|o| BITRATE.of(o));
    let low = measured.clone().fold(f64::INFINITY, f64::min);
    let high = measured.fold(f64::NEG_INFINITY, f64::max);
    if high - low >= level {
        return bars(stream, &BITRATE, TREND_WIDTH, limits);
    }
    recent(stream, TREND_WIDTH)
        .map(|observation| match BITRATE.of(observation) {
            Some(_) => '─',
            None => ' ',
        })
        .collect()
}

/// The Selected stream panel's title, the stream's name and URL, and how
/// long it has held its health, in that health's style.
pub fn selected_title(
    stream: &StreamState,
    now: SystemTime,
    theme: Theme,
) -> (Vec<Span<'static>>, Note) {
    let mut title = vec![Span::styled(stream.spec.name.clone(), theme.strong())];
    if stream.spec.name != stream.spec.id.as_str() {
        title.push(Span::styled(" ─ ", theme.dim()));
        title.push(Span::styled(stream.spec.id.to_string(), theme.dim()));
    }
    let health = crate::health_name(stream.health);
    let held = match stream.since {
        Some(_) => format!(
            "{health} for {}",
            chrome::health_duration(stream.since, now)
        ),
        None => health.to_owned(),
    };
    let held = Span::styled(held, theme.health(stream.health));
    (title, Note::Status(vec![held]))
}

/// Blank cells after each of the Selected stream panel's charts.
const CHART_GAP: usize = 5;

/// Inside the Selected stream panel: small bitrate, loss and jitter charts
/// under their latest values, and at the right of the values why nothing was
/// measured and whether the certificate goes unchecked.
pub fn render_selected(
    frame: &mut Frame,
    area: Rect,
    stream: &StreamState,
    limits: &Thresholds,
    theme: Theme,
) {
    let style = theme.health(stream.health);
    let column = usize::from(area.width.saturating_sub(1)) / 3;
    let mut values_end = area.x;
    for (index, metric) in [&BITRATE, &LOSS, &JITTER].into_iter().enumerate() {
        let x = area.x + 1 + (index * column) as u16;
        let value = Line::from(vec![
            Span::styled(format!("{} ", metric.name), theme.dim()),
            Span::styled(metric.show(metric.latest(stream)), style),
        ]);
        values_end = x + value.width() as u16;
        let chart = bars(stream, metric, column.saturating_sub(CHART_GAP), limits);
        frame.render_widget(value, Rect::new(x, area.y, column as u16, 1));
        frame.render_widget(
            Span::styled(chart, style),
            Rect::new(x, area.y + 1, column as u16, 1),
        );
    }

    // When both do not fit, the reason goes first, since it says what is wrong now.
    let room = usize::from(area.right().saturating_sub(values_end + 3));
    let reason = chrome::reason(stream).map(|reason| Span::styled(reason, style));
    let unverified = (!stream.spec.tls_verify).then(|| Span::styled(UNVERIFIED, theme.warning()));
    let note = match (reason, unverified) {
        (Some(reason), Some(unverified)) if reason.width() + 2 + unverified.width() <= room => {
            vec![reason, Span::raw("  "), unverified]
        }
        (Some(reason), _) => vec![reason],
        (None, unverified) => unverified.into_iter().collect(),
    };
    let note = chrome::fit_spans(note, room);
    let width = note.width() as u16;
    if width > 0 {
        let x = area.right() - 1 - width;
        frame.render_widget(note, Rect::new(x, area.y, width, 1));
    }
}
