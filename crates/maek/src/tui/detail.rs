//! The detail view: one stream's state, and charts of its recent
//! observations.

use std::time::SystemTime;

use maek_core::health::Thresholds;
use maek_core::monitor::StreamState;
use maek_proto::url::{Scheme, StreamUrl};
use ratatui::Frame;
use ratatui::layout::{Constraint, Layout, Margin, Rect};
use ratatui::style::Style;
use ratatui::text::{Line, Span, Text};
use ratatui::widgets::{RenderDirection, Sparkline};

use super::chrome::{self, BITRATE, FPS, JITTER, LOSS, Metric, UNVERIFIED};
use super::theme::Theme;

/// The stream's status in the style of its health, so a healthy stream's
/// view stays as quiet as its row.
pub fn render(
    frame: &mut Frame,
    area: Rect,
    stream: &StreamState,
    now: SystemTime,
    limits: &Thresholds,
    theme: Theme,
) {
    let [title, status, _, charts] = Layout::vertical([
        Constraint::Length(1),
        Constraint::Length(1),
        Constraint::Length(1),
        Constraint::Min(0),
    ])
    .areas(area);
    let health = theme.health(stream.health);

    let mut title_line = vec![Span::styled(
        format!(" {}", stream.spec.name),
        theme.strong(),
    )];
    if stream.spec.name != stream.spec.id.as_str() {
        title_line.push(Span::styled(format!("   {}", stream.spec.id), theme.dim()));
    }
    let window = format!("last {} observations ", stream.history().len());
    let room = usize::from(area.width).saturating_sub(window.len() + 2);
    frame.render_widget(chrome::fit_spans(title_line, room), title);
    let window = Span::styled(window, theme.dim());
    frame.render_widget(Line::from(window).right_aligned(), title);

    let held = chrome::health_duration(stream.since, now);
    let mut status_line = vec![Span::styled(
        format!(" {}   for {held}", chrome::label(stream.health)),
        health,
    )];
    if let Some(reason) = chrome::reason(stream) {
        status_line.push(Span::styled(format!("   {reason}"), health));
    }
    if !stream.spec.tls_verify {
        status_line.push(Span::styled(format!("   {UNVERIFIED}"), theme.warning()));
    }
    frame.render_widget(Line::from(status_line), status);

    let [bitrate, loss, jitter, fps] = Layout::vertical([Constraint::Fill(1); 4])
        .spacing(1)
        .areas(charts);
    chart(frame, bitrate, &BITRATE, stream, limits, theme);
    chart(frame, loss, &LOSS, stream, limits, theme);
    chart(frame, jitter, &JITTER, stream, limits, theme);
    let no_fps = stream.history().iter().all(|o| FPS.of(o).is_none());
    if no_fps && is_rtp(stream) {
        let note = Text::from(vec![
            Line::styled(" fps", theme.strong()),
            Line::styled(" no frame rate for rtp://", theme.dim()),
        ]);
        frame.render_widget(note, fps);
    } else {
        chart(frame, fps, &FPS, stream, limits, theme);
    }
}

fn is_rtp(stream: &StreamState) -> bool {
    StreamUrl::parse(stream.spec.id.as_str()).is_ok_and(|url| url.scheme == Scheme::Rtp)
}

/// A heading with the latest value and the window's range, over a sparkline
/// with the newest observation at the right edge, scaled from zero to the
/// metric's [`Metric::top`].
fn chart(
    frame: &mut Frame,
    area: Rect,
    metric: &Metric,
    stream: &StreamState,
    limits: &Thresholds,
    theme: Theme,
) {
    let [heading, plot] = Layout::vertical([Constraint::Length(1), Constraint::Min(0)]).areas(area);
    let values: Vec<Option<f64>> = stream.history().iter().map(|o| metric.of(o)).collect();
    let measured = values.iter().flatten().copied();
    let (min, max) = (measured.clone().reduce(f64::min), measured.reduce(f64::max));
    let latest = metric.latest(stream);
    frame.render_widget(
        Line::from(vec![
            Span::styled(format!(" {:<9}", metric.name), theme.strong()),
            metric.figure(latest, Style::new(), theme),
            Span::styled(
                format!("   min {}   max {}", metric.text(min), metric.text(max)),
                theme.dim(),
            ),
        ]),
        heading,
    );

    const UNIT: f64 = 1000.0;
    let scaled: Vec<Option<u64>> = values
        .iter()
        .rev()
        .map(|value| value.map(|value| (value * UNIT).round() as u64))
        .collect();
    let top = metric.top(limits, values.iter().flatten().copied());
    let top = (top * UNIT).round() as u64;
    // The smallest measurement still draws the lowest bar, so a zero reads
    // differently from a gap.
    let floor = top.div_ceil(u64::from(plot.height.max(1)) * 8);
    let sparkline = Sparkline::default()
        .data(
            scaled
                .iter()
                .map(|value| value.map(|value| value.max(floor))),
        )
        .max(top)
        .direction(RenderDirection::RightToLeft)
        .style(theme.health(stream.health));
    frame.render_widget(sparkline, plot.inner(Margin::new(1, 0)));
}
