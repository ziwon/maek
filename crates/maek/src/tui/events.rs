//! The events view: the health change log, newest first.

use std::time::SystemTime;

use jiff::tz::TimeZone;
use maek_core::monitor::Monitor;
use ratatui::Frame;
use ratatui::layout::Rect;
use ratatui::text::{Line, Span};

use super::chrome::{clock, local_date};
use super::table::{self, Column};
use super::theme::Theme;

/// Shows the log from `scroll` rows below its newest change. Times are local
/// to `zone`, or UTC with a label when the system zone is unknown. A change
/// to a problem has the problem's colour, and the rest are dim.
pub fn render(
    frame: &mut Frame,
    area: Rect,
    monitor: &Monitor,
    scroll: usize,
    now: SystemTime,
    zone: &TimeZone,
    theme: Theme,
) {
    let log = monitor.transitions();
    if log.is_empty() {
        let empty = Span::styled(" no health changes yet", theme.dim());
        frame.render_widget(Line::from(empty), area);
        return;
    }
    let today = local_date(now, zone);
    let visible = log
        .iter()
        .rev()
        .skip(scroll)
        .take(usize::from(area.height.saturating_sub(1)));
    let rows: Vec<Vec<Span>> = visible
        .map(|change| {
            let name = monitor
                .streams()
                .iter()
                .find(|stream| stream.spec.id == change.stream)
                .map_or(change.stream.as_str(), |stream| &stream.spec.name);
            let health = |health| crate::health_name(health);
            [
                clock(change.at, zone, today),
                name.to_owned(),
                format!("{} -> {}", health(change.from), health(change.to)),
                crate::cause(change.cause),
            ]
            .map(|text| Span::styled(text, theme.health(change.to)))
            .into()
        })
        .collect();

    let time = if zone.is_unknown() {
        "TIME (UTC)"
    } else {
        "TIME"
    };
    let times = rows.iter().map(|row| row[0].width() as u16);
    let names = rows.iter().map(|row| row[1].content.as_ref());
    let columns = [
        Column::left(time, times.chain([time.len() as u16]).max().unwrap_or(0)),
        Column::left("STREAM", table::name_width("STREAM", names)),
        Column::left("CHANGE", 22),
        Column::left("CAUSE", 10).fill(),
    ];
    table::render(frame, area, &columns, &rows, None, theme);
}
