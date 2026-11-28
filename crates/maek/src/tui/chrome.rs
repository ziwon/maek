//! What every view shares: the summary, tab and help lines, and how health
//! and measurements are written.

use std::time::SystemTime;

use maek_core::health::Health;
use maek_core::model::{Observation, Sample};
use maek_core::monitor::{Monitor, StreamState};
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};

use super::{VIEWS, View};
use crate::notify::Delivery;

const HEALTH_ORDER: [Health; 6] = [
    Health::Healthy,
    Health::Degraded,
    Health::Unmeasured,
    Health::Down,
    Health::Unknown,
    Health::Paused,
];

pub fn label(health: Health) -> &'static str {
    match health {
        Health::Unknown => "? unknown",
        Health::Healthy => "● healthy",
        Health::Degraded => "▲ degraded",
        Health::Unmeasured => "◌ unmeasured",
        Health::Down => "✖ down",
        Health::Paused => "⏸ paused",
    }
}

pub fn color(health: Health) -> Color {
    match health {
        Health::Unknown | Health::Paused => Color::DarkGray,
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

/// The active tab is drawn in color, not reverse video, which marks only the
/// selected row.
pub fn tabs(active: View) -> Line<'static> {
    let mut spans = Vec::new();
    for (index, view) in VIEWS.into_iter().enumerate() {
        if index > 0 {
            spans.push(Span::raw(" "));
        }
        let style = if view == active {
            Style::new()
                .fg(Color::Black)
                .bg(Color::Cyan)
                .add_modifier(Modifier::BOLD)
        } else {
            Style::new()
        };
        spans.push(Span::styled(
            format!(" {} {} ", index + 1, view.title()),
            style,
        ));
    }
    Line::from(spans)
}

pub fn help(view: View) -> Line<'static> {
    let keys = match view {
        View::Streams => {
            "q quit   ↑/↓ select   enter detail   s sort   a add   d remove   p pause   tab/1-4 view"
        }
        View::Detail => "q quit   ↑/↓ stream   esc back   tab/1-4 view",
        View::Events => "q quit   ↑/↓ scroll   esc back   tab/1-4 view",
        View::History => "q quit   ↑/↓ select   esc back   tab/1-4 view",
    };
    Line::styled(format!(" {keys}"), Style::new().fg(Color::DarkGray))
}

/// What has gone wrong out of sight: why history or a capture stopped, why
/// bursts may overflow maek's UDP sockets, and how alerts to each webhook
/// fared.
#[derive(Debug, Default)]
pub struct Trouble {
    pub history: Option<String>,
    pub capture: Option<String>,
    pub buffer: Option<String>,
    pub webhooks: Vec<Delivery>,
}

/// One red line per trouble: history that stopped, a capture that stopped, a
/// receive buffer smaller than maek asks for, then each webhook whose newest
/// alert failed. None when all is well.
pub fn notices(trouble: &Trouble) -> Vec<Line<'static>> {
    let alerts = trouble.webhooks.iter().filter_map(|delivery| {
        let reason = delivery.last_error.as_ref()?;
        Some(format!(
            "alert to {} failed: {reason} ({} failed)",
            delivery.origin, delivery.failed
        ))
    });
    trouble
        .history
        .iter()
        .chain(&trouble.capture)
        .chain(&trouble.buffer)
        .cloned()
        .chain(alerts)
        .map(|text| Line::styled(format!(" {text}"), Style::new().fg(Color::Red)))
        .collect()
}

/// Context for the current view, at the right end of the tab line.
pub fn note(text: String) -> Line<'static> {
    let text = Span::styled(format!("{text} "), Style::new().fg(Color::DarkGray));
    Line::from(text).right_aligned()
}

/// How long a stream has held its health: `12s`, `3m`, `2h05m`, `4d03h`.
pub fn health_duration(since: Option<SystemTime>, now: SystemTime) -> String {
    let Some(since) = since else {
        return "—".into();
    };
    crate::short_duration(now.duration_since(since).unwrap_or_default())
}

/// Marks an `rtsps://` stream that accepts any certificate.
pub const UNVERIFIED: &str = "TLS unverified";

/// Why the stream's current observation has no measurement, if it has none.
pub fn reason(stream: &StreamState) -> Option<String> {
    match crate::current(stream)? {
        Observation::Measured(_) => None,
        Observation::Unmeasured(reason) => Some(reason.to_string()),
        Observation::Unreachable(reason) => Some(reason.to_string()),
    }
}

/// One number a measurement carries, and how the TUI writes it.
pub struct Metric {
    pub name: &'static str,
    unit: &'static str,
    decimals: usize,
    read: fn(&Sample) -> Option<f64>,
}

pub const BITRATE: Metric = Metric {
    name: "bitrate",
    unit: " kbps",
    decimals: 0,
    read: |sample| Some(sample.bitrate_kbps),
};
pub const LOSS: Metric = Metric {
    name: "loss",
    unit: "%",
    decimals: 1,
    read: |sample| Some(sample.loss_pct),
};
pub const JITTER: Metric = Metric {
    name: "jitter",
    unit: " ms",
    decimals: 1,
    read: |sample| Some(sample.jitter_ms),
};
pub const FPS: Metric = Metric {
    name: "fps",
    unit: "",
    decimals: 0,
    read: |sample| sample.fps,
};

impl Metric {
    pub fn of(&self, observation: &Observation) -> Option<f64> {
        match observation {
            Observation::Measured(sample) => (self.read)(sample),
            _ => None,
        }
    }

    pub fn latest(&self, stream: &StreamState) -> Option<f64> {
        crate::current(stream).and_then(|observation| self.of(observation))
    }

    pub fn show(&self, value: Option<f64>) -> String {
        value.map_or_else(
            || "—".into(),
            |value| format!("{value:.*}{}", self.decimals, self.unit),
        )
    }
}
