//! The frame around the views. Which panels a frame gets is decided here,
//! once per frame, from the terminal's height and the number of streams
//! alone, so that nothing a view lists, and no notice, makes a panel come
//! or go. Each view draws into the area it is given.
//!
//! How tall each panel is follows what it holds. A panel of rows takes the
//! rows it has and no more, because blank lines inside a border read as
//! data that failed to arrive. What it leaves goes to the Selected stream
//! panel, whose charts say more the taller they are, and where there is no
//! such panel it stays empty.

use ratatui::Frame;
use ratatui::layout::Rect;
use ratatui::style::Style;
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, BorderType};

use super::chrome::fit_spans;
use super::theme::Theme;

/// The Views panel keeps a row for every stream, or this many, before any
/// other panel gets room.
const KEEP: usize = 10;
/// The Views panel's two borders and its line of column titles.
const VIEWS: u16 = 3;
/// The one-line header that stands in for the Summary panel.
const HEADER: u16 = 1;
/// The Summary panel's two borders and its two lines.
const SUMMARY: u16 = 4;
/// The Selected stream panel's two borders, its values and its charts.
const SELECTED: u16 = 4;
const HELP: u16 = 1;

/// What the view in the Views panel does with height: a list fills one line
/// per row and leaves the rest, while charts grow into whatever they get.
pub enum Body {
    Rows(u16),
    Grows,
}

impl Body {
    /// A table of `rows` rows, which fills them and its line of column
    /// titles.
    pub fn table(rows: usize) -> Self {
        Self::Rows(u16::try_from(rows.saturating_add(1)).unwrap_or(u16::MAX))
    }

    /// The height of the Views panel for this body within `room`: its two
    /// borders and the lines the view fills, but never less than one line
    /// and never more than the room there is.
    fn height(&self, room: u16) -> u16 {
        match *self {
            Self::Rows(rows) => rows.saturating_add(2).max(VIEWS).min(room),
            Self::Grows => room,
        }
    }
}

/// What the Selected stream panel has to draw: charts that grow into any
/// room they are given, or nothing at all, for a stream that has measured
/// nothing yet, which keeps the panel at its smallest rather than putting a
/// border around empty rows.
pub enum Charts {
    Grow,
    Empty,
}

/// What the frame holds above the Views panel.
pub enum Top {
    Summary(Rect),
    /// The one-line header, when the Summary panel has no room.
    Header(Rect),
}

pub struct Areas {
    pub top: Top,
    /// The Views panel, border included.
    pub views: Rect,
    /// The Selected stream panel, border included, when it has room.
    pub selected: Option<Rect>,
    pub notices: Rect,
    pub help: Rect,
}

/// The frame for `streams` streams. The Views panel keeps room for their
/// rows. Room beyond that goes first to the Selected stream panel, which
/// the Streams view shows when `selected` asks for it and any other view's
/// panel takes, and then to the Summary panel in place of the header.
/// `notices` lines of trouble sit above the help line and take their room
/// from the Views panel. The Views panel then takes what its `body` fills,
/// and the Selected stream panel grows into what is left.
pub fn areas(
    area: Rect,
    streams: usize,
    notices: u16,
    selected: Option<Charts>,
    body: &Body,
) -> Areas {
    let rows = streams.min(KEEP) as u16;
    let views_keep = HEADER + VIEWS + rows + HELP;
    let selected_room = area.height >= views_keep + SELECTED;
    let summary_room = area.height >= views_keep + SELECTED + SUMMARY - HEADER;

    let mut rest = area;
    let help = take_bottom(&mut rest, HELP);
    let notices = take_bottom(&mut rest, notices);
    let selected = selected
        .filter(|_| selected_room)
        .map(|charts| (charts, take_bottom(&mut rest, SELECTED)));
    let top = if summary_room {
        Top::Summary(take_top(&mut rest, SUMMARY))
    } else {
        Top::Header(take_top(&mut rest, HEADER))
    };
    let fills = body.height(rest.height);
    let views = take_top(&mut rest, fills);
    let spare = rest.height;
    Areas {
        top,
        views,
        selected: selected.map(|(charts, area)| match charts {
            Charts::Grow => grow_up(area, spare),
            // With nothing to chart the panel keeps its smallest shape and
            // follows the Views panel, so the room left over falls at the
            // bottom of the screen instead of between the two.
            Charts::Empty => Rect {
                y: views.bottom(),
                ..area
            },
        }),
        notices,
        help,
    }
}

/// `area` with the `rows` above it, which are the rows the Views panel left.
fn grow_up(area: Rect, rows: u16) -> Rect {
    Rect {
        y: area.y - rows,
        height: area.height + rows,
        ..area
    }
}

fn take_top(rest: &mut Rect, height: u16) -> Rect {
    let height = height.min(rest.height);
    let taken = Rect { height, ..*rest };
    rest.y += height;
    rest.height -= height;
    taken
}

fn take_bottom(rest: &mut Rect, height: u16) -> Rect {
    let height = height.min(rest.height);
    rest.height -= height;
    Rect {
        y: rest.bottom(),
        height,
        ..*rest
    }
}

/// What a panel says at the right of its top border, and which of it and
/// the title gives way when the border is too short for both.
pub enum Note {
    /// Context, left out unless the title fits whole beside it.
    Aside(Vec<Span<'static>>),
    /// A state that stays whole, the title cut to make room for it.
    Status(Vec<Span<'static>>),
}

/// Draws a rounded border, dim, with `title` at the left of its top edge and
/// `note` at the right, each between spaces, and returns the area inside. A
/// title too long for the border is cut with `…`.
pub fn panel(
    frame: &mut Frame,
    area: Rect,
    title: Vec<Span<'static>>,
    note: Note,
    theme: Theme,
) -> Rect {
    let block = Block::bordered()
        .border_type(BorderType::Rounded)
        .border_style(theme.dim());
    let inner = block.inner(area);
    frame.render_widget(block, area);

    // The top edge keeps `╭─` and `─╮`, and a `─` between title and note.
    let room = usize::from(area.width.saturating_sub(4));
    let width = |spans: &[Span]| spans.iter().map(Span::width).sum::<usize>();
    let (note, stays) = match note {
        Note::Aside(note) => (note, false),
        Note::Status(note) => (note, true),
    };
    let (title_width, note_width) = (width(&title), width(&note));
    let beside = |title_width: usize| note_width > 0 && title_width + note_width + 5 <= room;
    let note = (beside(title_width) || stays && beside(1)).then_some(note);
    let title_room = match note {
        Some(_) => room - note_width - 5,
        None => room.saturating_sub(2),
    };
    if title_width > 0 && title_room > 0 {
        edge(
            frame,
            area.x + 2,
            area.y,
            fit_spans(title, title_room),
            theme,
        );
    }
    if let Some(note) = note {
        let x = area.right() - 2 - (note_width as u16 + 2);
        edge(frame, x, area.y, Line::from(note), theme);
    }
    inner
}

/// Writes `text` between spaces over the border from `x`, in its own styles
/// rather than over the border's.
fn edge(frame: &mut Frame, x: u16, y: u16, text: Line<'static>, theme: Theme) {
    let mut line = text;
    line.spans.insert(0, Span::styled(" ", theme.dim()));
    line.push_span(Span::styled(" ", theme.dim()));
    let at = Rect::new(x, y, line.width() as u16, 1);
    frame.buffer_mut().set_style(at, Style::reset());
    frame.render_widget(line, at);
}
