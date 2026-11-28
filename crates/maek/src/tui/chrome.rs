//! What every view shares: the summary line, and how health is written.

use std::time::SystemTime;

use maek_core::health::Health;
use maek_core::monitor::Monitor;
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};

const HEALTH_ORDER: [Health; 5] = [
    Health::Healthy,
    Health::Degraded,
    Health::Unmeasured,
    Health::Down,
    Health::Unknown,
];

pub fn label(health: Health) -> &'static str {
    match health {
        Health::Unknown => "? unknown",
        Health::Healthy => "● healthy",
        Health::Degraded => "▲ degraded",
        Health::Unmeasured => "◌ unmeasured",
        Health::Down => "✖ down",
    }
}

pub fn color(health: Health) -> Color {
    match health {
        Health::Unknown => Color::DarkGray,
        Health::Healthy => Color::Green,
        Health::Degraded => Color::Yellow,
        Health::Unmeasured => Color::Magenta,
        Health::Down => Color::Red,
    }
}

pub fn summary(monitor: &Monitor) -> Line<'static> {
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

pub fn health_duration(since: Option<SystemTime>, now: SystemTime) -> String {
    let Some(since) = since else {
        return "—".into();
    };
    let seconds = now.duration_since(since).unwrap_or_default().as_secs();
    let minutes = seconds / 60;
    let hours = minutes / 60;
    match seconds {
        0..=59 => format!("{seconds}s"),
        60..=3599 => format!("{minutes}m"),
        3600..=86399 => format!("{hours}h{:02}m", minutes % 60),
        _ => format!("{}d{:02}h", hours / 24, hours % 24),
    }
}
