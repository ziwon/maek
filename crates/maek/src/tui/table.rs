//! Tables behind a gutter whose first cell marks the selected row with a bar.
//! Columns that do not fit go whole, never cut mid-word.

use ratatui::Frame;
use ratatui::buffer::Buffer;
use ratatui::layout::Rect;
use ratatui::text::Span;
use unicode_width::UnicodeWidthStr;

use super::chrome::fit;
use super::theme::Theme;

/// The selection bar and the two cells after it.
const GUTTER: u16 = 3;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Align {
    Left,
    Right,
}

#[derive(Debug, Clone)]
pub struct Column {
    title: String,
    width: u16,
    align: Align,
    gap: u16,
    drop: Option<u8>,
    fill: bool,
}

impl Column {
    /// Text from the column's left edge, cut with `…` where it is wider.
    pub fn left(title: impl Into<String>, width: u16) -> Self {
        Self::new(title.into(), width, Align::Left)
    }

    /// Numbers, which end at the column's right edge and are never cut.
    pub fn right(title: impl Into<String>, width: u16) -> Self {
        Self::new(title.into(), width, Align::Right)
    }

    fn new(title: String, width: u16, align: Align) -> Self {
        Self {
            title,
            width,
            align,
            gap: 2,
            drop: None,
            fill: false,
        }
    }

    /// Blank cells before the column, which separate column groups.
    pub fn gap(self, gap: u16) -> Self {
        Self { gap, ..self }
    }

    /// When the table is too wide, columns go in ascending rank, those of
    /// one rank together. A column without a rank always stays.
    pub fn drop(self, rank: u8) -> Self {
        Self {
            drop: Some(rank),
            ..self
        }
    }

    /// Takes the width left over, if it gets at least its own.
    pub fn fill(self) -> Self {
        Self { fill: true, ..self }
    }
}

/// The width of a column of stream `names`: the longest of them, but no
/// less than its `title` and no more than 24 cells, past which names end in
/// `…`.
pub fn name_width<'a>(title: &str, names: impl Iterator<Item = &'a str>) -> u16 {
    let longest = names.map(UnicodeWidthStr::width).max().unwrap_or(0);
    longest.clamp(title.width(), 24) as u16
}

/// The left edge and width of each column that fits in `width`, or `None`
/// for one that went.
fn layout(columns: &[Column], width: u16) -> Vec<Option<(u16, u16)>> {
    let needed = |shown: &[bool]| -> u16 {
        let mut shown = columns.iter().zip(shown).filter(|(_, shown)| **shown);
        let first = shown.next().map_or(0, |(column, _)| column.width);
        first
            + shown
                .map(|(column, _)| column.gap + column.width)
                .sum::<u16>()
    };
    let mut shown = vec![true; columns.len()];
    let mut ranks: Vec<u8> = columns.iter().filter_map(|column| column.drop).collect();
    ranks.sort_unstable();
    ranks.dedup();
    for rank in ranks {
        if needed(&shown) <= width {
            break;
        }
        for (column, shown) in columns.iter().zip(&mut shown) {
            *shown &= column.drop != Some(rank);
        }
    }
    let spare = width.saturating_sub(needed(&shown));
    let mut x = 0;
    let mut placed = Vec::with_capacity(columns.len());
    for (column, shown) in columns.iter().zip(shown) {
        if !shown {
            placed.push(None);
            continue;
        }
        if placed.iter().any(Option::is_some) {
            x += column.gap;
        }
        let width = column.width + if column.fill { spare } else { 0 };
        placed.push(Some((x, width)));
        x += width;
    }
    placed
}

/// Draws the column titles over `rows`, which hold one span per column, and
/// scrolls so that the `selected` row shows. That row gets the bar, a bold
/// first cell, and a raised ground under each of its cells. The table keeps
/// a cell of margin at the right.
pub fn render(
    frame: &mut Frame,
    area: Rect,
    columns: &[Column],
    rows: &[Vec<Span<'_>>],
    selected: Option<usize>,
    theme: Theme,
) {
    if area.height == 0 {
        return;
    }
    let placed = layout(columns, area.width.saturating_sub(GUTTER + 1));
    let buffer = frame.buffer_mut();
    let titles: Vec<Span> = columns
        .iter()
        .map(|column| Span::styled(column.title.as_str(), theme.dim()))
        .collect();
    put(buffer, area, area.y, columns, &placed, &titles);

    let visible = usize::from(area.height - 1);
    let first = selected.map_or(0, |row| (row + 1).saturating_sub(visible));
    for (y, (index, row)) in (area.y + 1..).zip(rows.iter().enumerate().skip(first)) {
        if y >= area.bottom() {
            break;
        }
        if selected != Some(index) {
            put(buffer, area, y, columns, &placed, row);
            continue;
        }
        buffer.set_span(area.x, y, &Span::styled("▌", theme.accent()), 1);
        raise(buffer, area, y, &placed, theme);
        let mut row = row.clone();
        if let Some(first) = row.first_mut() {
            first.style = theme.selected(first.style);
        }
        put(buffer, area, y, columns, &placed, &row);
    }
}

/// Lifts each cell of the selected row onto its own ground and leaves the
/// gutters between them on the panel's, so that the row reads as the values
/// it holds. The cells are painted before their text, which keeps its own
/// colour over the ground.
fn raise(buffer: &mut Buffer, area: Rect, y: u16, placed: &[Option<(u16, u16)>], theme: Theme) {
    for (x, width) in placed.iter().flatten().copied() {
        let cell = Rect::new(area.x + GUTTER + x, y, width, 1);
        buffer.set_style(cell.intersection(area), theme.ground());
    }
}

fn put(
    buffer: &mut Buffer,
    area: Rect,
    y: u16,
    columns: &[Column],
    placed: &[Option<(u16, u16)>],
    cells: &[Span<'_>],
) {
    for ((column, place), cell) in columns.iter().zip(placed).zip(cells) {
        let Some((x, width)) = *place else {
            continue;
        };
        let x = area.x + GUTTER + x;
        let (x, text) = match column.align {
            Align::Left => (x, fit(&cell.content, usize::from(width))),
            Align::Right => {
                let leftmost = x.saturating_sub(column.gap.saturating_sub(1));
                let start = (x + width).saturating_sub(cell.width() as u16);
                (start.max(leftmost), cell.content.to_string())
            }
        };
        if x < area.right() {
            buffer.set_stringn(x, y, text, usize::from(area.right() - x), cell.style);
        }
    }
}
