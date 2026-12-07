//! Terminal front end. Reads the monitor and renders it; holds no monitoring
//! logic of its own.

mod chrome;
mod detail;
mod events;
mod history;
mod panels;
mod prompt;
mod streams;
mod summary;
mod table;
#[cfg(test)]
mod tests;
mod theme;

use std::ops::ControlFlow;
use std::time::SystemTime;

use anyhow::Result;
use jiff::tz::TimeZone;
use maek_core::health::Health;
use maek_core::model::{Observation, StreamId};
use maek_core::monitor::Monitor;
use ratatui::crossterm::event::{self, Event, KeyCode, KeyEvent, KeyEventKind, KeyModifiers};
use ratatui::layout::Rect;
use ratatui::text::Text;
use ratatui::{DefaultTerminal, Frame};

use crate::POLL_PERIOD;
use crate::api::Requests;
use crate::history::HistoryWriter;
use crate::notify::{Alerts, Delivery};
use crate::source::{self, Source};
pub use chrome::health_duration;
use chrome::{Recording, Status};
use history::Past;
use panels::{Body, Note, Top};
use prompt::Prompt;
use streams::SortKey;
use theme::Theme;

/// Runs the TUI until the user quits, then says why history or a capture
/// stopped, if either did, and which alerts it could not deliver before it
/// quit. A replay that reaches the end of its file stays on screen. A
/// non-empty `NO_COLOR` draws it without colour.
pub fn run(
    monitor: &mut Monitor,
    mut source: Source,
    requests: &Requests,
    mut history: HistoryWriter,
    mut alerts: Alerts,
) -> Result<()> {
    let theme = Theme::new(std::env::var_os("NO_COLOR").is_none_or(|value| value.is_empty()));
    let mut terminal = ratatui::init();
    let result = event_loop(
        &mut terminal,
        monitor,
        &mut source,
        requests,
        &mut history,
        &mut alerts,
        theme,
    );
    ratatui::restore();
    let now = source.now();
    history.close(monitor, now);
    for error in [history.error(), source.failure()].into_iter().flatten() {
        eprintln!("{error}");
    }
    for failure in alerts.close(monitor, now) {
        eprintln!("{failure}");
    }
    result
}

fn event_loop(
    terminal: &mut DefaultTerminal,
    monitor: &mut Monitor,
    source: &mut Source,
    requests: &Requests,
    history: &mut HistoryWriter,
    alerts: &mut Alerts,
    theme: Theme,
) -> Result<()> {
    let zone = TimeZone::system();
    let mut ui = Ui::default();
    loop {
        let observed = source::take(monitor, source);
        let now = source.now();
        serve(
            requests,
            monitor,
            &mut ui,
            source,
            history,
            alerts.deliveries(),
            now,
        );
        for (id, observation, at) in observed {
            observe(monitor, &mut ui, &id, observation, at);
        }
        history.feed(monitor, now);
        alerts.update(monitor, now);
        ui.status = Status {
            history: Recording::of(history),
            capture: source.failure().map(str::to_owned),
            buffer: source.receive_buffer().and_then(crate::buffer_warning),
            webhooks: alerts.deliveries().to_vec(),
        };
        ui.past.tick(ui.view == View::History, history, now);
        terminal.draw(|frame| draw(frame, monitor, &ui, now, &zone, theme))?;

        if !event::poll(POLL_PERIOD)? {
            continue;
        }
        let Event::Key(key) = event::read()? else {
            continue;
        };
        if key.kind == KeyEventKind::Press && ui.handle(key, monitor, source, now).is_break() {
            return Ok(());
        }
    }
}

/// Records one observation, keeping a scrolled events view on the rows it
/// shows when a new change lands at the top.
fn observe(
    monitor: &mut Monitor,
    ui: &mut Ui,
    id: &StreamId,
    observation: Observation,
    at: SystemTime,
) {
    let changed = monitor
        .record(id, observation, at)
        .is_some_and(|(_, change)| change.is_some());
    if changed && ui.events_scroll > 0 {
        ui.events_scroll = (ui.events_scroll + 1).min(monitor.transitions().len() - 1);
    }
}

/// Answers the API's requests, keeping the selection on its stream and a
/// scrolled events view on the rows it shows.
fn serve(
    requests: &Requests,
    monitor: &mut Monitor,
    ui: &mut Ui,
    source: &mut Source,
    history: &HistoryWriter,
    deliveries: &[Delivery],
    at: SystemTime,
) {
    let anchor = ui.anchor(monitor);
    let changes = requests
        .answer(monitor, source, history, deliveries, at)
        .len();
    if let Some(anchor) = anchor {
        ui.restore(monitor, anchor);
    }
    if changes > 0 && ui.events_scroll > 0 {
        ui.events_scroll = (ui.events_scroll + changes).min(monitor.transitions().len() - 1);
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
enum View {
    #[default]
    Streams,
    Detail,
    Events,
    History,
}

/// In tab order. A view's number key is its position here, plus one.
const VIEWS: [View; 4] = [View::Streams, View::Detail, View::Events, View::History];

impl View {
    fn title(self) -> &'static str {
        match self {
            Self::Streams => "streams",
            Self::Detail => "detail",
            Self::Events => "events",
            Self::History => "history",
        }
    }
}

#[derive(Debug, Default)]
struct Ui {
    view: View,
    /// Index into [`Monitor::streams`], so the selection stays on its stream
    /// when the sort order changes.
    selected: usize,
    sort: SortKey,
    /// How many of the newest changes are scrolled off the top of the events
    /// view.
    events_scroll: usize,
    prompt: Option<Prompt>,
    past: Past,
    status: Status,
}

impl Ui {
    fn handle(
        &mut self,
        key: KeyEvent,
        monitor: &mut Monitor,
        source: &mut Source,
        now: SystemTime,
    ) -> ControlFlow<()> {
        if key.code == KeyCode::Char('c') && key.modifiers.contains(KeyModifiers::CONTROL) {
            return ControlFlow::Break(());
        }
        if let Some(prompt) = self.prompt.take() {
            self.prompt = self.answer(prompt, key, monitor, source, now);
            return ControlFlow::Continue(());
        }
        let selected = monitor.streams().get(self.selected);
        match key.code {
            KeyCode::Char('q') => return ControlFlow::Break(()),
            KeyCode::Esc if self.view == View::Streams => return ControlFlow::Break(()),
            KeyCode::Esc => self.view = View::Streams,
            KeyCode::Char(digit @ '1'..='4') => self.show(VIEWS[digit as usize - '1' as usize]),
            KeyCode::Tab => self.show(cycle(&VIEWS, self.view, 1)),
            KeyCode::BackTab => self.show(cycle(&VIEWS, self.view, VIEWS.len() - 1)),
            KeyCode::Enter if self.view == View::Streams => self.view = View::Detail,
            KeyCode::Char('s') if self.view == View::Streams => self.sort = self.sort.next(),
            KeyCode::Char('a') if self.view == View::Streams => self.prompt = Some(Prompt::add()),
            KeyCode::Char('d') if self.view == View::Streams && selected.is_some() => {
                self.prompt = Some(Prompt::Remove);
            }
            KeyCode::Char('p') if self.view == View::Streams => {
                if let Some(stream) = selected {
                    let id = stream.spec.id.clone();
                    if stream.health == Health::Paused {
                        source::resume_stream(monitor, source, &id, now);
                    } else {
                        source::pause_stream(monitor, source, &id, now);
                    }
                }
            }
            KeyCode::Down | KeyCode::Char('j') => self.step(monitor, true),
            KeyCode::Up | KeyCode::Char('k') => self.step(monitor, false),
            _ => {}
        }
        ControlFlow::Continue(())
    }

    /// What the prompt becomes after `key`, or `None` once it is answered.
    fn answer(
        &mut self,
        prompt: Prompt,
        key: KeyEvent,
        monitor: &mut Monitor,
        source: &mut Source,
        now: SystemTime,
    ) -> Option<Prompt> {
        let typed = !key
            .modifiers
            .intersects(KeyModifiers::CONTROL | KeyModifiers::ALT);
        match (prompt, key.code) {
            (Prompt::Remove, KeyCode::Char('y')) => {
                self.remove(monitor, source);
                None
            }
            (Prompt::Remove, _) | (Prompt::Add { .. }, KeyCode::Esc) => None,
            (Prompt::Add { input, .. }, KeyCode::Enter) if input.trim().is_empty() => None,
            (Prompt::Add { input, .. }, KeyCode::Enter) => {
                let (url, name) = prompt::stream(&input);
                match source::add_stream(monitor, source, url, name, None, None, now) {
                    Ok(_) => {
                        self.selected = monitor.streams().len() - 1;
                        None
                    }
                    Err(error) => Some(Prompt::Add {
                        input,
                        error: Some(format!("{error:#}")),
                    }),
                }
            }
            (Prompt::Add { mut input, .. }, KeyCode::Backspace) => {
                input.pop();
                Some(Prompt::Add { input, error: None })
            }
            (Prompt::Add { mut input, .. }, KeyCode::Char(c)) if typed => {
                input.push(c);
                Some(Prompt::Add { input, error: None })
            }
            (prompt, _) => Some(prompt),
        }
    }

    /// Removes the selected stream and selects the one listed in its place.
    fn remove(&mut self, monitor: &mut Monitor, source: &mut Source) {
        let Some(anchor) = self.anchor(monitor) else {
            return;
        };
        source::remove_stream(monitor, source, &anchor.0);
        self.restore(monitor, anchor);
    }

    /// The selected stream, and its row in the listed order.
    fn anchor(&self, monitor: &Monitor) -> Option<(StreamId, usize)> {
        let order = streams::order(monitor.streams(), self.sort);
        let row = order.iter().position(|&index| index == self.selected)?;
        Some((monitor.streams()[self.selected].spec.id.clone(), row))
    }

    /// Selects the anchored stream again. Once it is gone, selects the one
    /// listed in its place and drops a question about removing it.
    fn restore(&mut self, monitor: &Monitor, (id, row): (StreamId, usize)) {
        if let Some(index) = monitor.streams().iter().position(|s| s.spec.id == id) {
            self.selected = index;
            return;
        }
        if self.prompt == Some(Prompt::Remove) {
            self.prompt = None;
        }
        let order = streams::order(monitor.streams(), self.sort);
        self.selected = order.get(row).or(order.last()).copied().unwrap_or(0);
    }

    /// Selecting the events view shows the newest change first, and
    /// selecting the history view reads the history again.
    fn show(&mut self, view: View) {
        match view {
            View::Events => self.events_scroll = 0,
            View::History => self.past.refresh(),
            View::Streams | View::Detail => {}
        }
        self.view = view;
    }

    fn step(&mut self, monitor: &Monitor, down: bool) {
        if self.view == View::Events {
            let oldest = monitor.transitions().len().saturating_sub(1);
            self.events_scroll = if down {
                (self.events_scroll + 1).min(oldest)
            } else {
                self.events_scroll.saturating_sub(1)
            };
            return;
        }
        let order = streams::order(monitor.streams(), self.sort);
        let Some(row) = order.iter().position(|&index| index == self.selected) else {
            return;
        };
        let row = if down {
            (row + 1).min(order.len() - 1)
        } else {
            row.saturating_sub(1)
        };
        self.selected = order[row];
    }
}

/// The item `by` places after `current` in `all`, wrapping around.
fn cycle<T: Copy + PartialEq>(all: &[T], current: T, by: usize) -> T {
    let at = all.iter().position(|&item| item == current).unwrap_or(0);
    all[(at + by) % all.len()]
}

/// Every view draws in the Views panel, under the Summary panel or the
/// header that stands in for it, and over the notices and the help line.
fn draw(
    frame: &mut Frame,
    monitor: &Monitor,
    ui: &Ui,
    now: SystemTime,
    zone: &TimeZone,
    theme: Theme,
) {
    let width = frame.area().width;
    let notices = chrome::notices(&ui.status, theme);
    let selected = monitor.streams().get(ui.selected);
    let charts = selected
        .filter(|_| ui.view == View::Streams)
        .map(streams::charts);
    let areas = panels::areas(
        frame.area(),
        monitor.streams().len(),
        notices.len() as u16,
        charts,
        &body(ui, monitor),
    );
    match areas.top {
        Top::Summary(area) => {
            let (title, note) = summary::title(now, zone, theme);
            let inside = panels::panel(frame, area, title, note, theme);
            summary::render(frame, inside, monitor, &ui.status, theme);
        }
        Top::Header(area) => {
            let header = chrome::header(monitor, now, zone, theme, width);
            frame.render_widget(header, area);
        }
    }
    frame.render_widget(Text::from(notices), areas.notices);

    let note =
        views_note(ui, monitor, now, zone).map_or_else(Vec::new, |note| chrome::note(note, theme));
    let tabs = chrome::tabs(ui.view, theme);
    let inside = panels::panel(frame, areas.views, tabs, Note::Aside(note), theme);
    // A cell of space keeps the selection bar off the border.
    let body = Rect {
        x: inside.x + 1,
        width: inside.width.saturating_sub(1),
        ..inside
    };
    match ui.view {
        View::Streams => {
            streams::render(frame, body, monitor, ui.selected, ui.sort, now, theme);
            if let (Some(area), Some(stream)) = (areas.selected, selected) {
                let (title, note) = streams::selected_title(stream, now, theme);
                let inside = panels::panel(frame, area, title, note, theme);
                streams::render_selected(frame, inside, stream, monitor.thresholds(), theme);
            }
        }
        View::Detail => {
            if let Some(stream) = selected {
                detail::render(frame, body, stream, now, monitor.thresholds(), theme);
            }
        }
        View::Events => events::render(frame, body, monitor, ui.events_scroll, now, zone, theme),
        View::History => history::render(frame, body, monitor, ui, now, zone, theme),
    }
    match &ui.prompt {
        Some(asking) => prompt::render(frame, areas.help, asking, selected, theme),
        None => frame.render_widget(chrome::help(ui.view, theme, width), areas.help),
    }
}

/// What the current view fills the Views panel with, which decides how tall
/// that panel is: a line of column titles and a row each for the streams it
/// lists or the changes it logs, or charts, which grow.
fn body(ui: &Ui, monitor: &Monitor) -> Body {
    match ui.view {
        View::Streams => Body::table(monitor.streams().len()),
        View::Detail => Body::Grows,
        View::Events => Body::table(monitor.transitions().len().saturating_sub(ui.events_scroll)),
        View::History => ui.past.body(monitor.streams().len()),
    }
}

/// What the Views panel's border says about the view in it: the Streams
/// order, how far Events is scrolled, or which columns History left out and
/// the time its numbers reach.
fn views_note(ui: &Ui, monitor: &Monitor, now: SystemTime, zone: &TimeZone) -> Option<String> {
    match ui.view {
        View::Streams => Some(format!("by {}", ui.sort.label())),
        View::Detail => None,
        View::Events => {
            let changes = if ui.events_scroll == 1 {
                "change"
            } else {
                "changes"
            };
            (ui.events_scroll > 0).then(|| format!("{} newer {changes} above", ui.events_scroll))
        }
        View::History => history::note(monitor, ui, now, zone),
    }
}
