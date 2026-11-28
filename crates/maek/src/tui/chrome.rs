//! What every view shares: the header, rule, tab and help lines, and how
//! health, times and measurements are written.

use std::time::SystemTime;

use jiff::Timestamp;
use jiff::civil::Date;
use jiff::tz::TimeZone;
use maek_core::health::{Health, Thresholds};
use maek_core::model::{Observation, Sample};
use maek_core::monitor::{Monitor, StreamState};
use ratatui::text::{Line, Span};
use unicode_width::{UnicodeWidthChar, UnicodeWidthStr};

use super::theme::Theme;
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

/// The first line of every view: how many streams are in each health, and at
/// the right the sum of their current bitrates and the time. When the counts
/// need the room, the sum goes first, then the time.
pub fn header(
    monitor: &Monitor,
    now: SystemTime,
    zone: &TimeZone,
    theme: Theme,
    width: u16,
) -> Line<'static> {
    let streams = monitor.streams();
    let mut left = vec![
        Span::styled(" maek", theme.strong()),
        Span::raw(format!("   {} streams", streams.len())),
    ];
    let counts = HEALTH_ORDER.into_iter().filter_map(|health| {
        let count = streams.iter().filter(|s| s.health == health).count();
        (count > 0).then_some((count, health))
    });
    for (index, (count, health)) in counts.enumerate() {
        left.push(match index {
            0 => Span::raw("   "),
            _ => Span::styled(" · ", theme.dim()),
        });
        let count = format!("{count} {}", crate::health_name(health));
        left.push(Span::styled(count, theme.health(health)));
    }
    let mut right: Vec<String> = total_bitrate(streams)
        .into_iter()
        .chain([clock(now, zone, local_date(now, zone)) + zone_label(zone)])
        .collect();
    let mut line = Line::from(left);
    while !right.is_empty() {
        let text = right.join("    ");
        let gap = usize::from(width).checked_sub(line.width() + text.width() + 1);
        if let Some(gap) = gap.filter(|&gap| gap >= 3) {
            line.push_span(" ".repeat(gap));
            line.push_span(Span::styled(text, theme.dim()));
            break;
        }
        right.remove(0);
    }
    line
}

/// The sum of the bitrates the streams measure now, if any does.
fn total_bitrate(streams: &[StreamState]) -> Option<String> {
    let current = streams.iter().filter_map(|stream| BITRATE.latest(stream));
    let kbps = current.reduce(|sum, kbps| sum + kbps)?;
    Some(if kbps < 1000.0 {
        format!("{kbps:.0} kbps")
    } else {
        format!("{:.1} Mbps", kbps / 1000.0)
    })
}

/// A thin line across the view, one cell in from each edge.
pub fn rule(theme: Theme, width: u16) -> Line<'static> {
    let line = "─".repeat(usize::from(width.saturating_sub(2)));
    Line::styled(format!(" {line}"), theme.dim())
}

/// The views, each after the key that shows it, with the active one bold
/// and the rest dim, as the title of the panel they draw in.
pub fn tabs(active: View, theme: Theme) -> Vec<Span<'static>> {
    let mut spans = Vec::new();
    for (key, view) in (1..).zip(VIEWS) {
        if key > 1 {
            spans.push(Span::styled(" ─ ", theme.dim()));
        }
        let style = if view == active {
            theme.active()
        } else {
            theme.dim()
        };
        spans.push(Span::styled(format!("{key} {}", view.title()), style));
    }
    spans
}

/// The keys of `view`, each one at normal weight before its dim label. Keys
/// that would not fit in `width` are left out whole.
pub fn help(view: View, theme: Theme, width: u16) -> Line<'static> {
    let keys: &[(&str, &str)] = match view {
        View::Streams => &[
            ("q", "quit"),
            ("↑↓", "select"),
            ("enter", "detail"),
            ("s", "sort"),
            ("a", "add"),
            ("d", "remove"),
            ("p", "pause"),
            ("tab/1-4", "view"),
        ],
        View::Detail => &[
            ("q", "quit"),
            ("↑↓", "stream"),
            ("esc", "back"),
            ("tab/1-4", "view"),
        ],
        View::Events => &[
            ("q", "quit"),
            ("↑↓", "scroll"),
            ("esc", "back"),
            ("tab/1-4", "view"),
        ],
        View::History => &[
            ("q", "quit"),
            ("↑↓", "select"),
            ("esc", "back"),
            ("tab/1-4", "view"),
        ],
    };
    let mut line = Line::raw(" ");
    for (index, (key, label)) in keys.iter().enumerate() {
        let key = if index == 0 {
            format!("{key} ")
        } else {
            format!("   {key} ")
        };
        if line.width() + key.width() + label.width() >= usize::from(width) {
            break;
        }
        line.push_span(key);
        line.push_span(Span::styled(*label, theme.dim()));
    }
    line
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

/// One line per trouble: history that stopped, a capture that stopped, a
/// receive buffer smaller than maek asks for, then each webhook whose newest
/// alert failed. None when all is well.
pub fn notices(trouble: &Trouble, theme: Theme) -> Vec<Line<'static>> {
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
        .map(|text| Line::styled(format!(" {text}"), theme.error()))
        .collect()
}

/// Context for the current view, at the right of its panel's border.
pub fn note(text: String, theme: Theme) -> Vec<Span<'static>> {
    vec![Span::styled(text, theme.dim())]
}

/// `text` in at most `width` cells, ending in `…` when it is cut.
pub fn fit(text: &str, width: usize) -> String {
    if text.width() <= width {
        text.to_owned()
    } else {
        cut(text, width)
    }
}

/// The start of `text` in at most `width` cells, the last of them `…`.
fn cut(text: &str, width: usize) -> String {
    let mut fitted = String::new();
    let mut used = 0;
    for c in text.chars() {
        let cell = c.width().unwrap_or(0);
        if used + cell + 1 > width {
            break;
        }
        fitted.push(c);
        used += cell;
    }
    if width > 0 {
        fitted.push('…');
    }
    fitted
}

/// `spans` in at most `width` cells. When they do not all fit, the last
/// cell shown is `…`, and the spans after it are left out.
pub fn fit_spans(spans: Vec<Span<'static>>, width: usize) -> Line<'static> {
    let total: usize = spans.iter().map(Span::width).sum();
    if total <= width {
        return Line::from(spans);
    }
    let mut line = Line::default();
    let mut room = width;
    for span in spans {
        if span.width() >= room {
            if room > 0 {
                line.push_span(Span::styled(cut(&span.content, room), span.style));
            }
            break;
        }
        room -= span.width();
        line.push_span(span);
    }
    line
}

/// How long a stream has held its health: `12s`, `3m`, `2h05m`, `4d03h`.
pub fn health_duration(since: Option<SystemTime>, now: SystemTime) -> String {
    let Some(since) = since else {
        return "—".into();
    };
    crate::short_duration(now.duration_since(since).unwrap_or_default())
}

pub fn local_date(at: SystemTime, zone: &TimeZone) -> Option<Date> {
    let stamp = Timestamp::try_from(at).ok()?;
    Some(stamp.to_zoned_datetime(zone.clone()).date())
}

/// `HH:MM:SS`, with the date in front when `at` is not on `today`.
pub fn clock(at: SystemTime, zone: &TimeZone, today: Option<Date>) -> String {
    let Ok(stamp) = Timestamp::try_from(at) else {
        return "?".into();
    };
    let local = stamp.to_zoned_datetime(zone.clone());
    let format = if Some(local.date()) == today {
        "%H:%M:%S"
    } else {
        "%Y-%m-%d %H:%M:%S"
    };
    local.strftime(format).to_string()
}

/// Says that times are UTC when the system's time zone is unknown.
pub fn zone_label(zone: &TimeZone) -> &'static str {
    if zone.is_unknown() { " UTC" } else { "" }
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
    /// Where the metric makes a stream a problem, if it ever does.
    limit: fn(&Thresholds) -> Option<f64>,
}

pub const BITRATE: Metric = Metric {
    name: "bitrate",
    unit: " kbps",
    decimals: 0,
    read: |sample| Some(sample.bitrate_kbps),
    limit: |_| None,
};
pub const LOSS: Metric = Metric {
    name: "loss",
    unit: "%",
    decimals: 1,
    read: |sample| Some(sample.loss_pct),
    limit: |limits| Some(limits.loss_down_pct),
};
pub const JITTER: Metric = Metric {
    name: "jitter",
    unit: " ms",
    decimals: 1,
    read: |sample| Some(sample.jitter_ms),
    limit: |limits| Some(limits.jitter_degraded_ms),
};
pub const FPS: Metric = Metric {
    name: "fps",
    unit: "",
    decimals: 0,
    read: |sample| sample.fps,
    limit: |_| None,
};

impl Metric {
    pub fn of(&self, observation: &Observation) -> Option<f64> {
        match observation {
            Observation::Measured(sample) => (self.read)(sample),
            _ => None,
        }
    }

    /// The top of a chart of `values`: the largest of them, but no less
    /// than the metric's limit, so that a bar's height says how close the
    /// stream is to trouble, or with no limit no less than one unit.
    pub fn top(&self, limits: &Thresholds, values: impl Iterator<Item = f64>) -> f64 {
        values.fold((self.limit)(limits).unwrap_or(1.0), f64::max)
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
