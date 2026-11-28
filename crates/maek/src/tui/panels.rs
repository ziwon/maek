//! The frame around the views. Which panels a frame gets is decided here,
//! once per frame, from the terminal's height and the number of streams
//! alone, so that nothing a view lists, and no notice, makes a panel come
//! or go. Each view draws into the area it is given.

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
const HEADER: u16 = 1;
const STRIP: u16 = 4;
const HELP: u16 = 1;

pub struct Areas {
    pub header: Rect,
    /// The Views panel, border included.
    pub views: Rect,
    /// The strip about the selected stream, when it has room.
    pub strip: Option<Rect>,
    pub notices: Rect,
    pub help: Rect,
}

/// The frame for `streams` streams. Room beyond the Views panel's rows goes
/// to the strip, which the Streams view shows when `strip` asks for it; any
/// other view's panel takes its room. `notices` lines of trouble sit above
/// the help line and take their room from the Views panel.
pub fn areas(area: Rect, streams: usize, notices: u16, strip: bool) -> Areas {
    let rows = streams.min(KEEP) as u16;
    let views_keep = HEADER + VIEWS + rows + HELP;
    let strip = strip && area.height >= views_keep + STRIP;

    let mut rest = area;
    let help = take_bottom(&mut rest, HELP);
    let notices = take_bottom(&mut rest, notices);
    let strip = strip.then(|| take_bottom(&mut rest, STRIP));
    let header = take_top(&mut rest, HEADER);
    Areas {
        header,
        views: rest,
        strip,
        notices,
        help,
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

/// Draws a rounded border, dim, with `title` at the left of its top edge and
/// `note` at the right, each between spaces, and returns the area inside.
/// The note is context: it is left out when the title would not fit whole
/// beside it, and the title is cut with `…` when it alone is too long.
pub fn panel(
    frame: &mut Frame,
    area: Rect,
    title: Vec<Span<'static>>,
    note: Vec<Span<'static>>,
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
    let (title_width, note_width) = (width(&title), width(&note));
    let note = (note_width > 0 && title_width + note_width + 5 <= room).then_some(note);
    if title_width > 0 && room >= 3 {
        let title = fit_spans(title, room - 2);
        edge(frame, area.x + 2, area.y, title, theme);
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
