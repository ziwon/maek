//! The detail view: one stream's state, and charts of its recent
//! observations.

use std::time::SystemTime;

use maek_core::monitor::StreamState;
use maek_proto::url::{Scheme, StreamUrl};
use ratatui::Frame;
use ratatui::layout::{Constraint, Layout, Margin, Rect};
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span, Text};
use ratatui::widgets::{RenderDirection, Sparkline};

use super::chrome::{self, BITRATE, FPS, JITTER, LOSS, Metric, UNVERIFIED};

pub fn render(frame: &mut Frame, area: Rect, stream: &StreamState, now: SystemTime) {
    let [title, status, _, charts] = Layout::vertical([
        Constraint::Length(1),
        Constraint::Length(1),
        Constraint::Length(1),
        Constraint::Min(0),
    ])
    .areas(area);
    let dim = Style::new().fg(Color::DarkGray);
    let health_style = Style::new().fg(chrome::color(stream.health));

    let mut title_line = vec![Span::styled(
        format!(" {}", stream.spec.name),
        Style::new().add_modifier(Modifier::BOLD),
    )];
    if stream.spec.name != stream.spec.id.as_str() {
        title_line.push(Span::styled(format!("   {}", stream.spec.id), dim));
    }
    frame.render_widget(Line::from(title_line), title);
    let window = Span::styled(
        format!("last {} observations ", stream.history().len()),
        dim,
    );
    frame.render_widget(Line::from(window).right_aligned(), title);

    let mut status_line = vec![
        Span::styled(format!(" {}", chrome::label(stream.health)), health_style),
        Span::raw(format!(
            "   for {}",
            chrome::health_duration(stream.since, now)
        )),
    ];
    if let Some(reason) = chrome::reason(stream) {
        status_line.push(Span::styled(format!("   {reason}"), health_style));
    }
    if !stream.spec.tls_verify {
        status_line.push(Span::styled(
            format!("   {UNVERIFIED}"),
            Style::new().fg(Color::Yellow),
        ));
    }
    frame.render_widget(Line::from(status_line), status);

    let [bitrate, loss, jitter, fps] = Layout::vertical([Constraint::Fill(1); 4])
        .spacing(1)
        .areas(charts);
    chart(frame, bitrate, &BITRATE, stream);
    chart(frame, loss, &LOSS, stream);
    chart(frame, jitter, &JITTER, stream);
    let no_fps = stream.history().iter().all(|o| FPS.of(o).is_none());
    if no_fps && is_rtp(stream) {
        let note = Text::from(vec![
            Line::styled(" fps", Style::new().add_modifier(Modifier::BOLD)),
            Line::styled(" no frame rate for rtp://", dim),
        ]);
        frame.render_widget(note, fps);
    } else {
        chart(frame, fps, &FPS, stream);
    }
}

fn is_rtp(stream: &StreamState) -> bool {
    StreamUrl::parse(stream.spec.id.as_str()).is_ok_and(|url| url.scheme == Scheme::Rtp)
}

/// A heading with the latest value and the window's range, over a sparkline
/// with the newest observation at the right edge.
fn chart(frame: &mut Frame, area: Rect, metric: &Metric, stream: &StreamState) {
    let [heading, plot] = Layout::vertical([Constraint::Length(1), Constraint::Min(0)]).areas(area);
    let values: Vec<Option<f64>> = stream.history().iter().map(|o| metric.of(o)).collect();
    let measured = values.iter().flatten().copied();
    let (min, max) = (measured.clone().reduce(f64::min), measured.reduce(f64::max));
    let latest = metric.latest(stream);
    frame.render_widget(
        Line::from(vec![
            Span::styled(
                format!(" {:<9}", metric.name),
                Style::new().add_modifier(Modifier::BOLD),
            ),
            Span::raw(metric.show(latest)),
            Span::styled(
                format!("   min {}   max {}", metric.show(min), metric.show(max)),
                Style::new().fg(Color::DarkGray),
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
    // The scale reaches the window's peak but never less than one unit, so a
    // stream with almost no loss draws low bars, not full ones.
    let peak = scaled.iter().flatten().copied().fold(UNIT as u64, u64::max);
    // The smallest measurement still draws the lowest bar, so a zero reads
    // differently from a gap.
    let floor = peak.div_ceil(u64::from(plot.height.max(1)) * 8);
    let sparkline = Sparkline::default()
        .data(
            scaled
                .iter()
                .map(|value| value.map(|value| value.max(floor))),
        )
        .max(peak)
        .direction(RenderDirection::RightToLeft)
        .style(Style::new().fg(Color::Cyan));
    frame.render_widget(sparkline, plot.inner(Margin::new(1, 0)));
}
