//! What every view shares: the header, tab and help lines, the notices, and
//! how health, times and measurements are written.

use std::time::SystemTime;

use jiff::Timestamp;
use jiff::civil::Date;
use jiff::tz::TimeZone;
use maek_core::health::{Health, Thresholds};
use maek_core::model::{Observation, Sample};
use maek_core::monitor::{Monitor, StreamState};
use ratatui::Frame;
use ratatui::layout::Rect;
use ratatui::style::Style;
use ratatui::text::{Line, Span};
use ratatui::widgets::{RenderDirection, Sparkline};
use unicode_width::{UnicodeWidthChar, UnicodeWidthStr};

use super::theme::Theme;
use super::{VIEWS, View};
use crate::history::HistoryWriter;
use crate::notify::Delivery;

/// The order healths are counted in, wherever streams are counted by health.
pub const HEALTH_ORDER: [Health; 6] = [
    Health::Healthy,
    Health::Degraded,
    Health::Unmeasured,
    Health::Down,
    Health::Paused,
    Health::Unknown,
];

/// The mark of each health, which shows wherever it does, so that nothing
/// depends on colour alone.
pub fn symbol(health: Health) -> &'static str {
    match health {
        Health::Unknown => "?",
        Health::Healthy => "●",
        Health::Degraded => "▲",
        Health::Unmeasured => "◌",
        Health::Down => "✖",
        Health::Paused => "⏸",
    }
}

pub fn label(health: Health) -> String {
    format!("{} {}", symbol(health), crate::health_name(health))
}

/// How many streams are in each health that has any, in [`HEALTH_ORDER`].
pub fn counts(streams: &[StreamState]) -> Vec<(Health, usize)> {
    let count = |health| streams.iter().filter(|s| s.health == health).count();
    HEALTH_ORDER
        .into_iter()
        .map(|health| (health, count(health)))
        .filter(|&(_, count)| count > 0)
        .collect()
}

/// Stands in for the Summary panel when the terminal has no room for it:
/// how many streams are in each health, and at the right the sum of their
/// current bitrates and the time. When the counts need the room, the sum
/// goes first, then the time.
pub fn header(
    monitor: &Monitor,
    now: SystemTime,
    zone: &TimeZone,
    theme: Theme,
    width: u16,
) -> Line<'static> {
    let streams = monitor.streams();
    let watching = if streams.is_empty() {
        theme.absent()
    } else {
        Style::new()
    };
    let mut left = vec![
        Span::styled(" maek", theme.strong()),
        Span::styled(format!("   {} streams", streams.len()), watching),
    ];
    for (index, (health, count)) in counts(streams).into_iter().enumerate() {
        left.push(match index {
            0 => Span::raw("   "),
            _ => Span::styled(" · ", theme.dim()),
        });
        left.push(count_span(health, count, theme));
    }
    let mut right: Vec<String> = total_bitrate(streams)
        .map(|(number, unit)| format!("{number} {unit}"))
        .into_iter()
        .chain([time(now, zone)])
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

/// A chart of the stream's observations of `metric` filling `area`, newest
/// at the right edge, scaled from zero to the metric's [`Metric::top`]. A
/// gap is an observation without a measurement, and the smallest
/// measurement still draws the lowest bar, so a zero reads differently from
/// a gap. Every chart of one stream is drawn here, so the Selected stream
/// panel and Detail scale and shade alike however tall each one is.
pub fn plot(
    frame: &mut Frame,
    area: Rect,
    metric: &Metric,
    stream: &StreamState,
    limits: &Thresholds,
    style: Style,
) {
    /// Milliceconds and thousandths of a percent, since a sparkline counts
    /// in whole numbers.
    const UNIT: f64 = 1000.0;
    let values: Vec<Option<f64>> = stream.history().iter().map(|o| metric.of(o)).collect();
    let top = metric.top(limits, values.iter().flatten().copied());
    let top = (top * UNIT).round() as u64;
    let floor = top.div_ceil(u64::from(area.height.max(1)) * 8);
    let newest_first = values.iter().rev();
    let sparkline = Sparkline::default()
        .data(
            newest_first.map(|value| value.map(|value| ((value * UNIT).round() as u64).max(floor))),
        )
        .max(top)
        .direction(RenderDirection::RightToLeft)
        .style(style);
    frame.render_widget(sparkline, area);
}

/// The heights of a one-line chart's cells, lowest first.
pub const BARS: [char; 8] = ['▁', '▂', '▃', '▄', '▅', '▆', '▇', '█'];

/// The cell that draws `value` in a one-line chart scaled from zero to `top`.
pub fn bar(value: f64, top: f64) -> char {
    BARS[((value / top * BARS.len() as f64) as usize).min(BARS.len() - 1)]
}

/// A one-line trend of `values`: a steady line while they stay within one
/// bar level of each other, so a steady value says nothing, and bars from
/// zero to `top` once they move more, so a dip shows. A gap is a missing
/// value in both.
pub fn trend(values: &[Option<f64>], top: f64) -> String {
    let steady = steady(values, top);
    values
        .iter()
        .map(|value| match value {
            None => ' ',
            Some(_) if steady => '─',
            Some(value) => bar(*value, top),
        })
        .collect()
}

/// Whether `values` stay within one bar level of each other in a chart
/// scaled to `top`, which [`trend`] draws as a line.
pub fn steady(values: &[Option<f64>], top: f64) -> bool {
    let measured = values.iter().flatten().copied();
    let low = measured.clone().fold(f64::INFINITY, f64::min);
    let high = measured.fold(f64::NEG_INFINITY, f64::max);
    high - low < top / BARS.len() as f64
}

/// `4 healthy`, in the style of its health.
pub fn count_span(health: Health, count: usize, theme: Theme) -> Span<'static> {
    let text = format!("{count} {}", crate::health_name(health));
    Span::styled(text, theme.health(health))
}

/// The local time `now`, which in a replay is capture time.
pub fn time(now: SystemTime, zone: &TimeZone) -> String {
    clock(now, zone, local_date(now, zone)) + zone_label(zone)
}

/// The sum of the bitrates the streams measure now, if any does, as a
/// number and its unit.
pub fn total_bitrate(streams: &[StreamState]) -> Option<(String, &'static str)> {
    let current = streams.iter().filter_map(|stream| BITRATE.latest(stream));
    let kbps = current.reduce(|sum, kbps| sum + kbps)?;
    Some(if kbps < 1000.0 {
        (format!("{kbps:.0}"), "kbps")
    } else {
        (format!("{:.1}", kbps / 1000.0), "Mbps")
    })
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

/// The keys of `view`, each one a chip before its dim label. Keys that would
/// not fit in `width` are left out whole.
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
        let gap = if index == 0 { "" } else { "  " };
        let chip = format!(" {key} ");
        let label = format!(" {label}");
        if line.width() + gap.len() + chip.width() + label.width() >= usize::from(width) {
            break;
        }
        line.push_span(gap);
        line.push_span(Span::styled(chip, theme.chip()));
        line.push_span(Span::styled(label, theme.dim()));
    }
    line
}

/// How the work done out of sight goes: whether history records, why a
/// capture stopped, why bursts may overflow maek's UDP sockets, and how
/// alerts to each webhook fared.
#[derive(Debug, Default)]
pub struct Status {
    pub history: Recording,
    pub capture: Option<String>,
    pub buffer: Option<String>,
    /// One per webhook, none when alerts are not configured.
    pub webhooks: Vec<Delivery>,
}

/// Whether history records the health changes.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub enum Recording {
    /// Turned off with `--no-history` or `history = false`.
    #[default]
    Off,
    On,
    /// On, but recording nothing, for this reason.
    Stopped(String),
}

impl Recording {
    pub fn of(history: &HistoryWriter) -> Self {
        match (history.enabled(), history.error()) {
            (false, _) => Self::Off,
            (true, None) => Self::On,
            (true, Some(error)) => Self::Stopped(error.to_owned()),
        }
    }
}

/// One line per trouble: history that stopped, a capture that stopped, a
/// receive buffer smaller than maek asks for, then each webhook whose newest
/// alert failed. None when all is well.
pub fn notices(status: &Status, theme: Theme) -> Vec<Line<'static>> {
    let history = match &status.history {
        Recording::Stopped(error) => Some(error),
        Recording::Off | Recording::On => None,
    };
    let alerts = status.webhooks.iter().filter_map(|delivery| {
        let reason = delivery.last_error.as_ref()?;
        Some(format!(
            "alert to {} failed: {reason} ({} failed)",
            delivery.origin, delivery.failed
        ))
    });
    history
        .into_iter()
        .chain(&status.capture)
        .chain(&status.buffer)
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

/// What the TUI writes where maek measured nothing.
pub const MISSING: &str = "—";

/// `text` in `style`, or a dim [`MISSING`] where maek has nothing to show.
/// Every figure on screen goes through here, so that absence never wears a
/// health's colour and colour on a figure always means a measurement.
pub fn figure(text: Option<String>, style: Style, theme: Theme) -> Span<'static> {
    match text {
        Some(text) => Span::styled(text, style),
        None => Span::styled(MISSING, theme.absent()),
    }
}

/// How long a stream has held its health, `12s`, `3m`, `2h05m` or `4d03h`,
/// or `None` before its first observation.
pub fn held(since: Option<SystemTime>, now: SystemTime) -> Option<String> {
    let since = since?;
    Some(crate::short_duration(
        now.duration_since(since).unwrap_or_default(),
    ))
}

/// How long a stream has held its health: `12s`, `3m`, `2h05m`, `4d03h`.
pub fn health_duration(since: Option<SystemTime>, now: SystemTime) -> String {
    held(since, now).unwrap_or_else(|| MISSING.to_owned())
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

    /// `value` with the metric's unit.
    pub fn show(&self, value: f64) -> String {
        format!("{value:.*}{}", self.decimals, self.unit)
    }

    /// `value` with the metric's unit, or [`MISSING`] where there is none.
    pub fn text(&self, value: Option<f64>) -> String {
        value.map_or_else(|| MISSING.to_owned(), |value| self.show(value))
    }

    /// `value` as the TUI draws it, by the rule in [`figure`].
    pub fn figure(&self, value: Option<f64>, style: Style, theme: Theme) -> Span<'static> {
        figure(value.map(|value| self.show(value)), style, theme)
    }
}
