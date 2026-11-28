//! Terminal front end. Reads the monitor and renders it; holds no monitoring
//! logic of its own.

mod chrome;
mod streams;

use std::time::SystemTime;

use anyhow::Result;
use maek_core::monitor::Monitor;
use ratatui::crossterm::event::{self, Event, KeyCode, KeyEventKind, KeyModifiers};
use ratatui::layout::{Constraint, Layout};
use ratatui::style::{Color, Style};
use ratatui::text::Line;
use ratatui::widgets::TableState;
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
        let now = SystemTime::now();
        for (id, observation) in source.drain() {
            monitor.record(&id, observation, now);
        }
        terminal.draw(|frame| draw(frame, monitor, &mut selection, now))?;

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

fn draw(frame: &mut Frame, monitor: &Monitor, selection: &mut TableState, now: SystemTime) {
    let [summary_area, table_area, help_area] = Layout::vertical([
        Constraint::Length(1),
        Constraint::Min(0),
        Constraint::Length(1),
    ])
    .areas(frame.area());

    frame.render_widget(chrome::summary(monitor), summary_area);
    frame.render_stateful_widget(streams::table(monitor, now), table_area, selection);
    frame.render_widget(
        Line::styled(" q quit   ↑/↓ select", Style::new().fg(Color::DarkGray)),
        help_area,
    );
}

#[cfg(test)]
mod tests {
    use std::time::{Duration, UNIX_EPOCH};

    use maek_core::health::Thresholds;
    use maek_core::model::{Observation, Sample, StreamSpec, Unreachable};
    use ratatui::Terminal;
    use ratatui::backend::TestBackend;

    use super::streams::{TREND_WIDTH, trend};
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

    fn render(monitor: &Monitor, now: SystemTime) -> Vec<String> {
        let mut terminal = Terminal::new(TestBackend::new(120, 6)).unwrap();
        let mut selection = TableState::default();
        terminal
            .draw(|frame| draw(frame, monitor, &mut selection, now))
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

        let lines = render(&monitor, UNIX_EPOCH);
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
    fn for_column_shows_time_in_current_health() {
        let mut monitor = monitor();
        let id = monitor.streams()[0].spec.id.clone();
        let start = UNIX_EPOCH + Duration::from_secs(1000);
        monitor.record(&id, measured(4000.0, 0.1), start);
        for (elapsed, expected) in [
            (0, "0s"),
            (12, "12s"),
            (3 * 60, "3m"),
            (2 * 3600 + 5 * 60, "2h05m"),
            ((4 * 24 + 3) * 3600, "4d03h"),
        ] {
            let lines = render(&monitor, start + Duration::from_secs(elapsed));
            let column = lines[1].find("FOR").unwrap();
            let cell = |line: &str| {
                line.chars()
                    .skip(column)
                    .take_while(|&c| c != ' ')
                    .collect::<String>()
            };
            assert_eq!(cell(&lines[2]), expected);
            assert_eq!(cell(&lines[3]), "—");
        }
    }

    #[test]
    fn never_shows_credentials() {
        let mut monitor = monitor();
        let id = monitor.streams()[0].spec.id.clone();
        monitor.record(&id, measured(4000.0, 0.1), UNIX_EPOCH);
        assert!(!render(&monitor, UNIX_EPOCH).concat().contains("hunter2"));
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
