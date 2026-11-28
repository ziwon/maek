//! Where each part of a frame goes. Which parts a frame gets is decided here,
//! once per frame, from the room the terminal gives, and each view draws
//! into the area it is given.

use ratatui::layout::{Constraint, Layout, Rect};

/// Lines the strip takes: a blank, a rule, the stream's title and its charts.
const STRIP: u16 = 4;
/// The strip shows only while the table keeps all its rows, or this many.
const STRIP_KEEPS: usize = 10;

pub struct Areas {
    pub header: Rect,
    pub rule: Rect,
    pub tabs: Rect,
    pub views: Rect,
    /// The strip about the selected stream, when it has room.
    pub strip: Option<Rect>,
    pub notices: Rect,
    pub help: Rect,
}

/// The frame for `streams` streams, with `notices` lines of trouble. The
/// strip goes under the table when `strip` asks for it and the table keeps
/// its rows beside it.
pub fn areas(area: Rect, streams: usize, notices: u16, strip: bool) -> Areas {
    let [header, rule, tabs, _, body, _, notices, help] = Layout::vertical([
        Constraint::Length(1),
        Constraint::Length(1),
        Constraint::Length(1),
        Constraint::Length(1),
        Constraint::Min(0),
        Constraint::Length(1),
        Constraint::Length(notices),
        Constraint::Length(1),
    ])
    .areas(area);
    let keeps = streams.min(STRIP_KEEPS) as u16;
    let (views, strip) = if strip && body.height >= STRIP + 1 + keeps {
        let table = (streams as u16).saturating_add(1).min(body.height - STRIP);
        let [views, below] =
            Layout::vertical([Constraint::Length(table), Constraint::Min(0)]).areas(body);
        (
            views,
            Some(Rect {
                height: STRIP,
                ..below
            }),
        )
    } else {
        (body, None)
    };
    Areas {
        header,
        rule,
        tabs,
        views,
        strip,
        notices,
        help,
    }
}
