//! The streams view: one row per stream, in the order the user picked.

use std::cmp::Ordering;
use std::time::SystemTime;

use maek_core::health::Health;
use maek_core::model::Observation;
use maek_core::monitor::{Monitor, StreamState};
use ratatui::Frame;
use ratatui::layout::{Constraint, Rect};
use ratatui::style::{Color, Modifier, Style};
use ratatui::widgets::{Cell, Row, Table, TableState};

use super::chrome::{self, BITRATE, FPS, JITTER, LOSS, Metric, UNVERIFIED};
use super::cycle;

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

pub fn render(
    frame: &mut Frame,
    area: Rect,
    monitor: &Monitor,
    selected: usize,
    sort: SortKey,
    now: SystemTime,
) {
    let streams = monitor.streams();
    let order = order(streams, sort);
    let header = Row::new([
        "STATE", "NAME", "FOR", "BITRATE", "LOSS", "JITTER", "FPS", "TREND", "INFO",
    ])
    .style(Style::new().add_modifier(Modifier::BOLD | Modifier::UNDERLINED));
    let widths = [
        Constraint::Length(12),
        Constraint::Length(18),
        Constraint::Length(8),
        Constraint::Length(10),
        Constraint::Length(6),
        Constraint::Length(8),
        Constraint::Length(5),
        Constraint::Length(TREND_WIDTH as u16),
        Constraint::Min(10),
    ];
    let table = Table::new(order.iter().map(|&i| row(&streams[i], now)), widths)
        .header(header)
        .column_spacing(2)
        .row_highlight_style(Style::new().add_modifier(Modifier::REVERSED));
    let selected_row = order.iter().position(|&i| i == selected);
    frame.render_stateful_widget(
        table,
        area,
        &mut TableState::default().with_selected(selected_row),
    );
}

fn row(stream: &StreamState, now: SystemTime) -> Row<'static> {
    let health_style = Style::new().fg(chrome::color(stream.health));
    let mut info = chrome::reason(stream).unwrap_or_else(|| stream.spec.id.to_string());
    if !stream.spec.tls_verify {
        info = format!("{UNVERIFIED}  {info}");
    }
    let measured = |metric: &Metric| Cell::new(metric.show(metric.latest(stream)));
    let row_style = match stream.health {
        Health::Paused => health_style,
        _ => Style::new(),
    };
    Row::new([
        Cell::new(chrome::label(stream.health)).style(health_style),
        Cell::new(stream.spec.name.clone()),
        Cell::new(chrome::health_duration(stream.since, now)),
        measured(&BITRATE),
        measured(&LOSS),
        measured(&JITTER),
        measured(&FPS),
        Cell::new(trend(stream)).style(health_style),
        Cell::new(info).style(Style::new().fg(Color::DarkGray)),
    ])
    .style(row_style)
}

const TREND_WIDTH: usize = 20;

/// Bitrate of the most recent observations as a bar per observation, scaled
/// to the highest bitrate in the stream's history. Gaps are observations
/// without a measurement.
fn trend(stream: &StreamState) -> String {
    const BARS: [char; 8] = ['▁', '▂', '▃', '▄', '▅', '▆', '▇', '█'];
    let bitrate = |observation: &Observation| BITRATE.of(observation);
    let history = stream.history();
    let peak = history.iter().filter_map(bitrate).fold(0.0, f64::max);
    let skip = history.len().saturating_sub(TREND_WIDTH);
    history
        .iter()
        .skip(skip)
        .map(|observation| match bitrate(observation) {
            Some(kbps) if peak > 0.0 => {
                let level = (kbps / peak * BARS.len() as f64) as usize;
                BARS[level.min(BARS.len() - 1)]
            }
            _ => ' ',
        })
        .collect()
}
