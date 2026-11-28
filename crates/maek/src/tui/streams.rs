//! The streams view: one row per stream.

use std::time::SystemTime;

use maek_core::model::Observation;
use maek_core::monitor::{Monitor, StreamState};
use ratatui::layout::Constraint;
use ratatui::style::{Color, Modifier, Style};
use ratatui::widgets::{Cell, Row, Table};

use super::chrome::{color, health_duration, label};

pub fn table(monitor: &Monitor, now: SystemTime) -> Table<'static> {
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
    Table::new(
        monitor.streams().iter().map(|stream| row(stream, now)),
        widths,
    )
    .header(header)
    .column_spacing(2)
    .row_highlight_style(Style::new().add_modifier(Modifier::REVERSED))
}

fn row(stream: &StreamState, now: SystemTime) -> Row<'static> {
    let dash = || "—".to_owned();
    let (bitrate, loss, jitter, fps, info) = match stream.latest() {
        Some(Observation::Measured(sample)) => (
            format!("{:.0} kbps", sample.bitrate_kbps),
            format!("{:.1}%", sample.loss_pct),
            format!("{:.1} ms", sample.jitter_ms),
            sample.fps.map_or_else(dash, |fps| format!("{fps:.0}")),
            stream.spec.id.to_string(),
        ),
        Some(Observation::Unmeasured(reason)) => {
            (dash(), dash(), dash(), dash(), reason.to_string())
        }
        Some(Observation::Unreachable(reason)) => {
            (dash(), dash(), dash(), dash(), reason.to_string())
        }
        None => (dash(), dash(), dash(), dash(), stream.spec.id.to_string()),
    };
    let health_style = Style::new().fg(color(stream.health));
    Row::new([
        Cell::new(label(stream.health)).style(health_style),
        Cell::new(stream.spec.name.clone()),
        Cell::new(health_duration(stream.since, now)),
        Cell::new(bitrate),
        Cell::new(loss),
        Cell::new(jitter),
        Cell::new(fps),
        Cell::new(trend(stream)).style(health_style),
        Cell::new(info).style(Style::new().fg(Color::DarkGray)),
    ])
}

pub const TREND_WIDTH: usize = 20;

/// Bitrate of the most recent observations as a bar per observation, scaled
/// to the highest bitrate in the stream's history. Gaps are observations
/// without a measurement.
pub fn trend(stream: &StreamState) -> String {
    const BARS: [char; 8] = ['▁', '▂', '▃', '▄', '▅', '▆', '▇', '█'];
    let bitrate = |observation: &Observation| match observation {
        Observation::Measured(sample) => Some(sample.bitrate_kbps),
        _ => None,
    };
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
