//! The events view: the health change log, newest first.

use std::time::SystemTime;

use jiff::Timestamp;
use jiff::civil::Date;
use jiff::tz::TimeZone;
use maek_core::monitor::Monitor;
use ratatui::Frame;
use ratatui::layout::{Constraint, Rect};
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::Line;
use ratatui::widgets::{Cell, Row, Table};

use super::chrome;

/// Shows the log from `scroll` rows below its newest change. Times are local
/// to `zone`, or UTC with a label when the system zone is unknown.
pub fn render(
    frame: &mut Frame,
    area: Rect,
    monitor: &Monitor,
    scroll: usize,
    now: SystemTime,
    zone: &TimeZone,
) {
    let dim = Style::new().fg(Color::DarkGray);
    let log = monitor.transitions();
    if log.is_empty() {
        frame.render_widget(Line::styled(" no health changes yet", dim), area);
        return;
    }
    let today = local_date(now, zone);
    let visible = log
        .iter()
        .rev()
        .skip(scroll)
        .take(usize::from(area.height.saturating_sub(1)));
    let rows: Vec<(String, Row)> = visible
        .map(|change| {
            let name = monitor
                .streams()
                .iter()
                .find(|stream| stream.spec.id == change.stream)
                .map_or(change.stream.as_str(), |stream| &stream.spec.name);
            let time = clock(change.at, zone, today);
            let row = Row::new([
                Cell::new(time.clone()),
                Cell::new(name.to_owned()),
                Cell::new(format!(
                    "{} -> {}",
                    crate::health_name(change.from),
                    crate::health_name(change.to)
                ))
                .style(Style::new().fg(chrome::color(change.to))),
                Cell::new(crate::cause(change.cause)).style(dim),
            ]);
            (time, row)
        })
        .collect();

    let time_header = if zone.is_unknown() {
        "TIME (UTC)"
    } else {
        "TIME"
    };
    let time_width = rows
        .iter()
        .map(|(time, _)| time.len())
        .chain([time_header.len()])
        .max()
        .unwrap_or_default();
    let header = Row::new([time_header, "STREAM", "CHANGE", "CAUSE"])
        .style(Style::new().add_modifier(Modifier::BOLD | Modifier::UNDERLINED));
    let widths = [
        Constraint::Length(time_width as u16),
        Constraint::Length(18),
        Constraint::Length(22),
        Constraint::Min(10),
    ];
    let table = Table::new(rows.into_iter().map(|(_, row)| row), widths)
        .header(header)
        .column_spacing(2);
    frame.render_widget(table, area);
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
