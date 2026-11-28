//! Terminal front end. Reads the monitor and renders it; holds no monitoring
//! logic of its own.

use std::time::SystemTime;

use anyhow::Result;
use maek_core::health::Health;
use maek_core::model::Observation;
use maek_core::monitor::{Monitor, StreamState};
use ratatui::crossterm::event::{self, Event, KeyCode, KeyEventKind, KeyModifiers};
use ratatui::layout::{Constraint, Layout};
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Cell, Row, Table, TableState};
use ratatui::{DefaultTerminal, Frame};

use crate::POLL_PERIOD;
use crate::source::Source;

/// Runs the TUI until the user quits.
pub fn run(monitor: &mut Monitor, source: Source) -> Result<()> {
    let mut terminal = ratatui::init();
    let result = event_loop(&mut terminal, monitor, source);
    ratatui::restore();
    result
}

fn event_loop(
    terminal: &mut DefaultTerminal,
    monitor: &mut Monitor,
    mut source: Source,
) -> Result<()> {
    let mut selection = TableState::default().with_selected(Some(0));
    loop {
        for (id, observation) in source.drain() {
            monitor.record(&id, observation, SystemTime::now());
        }
        terminal.draw(|frame| draw(frame, monitor, &mut selection))?;

        if !event::poll(POLL_PERIOD)? {
            continue;
        }
        let Event::Key(key) = event::read()? else {
            continue;
        };
        if key.kind != KeyEventKind::Press {
            continue;
        }
        match key.code {
            KeyCode::Char('q') | KeyCode::Esc => return Ok(()),
            KeyCode::Char('c') if key.modifiers.contains(KeyModifiers::CONTROL) => return Ok(()),
            KeyCode::Down | KeyCode::Char('j') => selection.select_next(),
            KeyCode::Up | KeyCode::Char('k') => selection.select_previous(),
            _ => {}
        }
    }
}

fn draw(frame: &mut Frame, monitor: &Monitor, selection: &mut TableState) {
    let [summary_area, table_area, help_area] = Layout::vertical([
        Constraint::Length(1),
        Constraint::Min(0),
        Constraint::Length(1),
    ])
    .areas(frame.area());

    frame.render_widget(summary(monitor), summary_area);
    frame.render_stateful_widget(table(monitor), table_area, selection);
    frame.render_widget(
        Line::styled(" q quit   ↑/↓ select", Style::new().fg(Color::DarkGray)),
        help_area,
    );
}

const HEALTH_ORDER: [Health; 5] = [
    Health::Healthy,
    Health::Degraded,
    Health::Unmeasured,
    Health::Down,
    Health::Unknown,
];

fn label(health: Health) -> &'static str {
    match health {
        Health::Unknown => "? unknown",
        Health::Healthy => "● healthy",
        Health::Degraded => "▲ degraded",
        Health::Unmeasured => "◌ unmeasured",
        Health::Down => "✖ down",
    }
}

fn color(health: Health) -> Color {
    match health {
        Health::Unknown => Color::DarkGray,
        Health::Healthy => Color::Green,
        Health::Degraded => Color::Yellow,
        Health::Unmeasured => Color::Magenta,
        Health::Down => Color::Red,
    }
}

fn summary(monitor: &Monitor) -> Line<'static> {
    let streams = monitor.streams();
    let mut spans = vec![
        Span::styled(" maek ", Style::new().add_modifier(Modifier::BOLD)),
        Span::raw(format!(" {} streams", streams.len())),
    ];
    for health in HEALTH_ORDER {
        let count = streams.iter().filter(|s| s.health == health).count();
        if count > 0 {
            spans.push(Span::styled(
                format!("   {count} {}", label(health)),
                Style::new().fg(color(health)),
            ));
        }
    }
    Line::from(spans)
}

fn table(monitor: &Monitor) -> Table<'static> {
    let header = Row::new([
        "STATE", "NAME", "BITRATE", "LOSS", "JITTER", "FPS", "TREND", "INFO",
    ])
    .style(Style::new().add_modifier(Modifier::BOLD | Modifier::UNDERLINED));
    let widths = [
        Constraint::Length(13),
        Constraint::Length(18),
        Constraint::Length(10),
        Constraint::Length(7),
        Constraint::Length(8),
        Constraint::Length(5),
        Constraint::Length(TREND_WIDTH as u16),
        Constraint::Min(10),
    ];
    Table::new(monitor.streams().iter().map(row), widths)
        .header(header)
        .column_spacing(2)
        .row_highlight_style(Style::new().add_modifier(Modifier::REVERSED))
}

fn row(stream: &StreamState) -> Row<'static> {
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
        Cell::new(bitrate),
        Cell::new(loss),
        Cell::new(jitter),
        Cell::new(fps),
        Cell::new(trend(stream)).style(health_style),
        Cell::new(info).style(Style::new().fg(Color::DarkGray)),
    ])
}

const TREND_WIDTH: usize = 20;

/// Bitrate of the most recent observations as a bar per observation, scaled
/// to the highest bitrate in the stream's history. Gaps are observations
/// without a measurement.
fn trend(stream: &StreamState) -> String {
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

#[cfg(test)]
mod tests {
    use std::time::UNIX_EPOCH;

    use maek_core::health::Thresholds;
    use maek_core::model::{Sample, StreamSpec, Unreachable};
    use ratatui::Terminal;
    use ratatui::backend::TestBackend;

    use super::*;

    fn measured(bitrate_kbps: f64, loss_pct: f64) -> Observation {
        Observation::Measured(Sample {
            bitrate_kbps,
            loss_pct,
            jitter_ms: 2.5,
            fps: Some(30.0),
            setup_latency_ms: None,
            packets_received: 400,
            packets_lost: 0,
        })
    }

    fn monitor() -> Monitor {
        Monitor::new(
            [
                StreamSpec::new("lobby", "rtsp://admin:hunter2@cam-1/live"),
                StreamSpec::new("dock", "rtsp://cam-2/live"),
                StreamSpec::new("garage", "rtsp://cam-3/live"),
            ],
            Thresholds::default(),
        )
    }

    fn render(monitor: &Monitor) -> Vec<String> {
        let mut terminal = Terminal::new(TestBackend::new(120, 6)).unwrap();
        let mut selection = TableState::default();
        terminal
            .draw(|frame| draw(frame, monitor, &mut selection))
            .unwrap();
        let buffer = terminal.backend().buffer();
        (0..buffer.area.height)
            .map(|y| {
                (0..buffer.area.width)
                    .map(|x| buffer[(x, y)].symbol())
                    .collect::<String>()
            })
            .collect()
    }

    #[test]
    fn renders_every_kind_of_row() {
        let mut monitor = monitor();
        let ids: Vec<_> = monitor
            .streams()
            .iter()
            .map(|s| s.spec.id.clone())
            .collect();
        monitor.record(&ids[0], measured(4000.0, 0.1), UNIX_EPOCH);
        monitor.record(
            &ids[1],
            Observation::Unreachable(Unreachable::Timeout),
            UNIX_EPOCH,
        );

        let lines = render(&monitor);
        let line = |needle: &str| {
            lines
                .iter()
                .find(|line| line.contains(needle))
                .unwrap_or_else(|| panic!("no line with {needle:?} in {lines:#?}"))
        };

        let summary = &lines[0];
        assert!(summary.contains("3 streams"), "{summary}");
        assert!(summary.contains("1 ● healthy"), "{summary}");
        assert!(summary.contains("1 ✖ down"), "{summary}");
        assert!(summary.contains("1 ? unknown"), "{summary}");
        assert!(!summary.contains("degraded"), "{summary}");

        let lobby = line("lobby");
        for cell in [
            "● healthy",
            "4000 kbps",
            "0.1%",
            "2.5 ms",
            "30",
            "rtsp://cam-1/live",
        ] {
            assert!(lobby.contains(cell), "{cell:?} missing from {lobby}");
        }
        let dock = line("dock");
        assert!(
            dock.contains("✖ down") && dock.contains("timed out"),
            "{dock}"
        );
        assert!(line("garage").contains("? unknown"));
    }

    #[test]
    fn never_shows_credentials() {
        let mut monitor = monitor();
        let id = monitor.streams()[0].spec.id.clone();
        monitor.record(&id, measured(4000.0, 0.1), UNIX_EPOCH);
        assert!(!render(&monitor).concat().contains("hunter2"));
    }

    #[test]
    fn trend_scales_to_the_peak_and_leaves_gaps() {
        let mut monitor = monitor();
        let id = monitor.streams()[0].spec.id.clone();
        monitor.record(&id, measured(1000.0, 0.0), UNIX_EPOCH);
        monitor.record(
            &id,
            Observation::Unreachable(Unreachable::Timeout),
            UNIX_EPOCH,
        );
        monitor.record(&id, measured(4000.0, 0.0), UNIX_EPOCH);
        monitor.record(&id, measured(2000.0, 0.0), UNIX_EPOCH);
        assert_eq!(trend(&monitor.streams()[0]), "▃ █▅");
    }

    #[test]
    fn trend_shows_only_the_most_recent_observations() {
        let mut monitor = monitor();
        let id = monitor.streams()[0].spec.id.clone();
        for _ in 0..TREND_WIDTH + 5 {
            monitor.record(&id, measured(1000.0, 0.0), UNIX_EPOCH);
        }
        assert_eq!(trend(&monitor.streams()[0]), "█".repeat(TREND_WIDTH));
    }
}
