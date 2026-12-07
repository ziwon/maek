use std::time::Duration;

use jiff::tz::{TimeZone, offset};
use maek_core::health::Thresholds;
use maek_core::model::{RtspTransport, Sample, StreamSpec, Unmeasured, Unreachable};
use ratatui::Terminal;
use ratatui::backend::TestBackend;
use ratatui::buffer::Buffer;
use ratatui::style::{Color, Modifier};

use super::*;
use crate::api::{self, Client};
use crate::history::Target;

/// 2026-11-28T04:05:06Z, which is 13:05:06 in [`SEOUL`].
fn noon() -> SystemTime {
    SystemTime::UNIX_EPOCH + Duration::from_secs(1_795_838_706)
}

const SEOUL: TimeZone = TimeZone::fixed(offset(9));

fn defaults(tls_verify: bool) -> crate::Defaults {
    crate::Defaults {
        transport: RtspTransport::Tcp,
        tls_verify,
    }
}

fn sample(bitrate_kbps: f64, loss_pct: f64, fps: Option<f64>) -> Observation {
    Observation::Measured(Sample {
        bitrate_kbps,
        loss_pct,
        jitter_ms: 2.5,
        fps,
        setup_latency_ms: None,
        packets_received: 400,
        packets_lost: 0,
    })
}

fn measured(bitrate_kbps: f64, loss_pct: f64) -> Observation {
    sample(bitrate_kbps, loss_pct, Some(30.0))
}

/// A TUI on a monitor and a simulated source, driven by observations and
/// keys, drawn to a test terminal. Keys are pressed at [`noon`]. History is
/// off unless a test turns it on.
struct Tui {
    monitor: Monitor,
    source: Source,
    ui: Ui,
    zone: TimeZone,
    theme: Theme,
    width: u16,
    height: u16,
    client: Client,
    requests: Requests,
    history: HistoryWriter,
}

impl Tui {
    fn new(streams: &[(&str, &str)]) -> Self {
        Self::with(
            streams
                .iter()
                .map(|(name, url)| StreamSpec::new(*name, *url)),
        )
    }

    fn with(specs: impl IntoIterator<Item = StreamSpec>) -> Self {
        Self::limited(specs, Thresholds::default())
    }

    fn limited(specs: impl IntoIterator<Item = StreamSpec>, limits: Thresholds) -> Self {
        let monitor = Monitor::new(specs, limits);
        let specs: Vec<StreamSpec> = monitor.streams().iter().map(|s| s.spec.clone()).collect();
        let (client, requests) = api::connect();
        Self {
            source: Source::demo(&specs, Duration::ZERO, defaults(true)),
            monitor,
            ui: Ui::default(),
            zone: SEOUL,
            theme: Theme::new(true),
            // The views get 120 cells inside the panel's borders and space.
            width: 123,
            height: 24,
            client,
            requests,
            history: HistoryWriter::start(Target::Off, noon()),
        }
    }

    /// Sends one API request and answers it at [`noon`], as the event loop
    /// does, and returns its status.
    fn api(&mut self, method: &str, url: &str, body: &str) -> u16 {
        let reply = self.client.send(method, url, body);
        serve(
            &self.requests,
            &mut self.monitor,
            &mut self.ui,
            &mut self.source,
            &self.history,
            &[],
            noon(),
        );
        reply.recv().unwrap().status()
    }

    /// Records the monitor's changes in an in-memory history whose session
    /// starts at `start`, as `--demo` does.
    fn record_history(&mut self, start: SystemTime) {
        self.history = HistoryWriter::start(Target::Memory, start);
    }

    /// One pass of the event loop's history work at `at`: it sends the
    /// changes to the history, then takes the History view's answer or asks
    /// for a new one.
    fn history_tick(&mut self, at: SystemTime) {
        self.history.feed(&self.monitor, at);
        let open = self.ui.view == View::History;
        self.ui.past.tick(open, &self.history, at);
    }

    /// Ticks at `at` until the History view shows a new read, and returns
    /// what the view draws.
    fn history_read(&mut self, at: SystemTime) -> Vec<String> {
        let before = self.ui.past.as_of();
        let started = std::time::Instant::now();
        self.history_tick(at);
        while self.ui.past.as_of() == before {
            assert!(started.elapsed() < Duration::from_secs(5), "no read");
            std::thread::sleep(Duration::from_millis(5));
            self.history_tick(at);
        }
        self.view(at)
    }

    /// Records one observation from the source for each stream it simulates,
    /// as the event loop does, and returns the ids it simulates, sorted.
    fn tick(&mut self, at: SystemTime) -> Vec<String> {
        let mut simulated = Vec::new();
        for batch in self.source.drain() {
            for (id, observation) in batch.observations {
                observe(&mut self.monitor, &mut self.ui, &id, observation, at);
                simulated.push(id.to_string());
            }
        }
        simulated.sort();
        simulated
    }

    fn key(&mut self, key: KeyEvent) -> ControlFlow<()> {
        self.ui
            .handle(key, &mut self.monitor, &mut self.source, noon())
    }

    fn cameras() -> Self {
        Self::new(&[
            ("lobby", "rtsp://admin:hunter2@cam-1/live"),
            ("dock", "rtsp://cam-2/live"),
            ("garage", "rtsp://cam-3/live"),
        ])
    }

    fn observe(&mut self, name: &str, observation: Observation, at: SystemTime) {
        let id = self
            .monitor
            .streams()
            .iter()
            .find(|stream| stream.spec.name == name)
            .map(|stream| stream.spec.id.clone())
            .unwrap();
        observe(&mut self.monitor, &mut self.ui, &id, observation, at);
    }

    fn press(&mut self, codes: impl IntoIterator<Item = KeyCode>) -> ControlFlow<()> {
        for code in codes {
            let flow = self.key(KeyEvent::new(code, KeyModifiers::NONE));
            if flow.is_break() {
                return flow;
            }
        }
        ControlFlow::Continue(())
    }

    fn type_keys(&mut self, keys: &str) -> ControlFlow<()> {
        self.press(keys.chars().map(KeyCode::Char))
    }

    fn buffer(&self, now: SystemTime) -> Buffer {
        let mut terminal = Terminal::new(TestBackend::new(self.width, self.height)).unwrap();
        terminal
            .draw(|frame| draw(frame, &self.monitor, &self.ui, now, &self.zone, self.theme))
            .unwrap();
        terminal.backend().buffer().clone()
    }

    fn screen(&self, now: SystemTime) -> Vec<String> {
        lines(&self.buffer(now))
    }

    /// What the current view draws, in the area the Views panel gives it.
    fn view_buffer(&self, now: SystemTime) -> Buffer {
        let buffer = self.buffer(now);
        crop(&buffer, views(&buffer))
    }

    fn view(&self, now: SystemTime) -> Vec<String> {
        lines(&self.view_buffer(now))
    }

    /// The line that counts the streams by health: the Summary panel's
    /// first, or the header that stands in for it.
    fn counts(&self, now: SystemTime) -> String {
        let screen = self.screen(now).into_iter();
        let mut counting =
            screen.filter(|line| line.contains(" streams ") && !line.starts_with('╭'));
        counting.next().expect("no line counts the streams")
    }

    /// The Views panel's top border, which ends with what it notes about
    /// the view.
    fn border(&self, now: SystemTime) -> String {
        let screen = self.screen(now);
        screen[views_border(&screen)].clone()
    }

    /// The rows of the view that start with the selection bar.
    fn selected(&self, now: SystemTime) -> Vec<String> {
        let view = self.view(now).into_iter();
        view.filter(|line| line.starts_with('▌')).collect()
    }
}

fn lines(buffer: &Buffer) -> Vec<String> {
    (0..buffer.area.height)
        .map(|y| {
            (0..buffer.area.width)
                .map(|x| buffer[(x, y)].symbol())
                .collect::<String>()
        })
        .collect()
}

/// The top border of the Views panel, which names the views.
fn views_border(screen: &[String]) -> usize {
    screen
        .iter()
        .position(|line| line.starts_with("╭─ 1 streams "))
        .unwrap_or_else(|| panic!("no Views panel in {screen:#?}"))
}

/// Where the views draw: inside the Views panel, from the cell after the
/// space at its left border.
fn views(buffer: &Buffer) -> Rect {
    let screen = lines(buffer);
    let top = views_border(&screen);
    let inside = screen[top + 1..]
        .iter()
        .position(|line| line.starts_with('╰'))
        .unwrap_or_else(|| panic!("the Views panel has no bottom in {screen:#?}"));
    Rect::new(2, top as u16 + 1, buffer.area.width - 3, inside as u16)
}

fn crop(buffer: &Buffer, area: Rect) -> Buffer {
    let mut cropped = Buffer::empty(Rect::new(0, 0, area.width, area.height));
    for y in 0..area.height {
        for x in 0..area.width {
            cropped[(x, y)] = buffer[(area.x + x, area.y + y)].clone();
        }
    }
    cropped
}

fn line<'a>(lines: &'a [String], needle: &str) -> &'a str {
    lines
        .iter()
        .find(|line| line.contains(needle))
        .unwrap_or_else(|| panic!("no line with {needle:?} in {lines:#?}"))
}

/// The header of the table whose first title is `first_title`, and the rows
/// under it down to the first blank line.
fn table<'a>(lines: &'a [String], first_title: &str) -> (&'a str, &'a [String]) {
    let header = lines
        .iter()
        .position(|line| line.trim_start().starts_with(first_title))
        .unwrap_or_else(|| panic!("no {first_title} header in {lines:#?}"));
    let rows = &lines[header + 1..];
    let end = rows.iter().position(|row| row.trim().is_empty());
    (&lines[header], &rows[..end.unwrap_or(rows.len())])
}

/// The cells of the streams table that start where `title` starts, `width`
/// wide, one per row.
fn column(lines: &[String], title: &str, width: usize) -> Vec<String> {
    cells(lines, title, |start, _| start..start + width)
}

/// The cells of the streams table that end where `title` ends, `width` wide,
/// one per row.
fn figures(lines: &[String], title: &str, width: usize) -> Vec<String> {
    cells(lines, title, |_, end| end - width..end)
}

fn cells(
    lines: &[String],
    title: &str,
    span: impl Fn(usize, usize) -> std::ops::Range<usize>,
) -> Vec<String> {
    let (header, rows) = table(lines, "NAME");
    let start = header
        .find(title)
        .unwrap_or_else(|| panic!("no {title} in {header}"));
    let cells = span(start, start + title.len());
    rows.iter()
        .map(|row| {
            let cell: String = row.chars().skip(cells.start).take(cells.len()).collect();
            cell.trim().to_owned()
        })
        .collect()
}

/// The rows under the header whose first title is `first_title`, without
/// the selection bar and with runs of spaces collapsed.
fn rows(lines: &[String], first_title: &str) -> Vec<String> {
    let (_, rows) = table(lines, first_title);
    rows.iter()
        .map(|row| {
            let words = row.trim_start_matches('▌').split_whitespace();
            words.collect::<Vec<_>>().join(" ")
        })
        .collect()
}

#[test]
fn streams_view_renders_every_kind_of_row() {
    let mut tui = Tui::cameras();
    tui.observe("lobby", measured(4000.0, 0.1), noon());
    tui.observe(
        "dock",
        Observation::Unreachable(Unreachable::Timeout),
        noon(),
    );

    let summary = &tui.counts(noon());
    assert!(summary.contains("3 streams"), "{summary}");
    assert!(summary.contains("1 healthy"), "{summary}");
    assert!(summary.contains("1 down"), "{summary}");
    assert!(summary.contains("1 unknown"), "{summary}");
    assert!(!summary.contains("degraded"), "{summary}");

    let screen = tui.view(noon());
    let lobby = line(&screen, "lobby");
    for cell in [
        "● healthy",
        "4000 kbps",
        "0.1%",
        "2.5 ms",
        "30",
        "rtsp://cam-1/live",
    ] {
        assert!(lobby.contains(cell), "{cell:?} missing from {lobby}");
    }
    let dock = line(&screen, "dock");
    assert!(
        dock.contains("✖ down") && dock.contains("timed out"),
        "{dock}"
    );
    assert!(line(&screen, "garage").contains("? unknown"));
}

/// The streams `--demo` simulates.
const SITE: [(&str, &str); 6] = [
    ("lobby", "rtsp://demo.invalid/lobby"),
    ("parking-north", "rtsp://demo.invalid/parking/north"),
    ("parking-south", "rtsp://demo.invalid/parking/south"),
    ("loading-dock", "rtsp://demo.invalid/dock"),
    ("server-room", "rtsp://demo.invalid/server-room"),
    ("studio-feed", "rtp://239.1.1.1:5004"),
];

/// [`SITE`] measured 12 s ago as the M9 mock-up shows it: studio-feed down
/// by loss, lobby degraded, the rest healthy.
fn site() -> Tui {
    let mut tui = Tui::new(&SITE);
    measure_site(&mut tui);
    tui
}

fn measure_site(tui: &mut Tui) {
    for (name, kbps, loss) in [
        ("lobby", 1211.0, 3.9),
        ("parking-north", 3494.0, 0.0),
        ("parking-south", 2347.0, 0.0),
        ("loading-dock", 7333.0, 0.1),
        ("server-room", 2007.0, 0.1),
        ("studio-feed", 1008.0, 13.3),
    ] {
        tui.observe(name, measured(kbps, loss), before(12));
    }
}

#[test]
fn the_summary_panel_is_titled_maek_with_the_time_at_the_right() {
    let mut tui = site();
    tui.width = 108;
    let buffer = tui.buffer(noon());
    let screen = lines(&buffer);
    let rule = "─".repeat(108 - "╭─ maek  13:05:06 ─╮".chars().count());
    assert_eq!(screen[0], format!("╭─ maek {rule} 13:05:06 ─╮"));
    assert_eq!(style_at(&buffer, 0, "maek").2, Modifier::BOLD);
    assert_eq!(style_at(&buffer, 0, "13:05:06").2, Modifier::DIM);
    assert_eq!(screen[3], format!("╰{}╯", "─".repeat(106)));

    tui.zone = TimeZone::unknown();
    assert!(tui.screen(noon())[0].ends_with(" 04:05:06 UTC ─╮"));
}

/// The health meter's runs of cells in the Summary panel: what each run
/// draws, its colour, whether it is dim, and how many cells it takes.
fn meter(buffer: &Buffer) -> Vec<(String, Color, bool, usize)> {
    let mut runs: Vec<(String, Color, bool, usize)> = Vec::new();
    for x in 0..buffer.area.width {
        let cell = &buffer[(x, 1)];
        if !["█", "▒", "░", "▲", "◌", "✖"].contains(&cell.symbol()) {
            continue;
        }
        let dim = cell.modifier.contains(Modifier::DIM);
        match runs.last_mut() {
            Some((symbol, fg, was_dim, cells))
                if symbol == cell.symbol() && *fg == cell.fg && *was_dim == dim =>
            {
                *cells += 1;
            }
            _ => runs.push((cell.symbol().to_owned(), cell.fg, dim, 1)),
        }
    }
    runs
}

fn run(cell: &str, fg: Color, dim: bool, cells: usize) -> (String, Color, bool, usize) {
    (cell.to_owned(), fg, dim, cells)
}

/// `count` streams named `cam-000` on.
fn cameras(count: usize) -> Tui {
    Tui::with(
        (0..count).map(|i| StreamSpec::new(format!("cam-{i:03}"), format!("rtsp://cam-{i}/live"))),
    )
}

#[test]
fn the_meter_splits_its_cells_among_the_healths_in_proportion_with_a_cell_for_each() {
    // At 108 columns the meter fills what is left of the 106 inside the
    // border after a space, the stream count, 3 cells, then 3 cells, the
    // counts and a space.
    let mut tui = site();
    tui.width = 108;
    let buffer = tui.buffer(noon());
    let line = &lines(&buffer)[1];
    let counts = "4 healthy  1 degraded  1 down";
    assert_eq!(
        *line,
        format!("│ 6 streams   {}   {counts} │", "█".repeat(60))
    );
    // 4, 1 and 1 of 6 streams in 60 cells, healthy in green.
    assert_eq!(
        meter(&buffer),
        [
            run("█", Color::Green, false, 40),
            run("█", Color::Yellow, false, 10),
            run("█", Color::Red, false, 10),
        ]
    );
    // Every figure is a bold number, in its health's colour for a count,
    // before a dim label or unit.
    let bold = Modifier::BOLD;
    for (y, figure, fg, label) in [
        (1, "6 streams", Color::Reset, " streams"),
        (1, "4 healthy", Color::Green, " healthy"),
        (1, "1 degraded", Color::Yellow, " degraded"),
        (1, "1 down", Color::Red, " down"),
        (2, "17.4 Mbps", Color::Reset, " Mbps"),
    ] {
        assert_eq!(
            style_at(&buffer, y, figure),
            (fg, Color::Reset, bold),
            "{figure}"
        );
        let label_style = (Color::Reset, Color::Reset, Modifier::DIM);
        assert_eq!(style_at(&buffer, y, label), label_style, "{label}");
    }

    // 97, 2 and 1 of 100 in 57 cells come to 55.3, 1.1 and 0.6, and the
    // stream that is down still gets its cell.
    let mut tui = cameras(100);
    tui.width = 108;
    for i in 0..100 {
        let loss = match i {
            97 | 98 => 3.0,
            99 => 13.0,
            _ => 0.1,
        };
        tui.observe(&format!("cam-{i:03}"), measured(4000.0, loss), noon());
    }
    let buffer = tui.buffer(noon());
    assert!(lines(&buffer)[1].ends_with("   97 healthy  2 degraded  1 down │"));
    assert_eq!(
        meter(&buffer),
        [
            run("█", Color::Green, false, 55),
            run("█", Color::Yellow, false, 1),
            run("█", Color::Red, false, 1),
        ]
    );

    // One stream in trouble among 100: 68.3 and 0.7 of 69 cells.
    for i in 97..99 {
        tui.observe(&format!("cam-{i:03}"), measured(4000.0, 0.1), noon());
    }
    let buffer = tui.buffer(noon());
    let healthy = run("█", Color::Green, false, 68);
    assert_eq!(meter(&buffer), [healthy, run("█", Color::Red, false, 1)]);

    // 5 healthy and 1 paused of 6 in 70 cells: 58.3 and 11.7.
    let mut tui = Tui::new(&SITE);
    tui.width = 108;
    for (name, _) in SITE {
        tui.observe(name, measured(2000.0, 0.1), noon());
    }
    let buffer = tui.buffer(noon());
    assert_eq!(meter(&buffer), [run("█", Color::Green, false, 80)]);
    let _ = tui.type_keys("p");
    let buffer = tui.buffer(noon());
    assert!(lines(&buffer)[1].ends_with("   5 healthy  1 paused │"));
    assert_eq!(
        meter(&buffer),
        [
            run("█", Color::Green, false, 58),
            run("▒", Color::DarkGray, false, 12),
        ]
    );
}

#[test]
fn the_summary_panel_takes_colour_while_the_rows_of_healthy_streams_stay_dim() {
    let mut tui = Tui::new(&SITE);
    tui.width = 108;
    for (name, _) in SITE {
        tui.observe(name, measured(2000.0, 0.1), noon());
    }
    tui.ui.status.history = Recording::On;
    let buffer = tui.buffer(noon());
    let green = |y: usize, text: &str| style_at(&buffer, y, text).0 == Color::Green;
    assert!(green(1, "█") && green(1, "6 healthy") && green(2, "on │"));
    let rows = tui.view_buffer(noon());
    let healthy = styles(&rows, row_of(&lines(&rows), "parking-north"), 3);
    let quiet = |&cell: &(Color, Modifier)| cell == (Color::Reset, Modifier::DIM);
    assert!(healthy.iter().all(quiet), "{healthy:?}");

    // The header that stands in for the panel keeps its quiet style.
    tui.height = NO_SUMMARY;
    let buffer = tui.buffer(noon());
    let header = style_at(&buffer, 0, "6 healthy");
    assert_eq!(header, (Color::Reset, Color::Reset, Modifier::DIM));
}

#[test]
fn before_the_first_observation_the_summary_has_every_stream_unknown_and_no_total() {
    let mut tui = Tui::new(&SITE);
    tui.width = 108;
    let buffer = tui.buffer(noon());
    let screen = lines(&buffer);
    assert_eq!(
        screen[1],
        format!("│ 6 streams   {}   6 unknown │", "░".repeat(80))
    );
    assert_eq!(meter(&buffer), [run("░", Color::Reset, true, 80)]);
    let rest = 106 - " —".chars().count() - " history off ".chars().count();
    assert_eq!(screen[2], format!("│ —{} history off │", " ".repeat(rest)));
}

#[test]
fn the_summary_sums_the_bitrates_measured_now_and_charts_that_total_over_the_observations() {
    let mut tui = Tui::new(&[("a", "rtsp://cam-a/live"), ("b", "rtsp://cam-b/live")]);
    tui.width = 108;
    for b in [Some(1000.0), None, Some(3000.0)] {
        tui.observe("a", measured(1000.0, 0.0), noon());
        let b = b.map_or(Observation::Unreachable(Unreachable::Timeout), |kbps| {
            measured(kbps, 0.0)
        });
        tui.observe("b", b, noon());
    }
    // Totals of 2000, 1000 and 4000 kbps, scaled to the largest, under the
    // meter's first cell.
    let buffer = tui.buffer(noon());
    let total = &lines(&buffer)[2];
    assert!(total.starts_with("│ 4.0 Mbps    ▅▃█ "), "{total}");
    let series = (Color::Blue, Color::Reset, Modifier::empty());
    assert_eq!(style_at(&buffer, 2, "▅▃█"), series);
    assert_eq!(lines(&buffer)[1].find('█'), total.find('▅'));

    // A paused stream measures nothing now, and its past counts for nothing,
    // so the total holds steady and draws a dim line.
    let _ = tui.type_keys("jp");
    let buffer = tui.buffer(noon());
    let total = &lines(&buffer)[2];
    assert!(total.starts_with("│ 1.0 Mbps    ─── "), "{total}");
    let dim = (Color::Reset, Color::Reset, Modifier::DIM);
    assert_eq!(style_at(&buffer, 2, "───"), dim);
}

#[test]
fn a_chart_and_the_selection_bar_never_share_a_colour() {
    let mut tui = Tui::new(&[("a", "rtsp://cam-a/live"), ("b", "rtsp://cam-b/live")]);
    tui.width = 108;
    for kbps in [1000.0, 2000.0] {
        tui.observe("a", measured(kbps, 0.0), noon());
        tui.observe("b", measured(kbps, 0.0), noon());
    }
    // The chart draws a measured value over time and the bar says which row
    // is selected, so the two never answer with the same colour.
    let buffer = tui.buffer(noon());
    let chart = style_at(&buffer, 2, "▅█").0;
    let view = tui.view_buffer(noon());
    let bar = &view[(0, row_of(&lines(&view), "a"))];
    assert_eq!(
        (chart, bar.symbol(), bar.fg),
        (Color::Blue, "▌", Color::Cyan)
    );
}

#[test]
fn the_summary_says_whether_history_records_and_how_alerts_fared() {
    let mut tui = site();
    tui.width = 108;
    let dim = (Color::Reset, Color::Reset, Modifier::DIM);
    for (target, word, style) in [
        (Target::Off, "off", dim),
        (
            Target::Memory,
            "on",
            (Color::Green, Color::Reset, Modifier::empty()),
        ),
        (
            Target::File(None),
            "stopped",
            (Color::Red, Color::Reset, Modifier::empty()),
        ),
    ] {
        tui.ui.status.history = Recording::of(&HistoryWriter::start(target, noon()));
        let buffer = tui.buffer(noon());
        let line = &lines(&buffer)[2];
        assert!(line.ends_with(&format!("   history {word} │")), "{line}");
        assert!(!line.contains("alerts"), "{line}");
        assert_eq!(style_at(&buffer, 2, "history"), dim, "{word}");
        assert_eq!(style_at(&buffer, 2, &format!("{word} │")), style, "{word}");
    }

    tui.ui.status.history = Recording::On;
    let mut slack = Delivery::new("https://hooks.slack.com".into());
    slack.record(Ok(()));
    slack.record(Ok(()));
    tui.ui.status.webhooks = vec![slack.clone()];
    assert!(tui.screen(noon())[2].ends_with("   history on   alerts 2 sent │"));

    let local = failing("http://127.0.0.1:5669", &["connection refused"]);
    tui.ui.status.webhooks = vec![slack, local];
    let buffer = tui.buffer(noon());
    let line = &lines(&buffer)[2];
    assert!(
        line.ends_with("   history on   alerts 2 sent · 1 failed │"),
        "{line}"
    );
    let plain = (Color::Reset, Color::Reset, Modifier::empty());
    assert_eq!(style_at(&buffer, 2, "alerts 2 sent"), plain);
    assert_eq!(style_at(&buffer, 2, "· 1 failed").0, Color::Red);
}

#[test]
fn with_no_color_the_meter_shows_each_problem_by_its_symbol() {
    let mut tui = Tui::new(&[SITE.as_slice(), &[("attic", "rtsp://cam-a/live")]].concat());
    tui.width = 108;
    tui.theme = Theme::new(false);
    measure_site(&mut tui);
    tui.observe(
        "parking-north",
        Observation::Unmeasured(Unmeasured::NoPackets),
        noon(),
    );
    let _ = tui.type_keys("jjp");
    let runs: Vec<(String, bool)> = meter(&tui.buffer(noon()))
        .into_iter()
        .map(|(cell, fg, dim, _)| {
            assert_eq!(fg, Color::Reset);
            (cell, dim)
        })
        .collect();
    let expected = [
        ("█", true),
        ("▲", false),
        ("◌", false),
        ("✖", false),
        ("▒", true),
        ("░", true),
    ];
    assert_eq!(runs, expected.map(|(cell, dim)| (cell.to_owned(), dim)));
}

/// Which panels the screen holds: the Summary panel rather than the header,
/// and the Selected stream panel.
fn panels(screen: &[String]) -> (bool, bool) {
    (
        screen[0].starts_with("╭─ maek "),
        selected_panel(screen).is_some(),
    )
}

#[test]
fn the_room_beyond_the_stream_rows_goes_to_the_selected_stream_panel_then_the_summary() {
    // The Views panel needs its borders, its column titles and a row per
    // stream, or 10; the header and the help line take a line each. The
    // Selected stream panel needs 4 more, and the Summary panel 3 more than
    // the header it replaces.
    for (streams, rows, at_24_30_36_50) in [(6, 6, [6; 4]), (100, 10, [12, 18, 24, 38])] {
        let mut tui = cameras(streams);
        tui.width = 108;
        let views = 1 + 3 + rows + 1;
        for height in 5..=50 {
            tui.height = height;
            let expected = (height >= views + 7, height >= views + 4);
            let screen = tui.screen(noon());
            assert_eq!(panels(&screen), expected, "{streams} streams at {height}");
            if height >= views {
                let shown = table(&tui.view(noon()), "NAME").1.len();
                assert!(shown >= usize::from(rows), "{streams} streams at {height}");
            }
        }
        for (height, shown) in [24, 30, 36, 50].into_iter().zip(at_24_30_36_50) {
            tui.height = height;
            let screen = tui.screen(noon());
            assert_eq!(
                panels(&screen),
                (true, true),
                "{streams} streams at {height}"
            );
            assert_eq!(table(&tui.view(noon()), "NAME").1.len(), shown);
        }
    }
}

#[test]
fn no_notice_view_or_change_of_health_makes_a_panel_come_or_go() {
    for streams in [6, 100] {
        let mut tui = cameras(streams);
        for i in 0..40 {
            let loss = if i % 2 == 0 { 0.1 } else { 13.0 };
            tui.observe("cam-000", measured(4000.0, loss), noon());
        }
        for height in 8..=40 {
            tui.height = height;
            let _ = tui.type_keys("1");
            let quiet = panels(&tui.screen(noon()));
            tui.ui.status.capture = Some("capture stopped: the interface went down".into());
            tui.ui.status.history = Recording::Stopped("history stopped: disk full".into());
            assert_eq!(panels(&tui.screen(noon())), quiet, "{streams} at {height}");
            tui.observe(
                "cam-001",
                Observation::Unreachable(Unreachable::Timeout),
                noon(),
            );
            assert_eq!(panels(&tui.screen(noon())), quiet, "{streams} at {height}");
            for view in ["2", "3", "4"] {
                let _ = tui.type_keys(view);
                let summary = tui.screen(noon())[0].starts_with("╭─ maek ");
                assert_eq!(summary, quiet.0, "view {view}, {streams} at {height}");
            }
            tui.ui.status = Status::default();
            tui.observe("cam-001", measured(4000.0, 0.1), noon());
        }
    }
}

#[test]
fn every_view_draws_at_any_size() {
    let mut tui = site();
    tui.ui.status.history = Recording::Stopped("history stopped: disk full".into());
    for view in ['1', '2', '3', '4'] {
        let _ = tui.press([KeyCode::Char(view)]);
        for (width, height) in [(1, 1), (2, 2), (4, 3), (10, 4), (30, 6), (60, 9), (200, 3)] {
            tui.width = width;
            tui.height = height;
            let screen = tui.screen(noon());
            assert_eq!(screen.len(), usize::from(height));
        }
    }
}

/// Too few rows for the Summary panel, so the header stands in for it.
const NO_SUMMARY: u16 = 12;

#[test]
fn header_counts_streams_by_health_in_words_with_the_total_bitrate_and_the_time() {
    let mut tui = site();
    tui.width = 108;
    tui.height = NO_SUMMARY;
    let buffer = tui.buffer(noon());
    let header = &lines(&buffer)[0];
    let left = " maek   6 streams   4 healthy · 1 degraded · 1 down";
    let right = "17.4 Mbps    13:05:06";
    let gap = " ".repeat(108 - left.chars().count() - right.len() - 1);
    assert_eq!(header.trim_end(), format!("{left}{gap}{right}"));

    let style = |text: &str| {
        let x = header[..header.find(text).unwrap()].chars().count();
        let cell = &buffer[(x as u16, 0)];
        (cell.fg, cell.modifier)
    };
    assert_eq!(style("maek"), (Color::Reset, Modifier::BOLD));
    assert_eq!(style("6 streams"), (Color::Reset, Modifier::empty()));
    assert_eq!(style("4 healthy"), (Color::Reset, Modifier::DIM));
    assert_eq!(style("1 degraded"), (Color::Yellow, Modifier::empty()));
    assert_eq!(style("1 down"), (Color::Red, Modifier::empty()));
    assert_eq!(style("17.4 Mbps"), (Color::Reset, Modifier::DIM));
}

#[test]
fn header_sums_only_what_is_measured_now_and_says_when_times_are_utc() {
    let mut tui = Tui::cameras();
    tui.width = 80;
    tui.height = NO_SUMMARY;
    let header = tui.screen(noon())[0].trim_end().to_owned();
    assert!(
        header.starts_with(" maek   3 streams   3 unknown "),
        "{header}"
    );
    assert!(
        header.ends_with(" 13:05:06") && !header.contains("bps"),
        "{header}"
    );

    tui.observe("lobby", measured(640.0, 0.1), noon());
    tui.observe("dock", measured(216.0, 0.1), noon());
    tui.observe(
        "garage",
        Observation::Unreachable(Unreachable::Timeout),
        noon(),
    );
    let header = tui.screen(noon())[0].trim_end().to_owned();
    assert!(header.contains("2 healthy · 1 down "), "{header}");
    assert!(header.ends_with(" 856 kbps    13:05:06"), "{header}");

    tui.zone = TimeZone::unknown();
    let header = tui.screen(noon())[0].trim_end().to_owned();
    assert!(header.ends_with("856 kbps    04:05:06 UTC"), "{header}");
}

#[test]
fn a_narrow_header_drops_the_total_bitrate_then_the_time() {
    let mut tui = site();
    tui.height = NO_SUMMARY;
    for (width, total, time) in [
        (76, true, true),
        (75, false, true),
        (63, false, true),
        (62, false, false),
    ] {
        tui.width = width;
        let header = tui.screen(noon())[0].trim_end().to_owned();
        assert!(
            header.contains("1 degraded · 1 down"),
            "at {width}: {header}"
        );
        assert_eq!(header.contains("17.4 Mbps"), total, "at {width}: {header}");
        assert_eq!(header.ends_with(" 13:05:06"), time, "at {width}: {header}");
        if time {
            assert_eq!(header.chars().count(), usize::from(width) - 1);
        }
    }
}

#[test]
fn the_views_draw_in_a_dim_rounded_panel_whose_top_border_names_them() {
    let mut tui = Tui::cameras();
    tui.width = 108;
    tui.height = 11;
    let buffer = tui.buffer(noon());
    let screen = lines(&buffer);
    let tabs = "╭─ 1 streams ─ 2 detail ─ 3 events ─ 4 history ";
    let note = " by config order ─╮";
    let rule = "─".repeat(108 - tabs.chars().count() - note.chars().count());
    assert_eq!(screen[1], format!("{tabs}{rule}{note}"));
    // The column titles and a row for each of the three streams.
    for row in &screen[2..6] {
        assert!(row.starts_with("│ ") && row.ends_with('│'), "{row}");
    }
    assert_eq!(screen[6], format!("╰{}╯", "─".repeat(106)));
    for (x, y) in [
        (0, 1),
        (1, 1),
        (60, 1),
        (107, 1),
        (0, 5),
        (107, 5),
        (0, 6),
        (50, 6),
    ] {
        let cell = &buffer[(x, y)];
        assert_eq!(
            (cell.fg, cell.modifier),
            (Color::Reset, Modifier::DIM),
            "{x},{y}"
        );
    }
}

/// How the help line starts, with the chip of `q`.
const HELP: &str = "  q  quit";

#[test]
fn a_narrow_help_line_leaves_out_whole_keys() {
    let mut tui = Tui::cameras();
    tui.width = 80;
    assert_eq!(
        bottom(&tui),
        "  q  quit   ↑↓  select   enter  detail   s  sort   a  add   d  remove"
    );
}

#[test]
fn for_column_shows_time_in_current_health() {
    let mut tui = Tui::cameras();
    let start = noon();
    tui.observe("lobby", measured(4000.0, 0.1), start);
    for (elapsed, expected) in [
        (0, "0s"),
        (12, "12s"),
        (3 * 60, "3m"),
        (2 * 3600 + 5 * 60, "2h05m"),
        ((4 * 24 + 3) * 3600, "4d03h"),
    ] {
        let screen = tui.view(start + Duration::from_secs(elapsed));
        assert_eq!(figures(&screen, "FOR", 6), [expected, "—", "—"]);
    }
}

#[test]
fn no_view_shows_credentials() {
    let mut tui = Tui::cameras();
    tui.observe("lobby", measured(4000.0, 0.1), noon());
    tui.observe("lobby", measured(4000.0, 3.0), noon());
    for view in ['1', '2', '3', '4'] {
        let _ = tui.press([KeyCode::Char(view)]);
        let screen = tui.screen(noon()).concat();
        assert!(!screen.contains("hunter2"), "view {view}: {screen}");
    }
    let _ = tui.type_keys("2");
    assert!(tui.screen(noon()).concat().contains("rtsp://cam-1/live"));
}

#[test]
fn trend_scales_to_the_peak_and_leaves_gaps() {
    let mut tui = Tui::cameras();
    tui.observe("lobby", measured(1000.0, 0.0), noon());
    tui.observe(
        "lobby",
        Observation::Unreachable(Unreachable::Timeout),
        noon(),
    );
    tui.observe("lobby", measured(4000.0, 0.0), noon());
    tui.observe("lobby", measured(2000.0, 0.0), noon());
    assert_eq!(column(&tui.view(noon()), "TREND", 16)[0], "▃ █▅");
}

#[test]
fn trend_shows_only_the_most_recent_observations() {
    let mut tui = Tui::cameras();
    for i in 0..25 {
        let kbps = if i % 2 == 0 { 1000.0 } else { 2000.0 };
        tui.observe("lobby", measured(kbps, 0.0), noon());
    }
    assert_eq!(column(&tui.view(noon()), "TREND", 16)[0], "█▅".repeat(8));
}

#[test]
fn a_trend_within_one_bar_level_is_a_steady_line_in_the_style_of_its_row() {
    let mut tui = Tui::new(&[
        ("gap", "rtsp://cam-1/live"),
        ("settled", "rtsp://cam-2/live"),
        ("near", "rtsp://cam-3/live"),
        ("over", "rtsp://cam-4/live"),
        ("dip", "rtsp://cam-5/live"),
        ("lost", "rtsp://cam-6/live"),
    ]);
    tui.observe("gap", measured(1000.0, 0.0), noon());
    tui.observe("gap", measured(1100.0, 0.0), noon());
    tui.observe(
        "gap",
        Observation::Unmeasured(Unmeasured::NoPackets),
        noon(),
    );
    tui.observe("gap", measured(1050.0, 0.0), noon());
    // An old peak outside the trend window sets the scale, not the window.
    tui.observe("settled", measured(6000.0, 0.0), noon());
    for _ in 0..16 {
        tui.observe("settled", measured(2000.0, 0.0), noon());
    }
    // One bar level is an eighth of the peak: 125 kbps here.
    for (name, low) in [("near", 880.0), ("over", 870.0)] {
        tui.observe(name, measured(1000.0, 0.0), noon());
        tui.observe(name, measured(low, 0.0), noon());
    }
    for _ in 0..15 {
        tui.observe("dip", measured(1000.0, 0.0), noon());
    }
    tui.observe("dip", measured(800.0, 0.0), noon());
    tui.observe("lost", measured(1000.0, 0.0), noon());
    tui.observe("lost", measured(1000.0, 60.0), noon());

    let buffer = tui.view_buffer(noon());
    let screen = lines(&buffer);
    assert_eq!(
        column(&screen, "TREND", 16),
        [
            "── ─".to_owned(),
            "─".repeat(16),
            "──".to_owned(),
            "█▇".to_owned(),
            "█".repeat(15) + "▇",
            "──".to_owned(),
        ]
    );
    let (header, _) = table(&screen, "NAME");
    let [state, trend] = ["STATE", "TREND"].map(|title| header.find(title).unwrap() as u16);
    for name in ["gap", "settled", "near", "lost"] {
        let y = row_of(&screen, name);
        let style = |x: u16| (buffer[(x, y)].fg, buffer[(x, y)].modifier);
        assert_eq!(style(trend), style(state), "{name}");
    }
    let lost = row_of(&screen, "lost");
    assert_eq!(buffer[(trend, lost)].fg, Color::Red);
}

const TABS: [&str; 4] = ["1 streams", "2 detail", "3 events", "4 history"];

/// The style of the first cell of `text` in line `y` of the screen.
fn style_at(buffer: &Buffer, y: usize, text: &str) -> (Color, Color, Modifier) {
    let line = &lines(buffer)[y];
    let at = line
        .find(text)
        .unwrap_or_else(|| panic!("no {text:?} in {line}"));
    let cell = &buffer[(line[..at].chars().count() as u16, y as u16)];
    (cell.fg, cell.bg, cell.modifier)
}

#[test]
fn the_views_border_names_every_view_after_its_key_with_the_active_one_bold() {
    let mut tui = Tui::cameras();
    for (key, active) in ['1', '2', '3', '4'].into_iter().zip(TABS) {
        let _ = tui.press([KeyCode::Char(key)]);
        let buffer = tui.buffer(noon());
        let y = views_border(&lines(&buffer));
        let border = &lines(&buffer)[y];
        assert!(
            border.starts_with("╭─ 1 streams ─ 2 detail ─ 3 events ─ 4 history ─"),
            "{border}"
        );
        for title in TABS {
            let marked = if title == active {
                Modifier::BOLD
            } else {
                Modifier::DIM
            };
            let style = (Color::Reset, Color::Reset, marked);
            assert_eq!(style_at(&buffer, y, title), style, "{title}");
        }
    }
}

#[test]
fn a_border_too_short_for_its_title_leaves_out_the_note_then_cuts_the_title() {
    let mut tui = Tui::cameras();
    let tabs = "1 streams ─ 2 detail ─ 3 events ─ 4 history";
    for (width, border) in [
        (67, format!("╭─ {tabs} ─ by config order ─╮")),
        (66, format!("╭─ {tabs} {}╮", "─".repeat(18))),
        (49, format!("╭─ {tabs} ─╮")),
        (40, "╭─ 1 streams ─ 2 detail ─ 3 events ─… ─╮".to_owned()),
    ] {
        tui.width = width;
        assert_eq!(tui.border(noon()), border, "at {width}");
    }
}

#[test]
fn keys_switch_views() {
    let active = |tui: &Tui| {
        let buffer = tui.buffer(noon());
        let y = views_border(&lines(&buffer));
        let bold = |title: &&str| style_at(&buffer, y, title).2 == Modifier::BOLD;
        TABS.into_iter().find(bold).unwrap()[2..].to_owned()
    };
    let mut tui = Tui::cameras();
    assert_eq!(active(&tui), "streams");
    for (code, expected) in [
        (KeyCode::Char('2'), "detail"),
        (KeyCode::Char('3'), "events"),
        (KeyCode::Char('1'), "streams"),
        (KeyCode::Char('4'), "history"),
        (KeyCode::Tab, "streams"),
        (KeyCode::Tab, "detail"),
        (KeyCode::Tab, "events"),
        (KeyCode::Tab, "history"),
        (KeyCode::BackTab, "events"),
        (KeyCode::BackTab, "detail"),
        (KeyCode::Esc, "streams"),
        (KeyCode::Enter, "detail"),
        (KeyCode::Enter, "detail"),
        (KeyCode::Char('3'), "events"),
        (KeyCode::Enter, "events"),
        (KeyCode::Esc, "streams"),
        (KeyCode::BackTab, "history"),
        (KeyCode::Enter, "history"),
        (KeyCode::Esc, "streams"),
    ] {
        assert!(tui.press([code]).is_continue(), "{code:?}");
        assert_eq!(active(&tui), expected, "after {code:?}");
    }
}

#[test]
fn esc_quits_only_from_streams_and_q_or_ctrl_c_always_quit() {
    let ctrl_c = KeyEvent::new(KeyCode::Char('c'), KeyModifiers::CONTROL);
    for view in ['1', '2', '3', '4'] {
        let mut tui = Tui::cameras();
        let _ = tui.press([KeyCode::Char(view)]);
        assert!(
            tui.press([KeyCode::Char('q')]).is_break(),
            "q in view {view}"
        );
        assert!(tui.key(ctrl_c).is_break(), "C-c in {view}");
        let esc = tui.press([KeyCode::Esc]);
        assert_eq!(esc.is_break(), view == '1', "esc in view {view}");
    }
    assert!(Tui::cameras().type_keys("c").is_continue());
}

#[test]
fn help_line_shows_each_key_of_the_current_view_as_a_chip_before_its_dim_label() {
    for (color, chip) in [(true, Modifier::REVERSED), (false, Modifier::BOLD)] {
        let mut tui = Tui::cameras();
        tui.theme = Theme::new(color);
        for (key, help) in [
            (
                '1',
                "  q  quit   ↑↓  select   enter  detail   s  sort   a  add   d  remove   p  pause   tab/1-4  view",
            ),
            ('2', "  q  quit   ↑↓  stream   esc  back   tab/1-4  view"),
            ('3', "  q  quit   ↑↓  scroll   esc  back   tab/1-4  view"),
            ('4', "  q  quit   ↑↓  select   esc  back   tab/1-4  view"),
        ] {
            let _ = tui.press([KeyCode::Char(key)]);
            let buffer = tui.buffer(noon());
            let help_line = &lines(&buffer)[23];
            assert_eq!(help_line.trim_end(), help);
            // A chip is the key between two cells of its style.
            for chip_text in [" q ", " ↑↓ ", " tab/1-4 "] {
                let at = help_line[..help_line.find(chip_text).unwrap()]
                    .chars()
                    .count();
                for x in at..at + chip_text.chars().count() {
                    let cell = &buffer[(x as u16, 23)];
                    assert_eq!(
                        (cell.fg, cell.bg, cell.modifier),
                        (Color::Reset, Color::Reset, chip)
                    );
                }
            }
            for label in [" quit", " view"] {
                assert_eq!(style_at(&buffer, 23, label).2, Modifier::DIM, "{label}");
            }
        }
    }
}

#[test]
fn s_cycles_the_sort_order_and_the_tab_line_names_it() {
    let mut tui = Tui::new(&[
        ("west", "rtsp://cam-w/live"),
        ("east", "rtsp://cam-e/live"),
        ("north", "rtsp://cam-n/live"),
        ("south", "rtsp://cam-s/live"),
        ("dock", "rtsp://cam-d/live"),
        ("attic", "rtsp://cam-a/live"),
    ]);
    tui.observe("west", measured(1000.0, 5.0), noon());
    tui.observe("east", measured(3000.0, 0.5), noon());
    tui.observe(
        "north",
        Observation::Unmeasured(Unmeasured::NoPackets),
        noon(),
    );
    tui.observe("south", measured(2000.0, 1.0), noon());
    tui.observe(
        "dock",
        Observation::Unreachable(Unreachable::Timeout),
        noon(),
    );

    for (sort, names) in [
        (
            "config order",
            ["west", "east", "north", "south", "dock", "attic"],
        ),
        (
            "health",
            ["dock", "north", "west", "attic", "east", "south"],
        ),
        ("name", ["attic", "dock", "east", "north", "south", "west"]),
        ("loss", ["west", "south", "east", "north", "dock", "attic"]),
        (
            "bitrate",
            ["east", "south", "west", "north", "dock", "attic"],
        ),
        (
            "config order",
            ["west", "east", "north", "south", "dock", "attic"],
        ),
    ] {
        let border = tui.border(noon());
        assert!(border.ends_with(&format!(" by {sort} ─╮")), "{border}");
        assert_eq!(
            column(&tui.view(noon()), "NAME", 5),
            names,
            "sorted by {sort}"
        );
        let _ = tui.type_keys("s");
    }
}

#[test]
fn sort_belongs_to_the_streams_view() {
    let mut tui = Tui::cameras();
    let _ = tui.type_keys("2s");
    assert!(!tui.border(noon()).contains(" by "));
    let _ = tui.type_keys("3s1");
    assert!(tui.border(noon()).ends_with(" by config order ─╮"));
}

#[test]
fn selection_follows_the_stream_when_the_order_changes() {
    let mut tui = Tui::cameras();
    for name in ["lobby", "dock", "garage"] {
        tui.observe(name, measured(4000.0, 0.1), noon());
    }
    let _ = tui.type_keys("jj");
    let selected = tui.selected(noon());
    assert!(
        selected.len() == 1 && selected[0].contains("garage"),
        "{selected:?}"
    );

    let _ = tui.type_keys("s");
    tui.observe(
        "garage",
        Observation::Unreachable(Unreachable::Timeout),
        noon(),
    );
    let screen = tui.view(noon());
    assert_eq!(column(&screen, "NAME", 6), ["garage", "dock", "lobby"]);
    let selected = tui.selected(noon());
    assert!(
        selected.len() == 1 && selected[0].contains("garage"),
        "{selected:?}"
    );
}

#[test]
fn up_and_down_move_through_the_listed_order_and_stop_at_the_ends() {
    let mut tui = Tui::cameras();
    tui.observe(
        "garage",
        Observation::Unreachable(Unreachable::Timeout),
        noon(),
    );
    tui.observe("lobby", measured(4000.0, 0.1), noon());
    let _ = tui.type_keys("s");
    // Sorted by health: garage (down), dock (unknown), lobby (healthy).
    let selected = |tui: &Tui| {
        let row = tui.selected(noon()).join("");
        ["garage", "dock", "lobby"]
            .into_iter()
            .find(|name| row.contains(name))
            .unwrap()
    };
    assert_eq!(selected(&tui), "lobby");
    for (code, expected) in [
        (KeyCode::Char('j'), "lobby"),
        (KeyCode::Char('k'), "dock"),
        (KeyCode::Up, "garage"),
        (KeyCode::Up, "garage"),
        (KeyCode::Down, "dock"),
    ] {
        let _ = tui.press([code]);
        assert_eq!(selected(&tui), expected, "after {code:?}");
    }
    let _ = tui.type_keys("2");
    assert!(tui.view(noon())[0].contains("dock"));
    let _ = tui.type_keys("k");
    assert!(tui.view(noon())[0].contains("garage"));
}

#[test]
fn enter_opens_detail_for_the_selected_stream_and_esc_returns() {
    let mut tui = Tui::cameras();
    tui.observe(
        "dock",
        measured(4000.0, 0.1),
        noon() - Duration::from_secs(75),
    );
    let _ = tui.type_keys("j");
    let _ = tui.press([KeyCode::Enter]);

    let screen = tui.view(noon());
    assert!(
        screen[0].starts_with(" dock   rtsp://cam-2/live"),
        "{}",
        screen[0]
    );
    assert!(
        screen[0].trim_end().ends_with("last 1 observations"),
        "{}",
        screen[0]
    );
    assert_eq!(screen[1].trim_end(), " ● healthy   for 1m");
    for heading in [
        " bitrate  4000 kbps   min 4000 kbps   max 4000 kbps",
        " loss     0.1%   min 0.1%   max 0.1%",
        " jitter   2.5 ms   min 2.5 ms   max 2.5 ms",
        " fps      30   min 30   max 30",
    ] {
        assert!(
            screen.iter().any(|line| line.trim_end() == heading),
            "{heading:?} missing from {screen:#?}"
        );
    }

    let _ = tui.press([KeyCode::Esc]);
    let selected = tui.selected(noon());
    assert!(
        selected.len() == 1 && selected[0].contains("dock"),
        "{selected:?}"
    );
}

#[test]
fn detail_gives_the_reason_when_the_latest_observation_has_no_measurement() {
    let mut tui = Tui::cameras();
    tui.observe("lobby", measured(4000.0, 0.1), noon());
    tui.observe(
        "dock",
        Observation::Unreachable(Unreachable::Timeout),
        noon(),
    );
    tui.observe(
        "garage",
        Observation::Unmeasured(Unmeasured::NoPackets),
        noon(),
    );
    let _ = tui.type_keys("2");
    for (status, key) in [
        (" ● healthy   for 0s", 'j'),
        (" ✖ down   for 0s   timed out", 'j'),
        (" ◌ unmeasured   for 0s   no packets", 'j'),
    ] {
        assert_eq!(tui.view(noon())[1].trim_end(), status);
        let _ = tui.press([KeyCode::Char(key)]);
    }
}

/// The newest four cells of each row of the Detail chart of `metric`, top
/// first.
fn plot(screen: &[String], metric: &str) -> Vec<Vec<char>> {
    let heading = screen
        .iter()
        .position(|line| line.starts_with(&format!(" {metric} ")))
        .unwrap();
    let next = screen[heading + 1..]
        .iter()
        .position(|line| line.chars().nth(1).is_some_and(char::is_alphabetic))
        .unwrap();
    // The last row before the next heading is the space between charts.
    screen[heading + 1..heading + next]
        .iter()
        .map(|line| {
            let cells: Vec<char> = line.chars().collect();
            cells[cells.len() - 5..cells.len() - 1].to_vec()
        })
        .collect()
}

/// A measurement of 1000 kbps with this loss and jitter.
fn rough(loss_pct: f64, jitter_ms: f64) -> Observation {
    let Observation::Measured(sample) = measured(1000.0, loss_pct) else {
        unreachable!()
    };
    Observation::Measured(Sample {
        jitter_ms,
        ..sample
    })
}

#[test]
fn detail_scales_loss_and_jitter_to_their_limits_and_clips_nothing_above() {
    let mut tui = Tui::cameras();
    for (loss, jitter) in [(0.0, 3.0), (1.25, 12.5), (2.5, 25.0), (5.0, 100.0)] {
        tui.observe("lobby", rough(loss, jitter), noon());
    }
    let _ = tui.type_keys("2");
    let screen = tui.view(noon());
    // How high each bar reaches, in eighths of a cell, and the chart's height
    // in eighths.
    let reach = |metric: &str| -> (Vec<usize>, usize) {
        let rows = plot(&screen, metric);
        let eighths = |c: char| " ▁▂▃▄▅▆▇█".chars().position(|bar| bar == c).unwrap();
        let reach = (0..4).map(|x| rows.iter().map(|row| eighths(row[x])).sum());
        (reach.collect(), rows.len() * 8)
    };
    // Loss reaches half of loss_down_pct, and a measured zero still draws.
    let (loss, full) = reach("loss");
    assert_eq!(loss, [1, full / 8, full / 4, full / 2]);
    assert!(line(&screen, " loss ").contains("5.0%   min 0.0%   max 5.0%"));
    // Jitter goes past jitter_degraded_ms, so the top is its own peak.
    let (jitter, full) = reach("jitter");
    assert_eq!(jitter[1..], [full / 8, full / 4, full]);
    assert!(line(&screen, " jitter ").contains("100.0 ms   min 3.0 ms   max 100.0 ms"));
}

#[test]
fn detail_charts_put_the_newest_observation_right_and_leave_gaps() {
    let mut tui = Tui::cameras();
    tui.observe("lobby", measured(1000.0, 0.0), noon());
    tui.observe(
        "lobby",
        Observation::Unreachable(Unreachable::Timeout),
        noon(),
    );
    tui.observe("lobby", measured(4000.0, 0.0), noon());
    tui.observe("lobby", measured(2000.0, 0.0), noon());
    let _ = tui.type_keys("2");
    let screen = tui.view(noon());
    let plot = |metric: &str| plot(&screen, metric);
    let heights = |rows: &[Vec<char>]| -> Vec<usize> {
        (0..4)
            .map(|x| rows.iter().filter(|row| row[x] != ' ').count())
            .collect()
    };

    assert!(line(&screen, " bitrate ").contains("2000 kbps   min 1000 kbps   max 4000 kbps"));
    let bitrate = plot("bitrate");
    let [oldest, gap, peak, newest] = heights(&bitrate)[..] else {
        unreachable!()
    };
    assert_eq!(gap, 0, "{bitrate:?}");
    assert_eq!(peak, bitrate.len(), "{bitrate:?}");
    assert!(
        0 < oldest && oldest <= newest && newest < peak,
        "{bitrate:?}"
    );

    let loss = plot("loss");
    assert_eq!(loss.last().unwrap(), &['▁', ' ', '▁', '▁'], "{loss:?}");
    assert_eq!(heights(&loss), [1, 0, 1, 1], "{loss:?}");
}

#[test]
fn detail_says_rtp_streams_have_no_frame_rate() {
    let mut tui = Tui::new(&[
        ("studio-feed", "rtp://239.1.1.1:5004"),
        ("lobby", "rtsp://cam-1/live"),
        ("simulated", "rtp://239.1.1.2:5004"),
    ]);
    tui.observe("studio-feed", sample(900.0, 0.0, None), noon());
    tui.observe("lobby", sample(900.0, 0.0, None), noon());
    tui.observe("simulated", sample(900.0, 0.0, Some(25.0)), noon());
    let _ = tui.type_keys("2");
    let screen = tui.view(noon());
    assert!(
        screen[0].starts_with(" studio-feed   rtp://239.1.1.1:5004"),
        "{}",
        screen[0]
    );
    assert!(line(&screen, " fps").trim_end() == " fps", "{screen:#?}");
    line(&screen, " no frame rate for rtp://");

    let _ = tui.type_keys("j");
    let screen = tui.view(noon());
    assert!(!screen.concat().contains("no frame rate"));
    assert_eq!(
        line(&screen, " fps ").trim_end(),
        " fps      —   min —   max —"
    );

    let _ = tui.type_keys("j");
    let screen = tui.view(noon());
    assert!(!screen.concat().contains("no frame rate"));
    assert_eq!(
        line(&screen, " fps ").trim_end(),
        " fps      25   min 25   max 25"
    );
}

#[test]
fn events_list_changes_newest_first_in_local_time() {
    let mut tui = Tui::cameras();
    let two_days_ago = noon() - Duration::from_secs(2 * 86_400);
    tui.observe("lobby", measured(4000.0, 0.1), two_days_ago);
    tui.observe(
        "lobby",
        measured(4000.0, 0.15),
        noon() - Duration::from_secs(61),
    );
    tui.observe(
        "lobby",
        measured(4000.0, 3.0),
        noon() - Duration::from_secs(60),
    );
    tui.observe(
        "dock",
        Observation::Unreachable(Unreachable::Timeout),
        noon(),
    );
    let _ = tui.type_keys("3");

    let buffer = tui.view_buffer(noon());
    let screen = lines(&buffer);
    assert_eq!(
        rows(&screen, "TIME"),
        [
            "13:05:06 dock unknown -> down timed out",
            "13:04:06 lobby healthy -> degraded bitrate=4000kbps loss=3.00% jitter=2.5ms fps=30.0",
            "2026-11-26 13:05:06 lobby unknown -> healthy bitrate=4000kbps loss=0.10% jitter=2.5ms fps=30.0",
        ]
    );
    assert_eq!(screen[0].split_whitespace().next(), Some("TIME"));
    for (change, style) in [
        ("unknown -> down", (Color::Red, Modifier::empty())),
        ("healthy -> degraded", (Color::Yellow, Modifier::empty())),
        ("unknown -> healthy", (Color::Reset, Modifier::DIM)),
    ] {
        let y = screen
            .iter()
            .position(|line| line.contains(change))
            .unwrap();
        let cells = styles(&buffer, y as u16, 0);
        assert!(
            cells.iter().all(|&cell| cell == style),
            "{change}: {cells:?}"
        );
    }
}

#[test]
fn events_decide_today_in_the_shown_zone() {
    // 2026-11-27T20:00:00Z is the evening before in UTC, and 05:00 on the
    // same day as now in Seoul.
    let evening = noon() - Duration::from_secs(8 * 3600 + 5 * 60 + 6);
    let mut tui = Tui::cameras();
    tui.observe("lobby", measured(4000.0, 0.1), evening);
    let _ = tui.type_keys("3");
    assert!(rows(&tui.view(noon()), "TIME")[0].starts_with("05:00:00 lobby"));

    tui.zone = TimeZone::unknown();
    let screen = tui.view(noon());
    assert!(screen[0].starts_with("   TIME (UTC)"), "{}", screen[0]);
    assert!(rows(&screen, "TIME")[0].starts_with("2026-11-27 20:00:00 lobby"));
}

#[test]
fn events_without_changes_say_so() {
    let mut tui = Tui::cameras();
    let _ = tui.type_keys("3");
    assert_eq!(tui.view(noon())[0].trim_end(), " no health changes yet");
}

/// Thirty changes on lobby, one a second, the newest at 13:04:35.
fn thirty_changes() -> Tui {
    let mut tui = Tui::cameras();
    for i in 0..30 {
        let loss = if i % 2 == 0 { 0.1 } else { 3.0 };
        tui.observe(
            "lobby",
            measured(4000.0, loss),
            noon() - Duration::from_secs(60 - i),
        );
    }
    let _ = tui.type_keys("3");
    tui
}

fn top_event(tui: &Tui) -> String {
    rows(&tui.view(noon()), "TIME")[0][..8].to_owned()
}

#[test]
fn up_and_down_scroll_the_events_and_stop_at_the_ends() {
    let mut tui = thirty_changes();
    let visible = tui.view(noon()).len() - 1;
    assert_eq!(rows(&tui.view(noon()), "TIME").len(), visible);
    for (keys, top) in [
        ("", "13:04:35"),
        ("jjj", "13:04:32"),
        ("k", "13:04:33"),
        ("kkkkkkkkkk", "13:04:35"),
    ] {
        let _ = tui.type_keys(keys);
        assert_eq!(top_event(&tui), top, "after {keys:?}");
    }
    let _ = tui.type_keys(&"j".repeat(100));
    assert_eq!(
        rows(&tui.view(noon()), "TIME"),
        ["13:04:06 lobby unknown -> healthy bitrate=4000kbps loss=0.10% jitter=2.5ms fps=30.0"]
    );
}

#[test]
fn a_new_change_keeps_a_scrolled_events_view_in_place() {
    let mut tui = thirty_changes();
    let at = |second: u64| noon() - Duration::from_secs(10 - second);
    tui.observe("lobby", measured(4000.0, 0.1), at(0));
    assert_eq!(top_event(&tui), "13:04:56");

    let _ = tui.type_keys("jj");
    assert_eq!(top_event(&tui), "13:04:34");
    tui.observe("lobby", measured(4000.0, 3.0), at(1));
    tui.observe("lobby", measured(4000.0, 3.5), at(2));
    tui.observe("lobby", measured(4000.0, 0.1), at(3));
    assert_eq!(top_event(&tui), "13:04:34");
    let border = tui.border(noon());
    assert!(border.ends_with(" 4 newer changes above ─╮"), "{border}");
    for top in ["13:04:35", "13:04:56", "13:04:57", "13:04:59", "13:04:59"] {
        let _ = tui.type_keys("k");
        assert_eq!(top_event(&tui), top);
    }
}

#[test]
fn selecting_the_events_view_starts_at_the_newest_change() {
    let mut tui = thirty_changes();
    let _ = tui.type_keys("j");
    let border = tui.border(noon());
    assert!(border.ends_with(" 1 newer change above ─╮"), "{border}");
    let _ = tui.type_keys("jj3");
    assert_eq!(top_event(&tui), "13:04:35");
    assert!(!tui.border(noon()).contains("above"));

    let _ = tui.type_keys("jj2");
    let _ = tui.press([KeyCode::Tab]);
    assert_eq!(top_event(&tui), "13:04:35");
}

#[test]
fn detail_names_a_url_named_stream_once() {
    let mut tui = Tui::with([StreamSpec::from_url("rtp://239.1.1.1:5004")]);
    let _ = tui.type_keys("2");
    let title = tui.view(noon())[0].clone();
    assert_eq!(title.matches("rtp://239.1.1.1:5004").count(), 1, "{title}");
}

#[test]
fn detail_draws_a_healthy_stream_dim_and_a_problem_in_its_colour() {
    let mut tui = site();
    let _ = tui.type_keys("2");
    for (keys, name, style) in [
        ("", "lobby", (Color::Yellow, Modifier::empty())),
        ("j", "parking-north", (Color::Reset, Modifier::DIM)),
        ("jjjj", "studio-feed", (Color::Red, Modifier::empty())),
    ] {
        let _ = tui.type_keys(keys);
        let buffer = tui.view_buffer(noon());
        let screen = lines(&buffer);
        assert!(
            screen[0].starts_with(&format!(" {name}   ")),
            "{}",
            screen[0]
        );
        assert_eq!(
            (buffer[(1, 0)].fg, buffer[(1, 0)].modifier),
            (Color::Reset, Modifier::BOLD)
        );
        let status = styles(&buffer, 1, 0);
        assert!(
            status.iter().all(|&cell| cell == style),
            "{name}: {status:?}"
        );
        let bars = screen
            .iter()
            .position(|line| line.starts_with(" bitrate "))
            .unwrap()
            + 1;
        let plot = styles(&buffer, bars as u16, 0);
        assert!(
            !plot.is_empty() && plot.iter().all(|&cell| cell == style),
            "{name}: {plot:?}"
        );
    }
}

#[test]
fn detail_cuts_a_long_title_before_the_observation_count() {
    let long = "warehouse-east-loading-dock-camera-07-north-gate";
    let mut tui = Tui::new(&[(long, "rtsp://cam-7/live")]);
    // The view is 80 cells wide inside the panel's borders and space.
    tui.width = 83;
    tui.observe(long, measured(900.0, 0.0), noon());
    let _ = tui.type_keys("2");
    let title = tui.view(noon())[0].trim_end().to_owned();
    assert_eq!(title, format!(" {long}   rtsp:…  last 1 observations"));
}

/// The bottom line: the help line, or the prompt in its place.
fn bottom(tui: &Tui) -> String {
    tui.screen(noon()).last().unwrap().trim_end().to_owned()
}

const ADD_HINT: &str = "   enter add   esc cancel";

#[test]
fn a_opens_the_add_line_and_enter_adds_and_selects_the_stream() {
    let mut tui = Tui::cameras();
    tui.width = 140;
    let _ = tui.type_keys("a");
    assert_eq!(bottom(&tui), format!(" add stream: {ADD_HINT}"));
    assert!(
        tui.type_keys("rtp://239.1.1.9:5004 studio quad")
            .is_continue()
    );
    assert_eq!(
        bottom(&tui),
        format!(" add stream: rtp://239.1.1.9:5004 studio quad{ADD_HINT}")
    );

    let _ = tui.press([KeyCode::Enter]);
    let counts = tui.counts(noon());
    assert!(counts.contains("4 streams"), "{counts}");
    assert!(bottom(&tui).starts_with(HELP));
    let screen = tui.view(noon());
    assert_eq!(
        column(&screen, "NAME", 11),
        ["lobby", "dock", "garage", "studio quad"]
    );
    assert_eq!(figures(&screen, "FOR", 6), ["—", "—", "—", "0s"]);
    let selected = tui.selected(noon());
    assert!(
        selected.len() == 1
            && selected[0].contains("? unknown")
            && selected[0].contains("studio quad")
            && selected[0].contains("rtp://239.1.1.9"),
        "{selected:?}"
    );

    assert!(
        tui.tick(noon())
            .contains(&"rtp://239.1.1.9:5004".to_owned())
    );
    assert!(line(&tui.view(noon()), "studio quad").contains("● healthy"));
}

#[test]
fn esc_or_enter_on_an_empty_line_closes_the_add_line_without_adding() {
    let mut tui = Tui::cameras();
    let _ = tui.type_keys("artp://239.1.1.9:5004");
    assert!(tui.press([KeyCode::Esc]).is_continue());
    assert!(tui.counts(noon()).contains("3 streams"));
    assert!(bottom(&tui).starts_with(HELP));
    assert_eq!(tui.tick(noon()).len(), 3);

    let _ = tui.type_keys("a");
    assert_eq!(bottom(&tui), format!(" add stream: {ADD_HINT}"));
    let _ = tui.type_keys("  ");
    let _ = tui.press([KeyCode::Enter]);
    assert!(bottom(&tui).starts_with(HELP));
    assert!(tui.counts(noon()).contains("3 streams"));
}

#[test]
fn the_add_line_takes_every_key_but_ctrl_c() {
    let mut tui = Tui::cameras();
    let _ = tui.type_keys("a");
    assert!(tui.type_keys("q123sjkadpy").is_continue());
    let _ = tui.press([
        KeyCode::Backspace,
        KeyCode::Backspace,
        KeyCode::Tab,
        KeyCode::Down,
    ]);
    assert_eq!(bottom(&tui), format!(" add stream: q123sjkad{ADD_HINT}"));
    assert!(tui.border(noon()).contains("by config order"));

    let ctrl_c = KeyEvent::new(KeyCode::Char('c'), KeyModifiers::CONTROL);
    assert!(tui.key(ctrl_c).is_break());
}

#[test]
fn the_add_line_hides_the_password_while_it_is_typed() {
    let mut tui = Tui::cameras();
    let _ = tui.type_keys("a");
    let input = "rtsp://admin:hunter2@cam-9/live yard";
    let password = 13..20;
    for (at, c) in input.char_indices() {
        let _ = tui.type_keys(&c.to_string());
        let shown: String = input[..=at]
            .char_indices()
            .map(|(i, c)| if password.contains(&i) { '•' } else { c })
            .collect();
        assert_eq!(bottom(&tui), format!(" add stream: {shown}{ADD_HINT}"));
    }
    assert_eq!(
        bottom(&tui),
        format!(" add stream: rtsp://admin:•••••••@cam-9/live yard{ADD_HINT}")
    );

    let _ = tui.press([KeyCode::Enter]);
    assert!(line(&tui.view(noon()), "yard").contains("rtsp://cam-9/live"));
    for view in ['1', '2', '3', '4'] {
        let _ = tui.type_keys(&view.to_string());
        let screen = tui.screen(noon()).concat();
        assert!(!screen.contains("hunter2"), "view {view}: {screen}");
    }
}

#[test]
fn the_add_line_hides_the_password_of_a_malformed_url() {
    let mut tui = Tui::cameras();
    tui.width = 140;
    let _ = tui.type_keys("aadmin:secret@cam-9/live");
    assert_eq!(
        bottom(&tui),
        format!(" add stream: admin:••••••@cam-9/live{ADD_HINT}")
    );
    let _ = tui.press([KeyCode::Enter]);
    assert_eq!(
        bottom(&tui),
        " add stream: admin:••••••@cam-9/live   invalid stream URL ***@cam-9/live: \
         URL must start with rtsp://, rtsps:// or rtp://"
    );

    let _ = tui.press([KeyCode::Esc]);
    let _ = tui.type_keys("artsp://admin:pa/ss@cam-9/live yard");
    assert_eq!(
        bottom(&tui),
        format!(" add stream: rtsp://admin:•••••@cam-9/live yard{ADD_HINT}")
    );
    let _ = tui.press([KeyCode::Enter]);
    assert!(line(&tui.view(noon()), "yard").contains("rtsp://cam-9/live"));
    for view in ['1', '2', '3', '4'] {
        let _ = tui.type_keys(&view.to_string());
        let screen = tui.screen(noon()).concat();
        assert!(!screen.contains("pa/ss"), "view {view}: {screen}");
    }
}

#[test]
fn the_add_line_shows_a_port_once_it_cannot_be_a_password() {
    let mut tui = Tui::cameras();
    let _ = tui.type_keys("artsp://cam-9:8554");
    assert_eq!(
        bottom(&tui),
        format!(" add stream: rtsp://cam-9:••••{ADD_HINT}")
    );
    let _ = tui.type_keys("/live");
    assert_eq!(
        bottom(&tui),
        format!(" add stream: rtsp://cam-9:8554/live{ADD_HINT}")
    );

    for url in ["rtp://127.0.0.1:5004", "rtp://[ff02::1]:5004"] {
        let _ = tui.press([KeyCode::Esc]);
        let _ = tui.type_keys("a");
        for (at, c) in url.char_indices() {
            let _ = tui.type_keys(&c.to_string());
            assert_eq!(
                bottom(&tui),
                format!(" add stream: {}{ADD_HINT}", &url[..=at])
            );
        }
    }
}

#[test]
fn the_add_line_says_why_a_stream_cannot_be_added() {
    for (input, shown, error) in [
        (
            "cam-9/live",
            "cam-9/live",
            "invalid stream URL cam-9/live: URL must start with rtsp://, rtsps:// or rtp://",
        ),
        (
            "rtp://localhost:5004",
            "rtp://localhost:5004",
            "rtp://localhost:5004: rtp:// needs the IP address to listen on, such as a multicast group or 0.0.0.0",
        ),
        (
            "rtsp://viewer:pw@cam-2/live dock again",
            "rtsp://viewer:••@cam-2/live dock again",
            "rtsp://cam-2/live is already monitored",
        ),
    ] {
        let mut tui = Tui::cameras();
        tui.width = 140;
        let _ = tui.type_keys("a");
        let _ = tui.type_keys(input);
        let _ = tui.press([KeyCode::Enter]);

        let buffer = tui.buffer(noon());
        let screen = lines(&buffer);
        let last = screen.last().unwrap();
        assert_eq!(last.trim_end(), format!(" add stream: {shown}   {error}"));
        let x = last[..last.find(error).unwrap()].chars().count() as u16;
        assert_eq!(buffer[(x, 23)].fg, Color::Red, "{error}");
        let counts = tui.counts(noon());
        assert!(counts.contains("3 streams"), "{input}: {counts}");
        assert_eq!(tui.tick(noon()).len(), 3, "{input}");

        let _ = tui.press([KeyCode::Backspace]);
        let edited = &shown[..shown.len() - 1];
        assert_eq!(bottom(&tui), format!(" add stream: {edited}{ADD_HINT}"));
    }
}

#[test]
fn a_stream_that_accepts_any_certificate_says_so() {
    let mut tui = Tui::cameras();
    tui.width = 150;
    let specs: Vec<StreamSpec> = tui
        .monitor
        .streams()
        .iter()
        .map(|s| s.spec.clone())
        .collect();
    tui.source = Source::demo(&specs, Duration::ZERO, defaults(false));
    for input in ["rtsps://cam-8/live yard", "rtsp://cam-9/live gate"] {
        let _ = tui.type_keys("a");
        let _ = tui.type_keys(input);
        let _ = tui.press([KeyCode::Enter]);
    }
    assert_eq!(
        column(&tui.view(noon()), "INFO", 40),
        [
            "rtsp://cam-1/live",
            "rtsp://cam-2/live",
            "rtsp://cam-3/live",
            "TLS unverified  rtsps://cam-8/live",
            "rtsp://cam-9/live",
        ]
    );

    tui.observe(
        "yard",
        Observation::Unreachable(Unreachable::ConnectFailed),
        noon(),
    );
    let screen = tui.view(noon());
    assert_eq!(
        column(&screen, "INFO", 40)[3],
        "TLS unverified  connection failed"
    );

    let _ = tui.type_keys("k2");
    let buffer = tui.view_buffer(noon());
    let screen = lines(&buffer);
    assert_eq!(
        screen[1].trim_end(),
        " ✖ down   for 0s   connection failed   TLS unverified"
    );
    assert_eq!(style_at(&buffer, 1, "TLS").0, Color::Yellow);
    let _ = tui.type_keys("j");
    assert!(!tui.view(noon())[1].contains("TLS"));
}

#[test]
fn d_asks_before_removing_the_selected_stream() {
    let mut tui = Tui::cameras();
    tui.tick(noon());
    let _ = tui.type_keys("jd");
    assert_eq!(bottom(&tui), " remove dock? y/n");
    for answer in [KeyCode::Char('n'), KeyCode::Esc, KeyCode::Char('q')] {
        assert!(tui.press([answer]).is_continue(), "{answer:?}");
        assert!(bottom(&tui).starts_with(HELP), "{answer:?}");
        assert!(tui.counts(noon()).contains("3 streams"), "{answer:?}");
        let _ = tui.type_keys("d");
    }

    let _ = tui.type_keys("y");
    let counts = tui.counts(noon());
    assert!(counts.contains("2 streams"), "{counts}");
    assert_eq!(column(&tui.view(noon()), "NAME", 6), ["lobby", "garage"]);
    let selected = tui.selected(noon());
    assert!(
        selected.len() == 1 && selected[0].contains("garage"),
        "{selected:?}"
    );
    assert_eq!(tui.tick(noon()), ["rtsp://cam-1/live", "rtsp://cam-3/live"]);

    let _ = tui.type_keys("3");
    let events = rows(&tui.view(noon()), "TIME");
    assert!(
        events
            .iter()
            .any(|row| row.starts_with("13:05:06 rtsp://cam-2/live unknown -> healthy ")),
        "{events:#?}"
    );
}

#[test]
fn removing_the_last_listed_stream_selects_the_one_above() {
    let mut tui = Tui::cameras();
    let _ = tui.type_keys("jjdy");
    let selected = tui.selected(noon());
    assert!(
        selected.len() == 1 && selected[0].contains("dock"),
        "{selected:?}"
    );

    let _ = tui.type_keys("dydy");
    assert!(tui.counts(noon()).contains("0 streams"));
    assert!(tui.type_keys("dpjk").is_continue());
    assert!(bottom(&tui).starts_with(HELP));
    let _ = tui.type_keys("2");
    assert!(tui.counts(noon()).contains("0 streams"));
}

#[test]
fn p_pauses_the_selected_stream_until_p_resumes_it() {
    let mut tui = Tui::cameras();
    tui.tick(noon() - Duration::from_secs(90));
    let _ = tui.type_keys("jp");

    let later = noon() + Duration::from_secs(75);
    let counts = tui.counts(later);
    assert!(
        counts.contains("2 healthy") && counts.contains("1 paused"),
        "{counts}"
    );
    let buffer = tui.view_buffer(later);
    let screen = lines(&buffer);
    assert!(line(&screen, "dock").contains("⏸ paused"));
    assert_eq!(figures(&screen, "FOR", 6), ["2m", "1m", "2m"]);
    for (title, width) in [("BITRATE", 10), ("LOSS", 6), ("JITTER", 8), ("FPS", 3)] {
        assert_eq!(figures(&screen, title, width)[1], "—", "{title}");
    }
    assert_eq!(column(&screen, "INFO", 20)[1], "rtsp://cam-2/live");
    let header = screen
        .iter()
        .position(|l| l.starts_with("   NAME"))
        .unwrap();
    let name_x = screen[header].find("NAME").unwrap() as u16;
    let y = screen.iter().position(|l| l.contains("dock")).unwrap() as u16;
    assert_eq!(buffer[(name_x, y)].fg, Color::DarkGray);
    assert_eq!(buffer[(name_x, y - 1)].fg, Color::Reset);

    assert_eq!(tui.tick(noon()), ["rtsp://cam-1/live", "rtsp://cam-3/live"]);
    tui.observe(
        "dock",
        Observation::Unreachable(Unreachable::Timeout),
        noon(),
    );
    let _ = tui.type_keys("2");
    let screen = tui.view(later);
    assert_eq!(screen[1].trim_end(), " ⏸ paused   for 1m");
    assert!(screen[0].trim_end().ends_with("last 1 observations"));

    let _ = tui.type_keys("1p");
    assert!(line(&tui.view(noon()), "dock").contains("? unknown"));
    assert_eq!(tui.tick(noon()).len(), 3);
    assert!(line(&tui.view(noon()), "dock").contains("● healthy"));

    let _ = tui.type_keys("3");
    let events = rows(&tui.view(noon()), "TIME");
    assert!(
        events[0].starts_with("13:05:06 dock unknown -> healthy "),
        "{events:#?}"
    );
    assert_eq!(
        events[1..3],
        [
            "13:05:06 dock paused -> unknown operator",
            "13:05:06 dock healthy -> paused operator",
        ]
    );
}

#[test]
fn a_resumed_stream_shows_no_values_until_it_is_observed_again() {
    let mut tui = Tui::cameras();
    tui.observe("dock", sample(1200.0, 0.4, Some(25.0)), noon());
    let _ = tui.type_keys("jpp");

    let screen = tui.view(noon());
    assert!(line(&screen, "dock").contains("? unknown"));
    for (title, width) in [("BITRATE", 10), ("LOSS", 6), ("JITTER", 8), ("FPS", 3)] {
        assert_eq!(figures(&screen, title, width)[1], "—", "{title}");
    }

    tui.observe("dock", sample(900.0, 0.0, Some(30.0)), noon());
    let screen = tui.view(noon());
    assert_eq!(figures(&screen, "BITRATE", 10)[1], "900 kbps");
}

#[test]
fn detail_headings_of_a_resumed_stream_show_no_latest_value_until_it_is_observed_again() {
    let mut tui = Tui::cameras();
    tui.observe("dock", sample(1200.0, 0.4, Some(25.0)), noon());
    let _ = tui.type_keys("jpp2");

    let screen = tui.view(noon());
    assert_eq!(screen[1].trim_end(), " ? unknown   for 0s");
    assert_eq!(
        line(&screen, " bitrate ").trim_end(),
        " bitrate  —   min 1200 kbps   max 1200 kbps"
    );

    tui.observe("dock", sample(900.0, 0.0, Some(30.0)), noon());
    let screen = tui.view(noon());
    assert_eq!(
        line(&screen, " bitrate ").trim_end(),
        " bitrate  900 kbps   min 900 kbps   max 1200 kbps"
    );
}

#[test]
fn health_sort_lists_paused_streams_after_healthy_ones() {
    let mut tui = Tui::new(&[
        ("attic", "rtsp://cam-a/live"),
        ("yard", "rtsp://cam-y/live"),
        ("basement", "rtsp://cam-b/live"),
    ]);
    tui.observe("attic", measured(4000.0, 0.1), noon());
    tui.observe("yard", measured(4000.0, 0.1), noon());
    tui.observe(
        "basement",
        Observation::Unreachable(Unreachable::Timeout),
        noon(),
    );
    let _ = tui.type_keys("ps");
    assert_eq!(
        column(&tui.view(noon()), "NAME", 8),
        ["basement", "yard", "attic"]
    );
}

#[test]
fn add_remove_and_pause_belong_to_the_streams_view() {
    for view in ['2', '3', '4'] {
        let mut tui = Tui::cameras();
        let _ = tui.type_keys(&format!("{view}adp"));
        let counts = tui.counts(noon());
        assert!(counts.contains("3 streams"), "{counts}");
        assert!(!counts.contains("paused"), "{counts}");
        assert!(bottom(&tui).starts_with(HELP), "view {view}");
    }
}

#[test]
fn the_selection_stays_on_its_stream_while_the_api_changes_streams() {
    let mut tui = Tui::cameras();
    let _ = tui.type_keys("jj");
    let body = r#"{"url": "rtsp://cam-4/live", "name": "yard"}"#;
    assert_eq!(tui.api("POST", "/v1/streams", body), 201);
    assert_eq!(
        tui.api("DELETE", "/v1/streams/rtsp%3A%2F%2Fcam-1%2Flive", ""),
        204
    );
    let screen = tui.view(noon());
    assert_eq!(column(&screen, "NAME", 6), ["dock", "garage", "yard"]);
    let selected = tui.selected(noon());
    assert!(
        selected.len() == 1 && selected[0].contains("garage"),
        "{selected:?}"
    );

    let _ = tui.type_keys("d");
    assert_eq!(bottom(&tui), " remove garage? y/n");
    assert_eq!(
        tui.api("DELETE", "/v1/streams/rtsp%3A%2F%2Fcam-3%2Flive", ""),
        204
    );
    assert!(bottom(&tui).starts_with(HELP), "{}", bottom(&tui));
    let selected = tui.selected(noon());
    assert!(
        selected.len() == 1 && selected[0].contains("yard"),
        "{selected:?}"
    );
    let _ = tui.type_keys("y");
    assert!(tui.counts(noon()).contains("2 streams"));
}

#[test]
fn an_api_pause_keeps_a_scrolled_events_view_in_place() {
    let mut tui = thirty_changes();
    let _ = tui.type_keys("jj");
    assert_eq!(top_event(&tui), "13:04:33");
    let pause = "/v1/streams/rtsp%3A%2F%2Fcam-2%2Flive/pause";
    assert_eq!(tui.api("POST", pause, ""), 200);
    assert_eq!(top_event(&tui), "13:04:33");
    let border = tui.border(noon());
    assert!(border.ends_with(" 3 newer changes above ─╮"), "{border}");
    let _ = tui.type_keys("3");
    assert_eq!(
        rows(&tui.view(noon()), "TIME")[0],
        "13:05:06 dock unknown -> paused operator"
    );
}

fn before(seconds: u64) -> SystemTime {
    noon() - Duration::from_secs(seconds)
}

fn after(seconds: u64) -> SystemTime {
    noon() + Duration::from_secs(seconds)
}

/// The first word of each row under the header that starts with `NAME`.
fn names(screen: &[String]) -> Vec<String> {
    rows(screen, "NAME")
        .iter()
        .map(|row| row.split(' ').next().unwrap().to_owned())
        .collect()
}

#[test]
fn history_view_lists_each_stream_in_the_streams_order_and_selection() {
    let mut tui = Tui::cameras();
    tui.record_history(before(60));
    tui.observe("lobby", measured(4000.0, 0.1), before(59));
    tui.observe(
        "lobby",
        Observation::Unreachable(Unreachable::Timeout),
        before(50),
    );
    tui.observe("lobby", measured(4000.0, 0.1), before(35));
    tui.observe(
        "dock",
        Observation::Unmeasured(Unmeasured::NoPackets),
        before(40),
    );
    let _ = tui.type_keys("4");
    tui.history_read(noon());

    let border = tui.border(noon());
    assert!(border.ends_with(" as of 13:05:06 ─╮"), "{border}");
    let buffer = tui.view_buffer(noon());
    let screen = lines(&buffer);
    assert_eq!(
        screen[0].split_whitespace().collect::<Vec<_>>().join(" "),
        "NAME 24H DOWN 24H INCIDENTS 7D DOWN 7D INCIDENTS 30D DOWN 30D INCIDENTS LAST INCIDENT"
    );
    assert_eq!(
        rows(&screen, "NAME"),
        [
            "lobby 15s 1 15s 1 15s 1 13:04:16",
            "dock 40s 1 40s 1 40s 1 13:04:26",
            "garage 0s 0 0s 0 0s 0 —",
        ]
    );
    let selected = tui.selected(noon());
    assert!(
        selected.len() == 1 && selected[0].contains("lobby"),
        "{selected:?}"
    );
    let style = |name: &str, text: &str| {
        let y = row_of(&screen, name);
        let line = &screen[usize::from(y)];
        let x = line[..line.find(text).unwrap()].chars().count();
        let cell = &buffer[(x as u16, y)];
        (cell.fg, cell.modifier)
    };
    assert_eq!(style("lobby", "lobby"), (Color::Reset, Modifier::BOLD));
    assert_eq!(style("lobby", "15s"), (Color::Reset, Modifier::empty()));
    assert_eq!(style("dock", "dock"), (Color::Reset, Modifier::empty()));
    assert_eq!(style("dock", "40s"), (Color::Reset, Modifier::empty()));
    assert_eq!(style("garage", "garage"), (Color::Reset, Modifier::DIM));
    let garage = styles(&buffer, row_of(&screen, "garage"), 0);
    assert!(
        garage
            .iter()
            .all(|&cell| cell == (Color::Reset, Modifier::DIM))
    );

    let _ = tui.type_keys("1sk4");
    assert_eq!(names(&tui.view(noon())), ["dock", "garage", "lobby"]);
    let selected = tui.selected(noon());
    assert!(
        selected.len() == 1 && selected[0].contains("garage"),
        "{selected:?}"
    );
    let _ = tui.type_keys("k1");
    let selected = tui.selected(noon());
    assert!(
        selected.len() == 1 && selected[0].contains("dock"),
        "{selected:?}"
    );
}

/// The column titles of the view's table, as one line.
fn titles(screen: &[String]) -> String {
    let (header, _) = table(screen, "NAME");
    header.split_whitespace().collect::<Vec<_>>().join(" ")
}

#[test]
fn history_leaves_out_the_columns_every_stream_leaves_at_zero() {
    let mut tui = Tui::cameras();
    tui.width = 108;
    tui.record_history(before(60));
    let _ = tui.type_keys("4");

    // With nothing recorded against any stream, every number column reads
    // zero, which is a screen of nothing. The border says what the columns
    // would have said.
    let screen = tui.history_read(noon());
    assert_eq!(titles(&screen), "NAME");
    assert_eq!(rows(&screen, "NAME"), ["lobby", "dock", "garage"]);
    let border = tui.border(noon());
    assert!(
        border.ends_with(" no downtime or incident in 30D ─ as of 13:05:06 ─╮"),
        "{border}"
    );

    // A degraded stream is an incident with no downtime, so the incident
    // columns come back and the downtime ones stay out.
    tui.observe("lobby", measured(4000.0, 3.0), after(1));
    let _ = tui.type_keys("14");
    let screen = tui.history_read(after(2));
    assert_eq!(
        titles(&screen),
        "NAME 24H INCIDENTS 7D INCIDENTS 30D INCIDENTS LAST INCIDENT"
    );
    assert_eq!(
        rows(&screen, "NAME"),
        ["lobby 1 1 1 13:05:07", "dock 0 0 0 —", "garage 0 0 0 —"]
    );
    let border = tui.border(after(2));
    assert!(
        border.ends_with(" no downtime in 30D ─ as of 13:05:08 ─╮"),
        "{border}"
    );

    // Downtime of its own brings every column back, and the border says
    // only how far the numbers reach.
    tui.observe(
        "lobby",
        Observation::Unreachable(Unreachable::Timeout),
        after(3),
    );
    let _ = tui.type_keys("14");
    let screen = tui.history_read(after(10));
    assert_eq!(
        titles(&screen),
        "NAME 24H DOWN 24H INCIDENTS 7D DOWN 7D INCIDENTS 30D DOWN 30D INCIDENTS LAST INCIDENT"
    );
    assert_eq!(rows(&screen, "NAME")[0], "lobby 7s 1 7s 1 7s 1 13:05:07");
    let border = tui.border(after(10));
    assert!(border.ends_with(" as of 13:05:16 ─╮"), "{border}");
}

#[test]
fn history_names_the_window_whose_columns_it_left_out() {
    let mut tui = Tui::cameras();
    tui.width = 108;
    tui.record_history(before(4 * 86_400));
    tui.observe("lobby", measured(4000.0, 0.1), before(4 * 86_400));
    tui.observe(
        "lobby",
        Observation::Unreachable(Unreachable::Timeout),
        before(3 * 86_400),
    );
    tui.observe("lobby", measured(4000.0, 0.1), before(3 * 86_400 - 60));
    let _ = tui.type_keys("4");

    // The incident is three days old, so the day's columns say nothing
    // while the week's and the month's hold it.
    let screen = tui.history_read(noon());
    assert_eq!(
        titles(&screen),
        "NAME 7D DOWN 7D INCIDENTS 30D DOWN 30D INCIDENTS LAST INCIDENT"
    );
    assert_eq!(
        rows(&screen, "NAME")[0],
        "lobby 1m 1 1m 1 2026-11-25 13:05:06"
    );
    let border = tui.border(noon());
    assert!(
        border.ends_with(" no downtime or incident in 24H ─ as of 13:05:06 ─╮"),
        "{border}"
    );
}

#[test]
fn history_view_shows_dashes_for_a_stream_it_has_not_read_yet() {
    let mut tui = Tui::cameras();
    tui.record_history(before(60));
    let _ = tui.type_keys("4");
    tui.history_read(noon());

    let _ = tui.type_keys("1a");
    let _ = tui.type_keys("rtp://239.1.1.9:5004 yard");
    let _ = tui.press([KeyCode::Enter]);
    let _ = tui.type_keys("4");
    // A stream maek has not read keeps every column, since nothing read is
    // not a zero, and the border claims nothing about the streams.
    let screen = tui.view(noon());
    assert_eq!(
        titles(&screen),
        "NAME 24H DOWN 24H INCIDENTS 7D DOWN 7D INCIDENTS 30D DOWN 30D INCIDENTS LAST INCIDENT"
    );
    assert_eq!(rows(&screen, "NAME")[3], "yard — — — — — — —");
    let border = tui.border(noon());
    assert!(border.ends_with(" as of 13:05:06 ─╮"), "{border}");
    // Once it is read and found quiet like the rest, the columns go.
    let screen = tui.history_read(after(1));
    assert_eq!(titles(&screen), "NAME");
    assert_eq!(rows(&screen, "NAME")[3], "yard");
}

#[test]
fn history_view_reads_when_opened_and_every_five_seconds_while_open() {
    let mut tui = Tui::cameras();
    tui.record_history(noon());
    tui.observe("lobby", measured(4000.0, 0.1), noon());
    let _ = tui.type_keys("4");
    let lobby = |screen: Vec<String>| rows(&screen, "NAME")[0].clone();
    assert_eq!(lobby(tui.history_read(noon())), "lobby");

    tui.observe(
        "lobby",
        Observation::Unreachable(Unreachable::Timeout),
        after(1),
    );
    for _ in 0..10 {
        tui.history_tick(after(4));
        std::thread::sleep(Duration::from_millis(5));
    }
    assert_eq!(tui.ui.past.as_of(), Some(noon()));
    assert_eq!(
        lobby(tui.history_read(after(5))),
        "lobby 4s 1 4s 1 4s 1 13:05:07"
    );

    let _ = tui.type_keys("14");
    assert_eq!(
        lobby(tui.history_read(after(6))),
        "lobby 5s 1 5s 1 5s 1 13:05:07"
    );

    let _ = tui.type_keys("1");
    for _ in 0..10 {
        tui.history_tick(after(30));
        std::thread::sleep(Duration::from_millis(5));
    }
    assert_eq!(tui.ui.past.as_of(), Some(after(6)));
}

#[test]
fn history_view_says_how_to_turn_history_on_or_why_it_has_nothing() {
    let mut tui = Tui::cameras();
    let _ = tui.type_keys("4");
    tui.history_tick(noon());
    assert_eq!(
        tui.view(noon())[0].trim_end(),
        " history is off: start maek without --no-history or history = false to record it"
    );

    let mut tui = Tui::cameras();
    tui.record_history(noon());
    let _ = tui.type_keys("4");
    assert_eq!(tui.view(noon())[0].trim_end(), " reading the history…");

    let mut tui = Tui::cameras();
    tui.history = HistoryWriter::start(Target::File(None), noon());
    let _ = tui.type_keys("4");
    tui.history_tick(noon());
    tui.history_tick(noon());
    let buffer = tui.view_buffer(noon());
    assert_eq!(
        lines(&buffer)[0].trim_end(),
        " history is off: neither XDG_STATE_HOME nor HOME is set"
    );
    assert_eq!(buffer[(1, 0)].fg, Color::Red);
}

fn failing(origin: &str, reasons: &[&str]) -> Delivery {
    let mut delivery = Delivery::new(origin.into());
    for reason in reasons {
        delivery.record(Err((*reason).into()));
    }
    delivery
}

#[test]
fn notices_say_why_history_and_a_capture_stopped_and_which_webhook_fails_in_every_view() {
    let mut tui = Tui::cameras();
    let stopped = "history stopped: cannot open /proc/x/history.sqlite3: No such file or directory (os error 2)";
    let capture = "capture stopped: cannot capture on eth0: The interface went down";
    tui.ui.status = Status {
        history: Recording::Stopped(stopped.into()),
        capture: Some(capture.into()),
        buffer: None,
        webhooks: vec![
            failing("https://hooks.slack.com", &[]),
            failing(
                "http://127.0.0.1:5669",
                &["connection refused", "it answered 500"],
            ),
        ],
    };
    for view in ['1', '2', '3', '4'] {
        let _ = tui.press([KeyCode::Char(view)]);
        let buffer = tui.buffer(noon());
        let screen = lines(&buffer);
        assert_eq!(screen[20].trim_end(), format!(" {stopped}"), "view {view}");
        assert_eq!(screen[21].trim_end(), format!(" {capture}"), "view {view}");
        assert_eq!(
            screen[22].trim_end(),
            " alert to http://127.0.0.1:5669 failed: it answered 500 (2 failed)",
            "view {view}"
        );
        assert!(screen[23].starts_with(HELP), "view {view}");
        for row in 20..23 {
            assert_eq!(buffer[(1, row)].fg, Color::Red, "view {view}");
        }
    }
}

#[test]
fn a_receive_buffer_smaller_than_maek_asks_for_shows_in_red_in_every_view() {
    let mut tui = Tui::cameras();
    tui.width = 140;
    let warning = crate::buffer_warning(maek_core::collect::ReceiveBuffer {
        asked: 4 * 1024 * 1024,
        granted: 212_992,
    });
    tui.ui.status.buffer = warning.clone();
    for view in ['1', '2', '3', '4'] {
        let _ = tui.press([KeyCode::Char(view)]);
        let buffer = tui.buffer(noon());
        assert_eq!(
            lines(&buffer)[22].trim_end(),
            format!(" {}", warning.as_deref().unwrap()),
            "view {view}"
        );
        assert_eq!(buffer[(1, 22)].fg, Color::Red, "view {view}");
    }
}

#[test]
fn an_alert_notice_clears_once_an_alert_to_that_webhook_is_delivered() {
    let mut tui = Tui::cameras();
    let mut webhook = failing("http://127.0.0.1:5669", &["connection refused"]);
    tui.ui.status.webhooks = vec![webhook.clone()];
    assert_eq!(
        tui.screen(noon())[22].trim_end(),
        " alert to http://127.0.0.1:5669 failed: connection refused (1 failed)"
    );

    webhook.record(Ok(()));
    tui.ui.status.webhooks = vec![webhook.clone()];
    let screen = tui.screen(noon()).concat();
    assert!(!screen.contains("alert to"), "{screen}");

    webhook.record(Err("no answer within 5 s".into()));
    tui.ui.status.webhooks = vec![webhook];
    assert_eq!(
        tui.screen(noon())[22].trim_end(),
        " alert to http://127.0.0.1:5669 failed: no answer within 5 s (2 failed)"
    );
}

/// The style of each cell from `x` on in row `y` that draws something.
fn styles(buffer: &Buffer, y: u16, x: u16) -> Vec<(Color, Modifier)> {
    (x..buffer.area.width)
        .map(|x| &buffer[(x, y)])
        .filter(|cell| !cell.symbol().trim().is_empty())
        .map(|cell| (cell.fg, cell.modifier))
        .collect()
}

/// Each cell of `name`'s table row that draws something, as its symbol and
/// its style.
fn row_cells(buffer: &Buffer, name: &str) -> Vec<(String, (Color, Modifier))> {
    let y = row_of(&lines(buffer), name);
    (3..buffer.area.width)
        .map(|x| &buffer[(x, y)])
        .filter(|cell| !cell.symbol().trim().is_empty())
        .map(|cell| (cell.symbol().to_owned(), (cell.fg, cell.modifier)))
        .collect()
}

/// The line of the table row that names `name`.
fn row_of(screen: &[String], name: &str) -> u16 {
    let named = |line: &String| {
        let rest: String = line.chars().skip(3).collect();
        rest.starts_with(&format!("{name} "))
    };
    screen.iter().position(named).unwrap() as u16
}

#[test]
fn the_streams_table_puts_numbers_right_and_space_between_its_column_groups() {
    let mut tui = site();
    tui.width = 108;
    let _ = tui.type_keys("sk");
    let screen = tui.view(noon());
    let rows: Vec<&str> = screen[0..3].iter().map(|line| line.trim_end()).collect();
    assert_eq!(
        rows,
        [
            "   NAME           STATE            FOR       BITRATE    LOSS             JITTER  FPS    TREND",
            "▌  studio-feed    ✖ down           12s     1008 kbps   13.3% ████████    2.5 ms   30    ─",
            "   lobby          ▲ degraded       12s     1211 kbps    3.9% ███░░░░░    2.5 ms   30    ─",
        ]
    );
}

#[test]
fn healthy_rows_recede_and_problem_rows_take_the_colour_of_their_health() {
    let mut tui = Tui::new(&[SITE.as_slice(), &[("attic", "rtsp://cam-a/live")]].concat());
    measure_site(&mut tui);
    tui.observe(
        "parking-north",
        Observation::Unmeasured(Unmeasured::NoPackets),
        noon(),
    );
    let _ = tui.type_keys("jjjjpjj");
    let buffer = tui.view_buffer(noon());
    let screen = lines(&buffer);
    assert!(line(&screen, "attic").contains("? unknown"));
    let dim = (Color::Reset, Modifier::DIM);
    for (name, style) in [
        ("lobby", (Color::Yellow, Modifier::empty())),
        ("parking-north", (Color::Magenta, Modifier::empty())),
        ("parking-south", dim),
        ("loading-dock", dim),
        ("server-room", (Color::DarkGray, Modifier::empty())),
        ("studio-feed", (Color::Red, Modifier::empty())),
    ] {
        // The row wears its health, except the figures it never measured.
        let cells = row_cells(&buffer, name);
        let worn = |(symbol, cell): &(String, (Color, Modifier))| match symbol.as_str() {
            "—" => *cell == dim,
            _ => *cell == style,
        };
        assert!(cells.iter().all(worn), "{name}: {cells:?}");
    }
}

#[test]
fn the_selected_row_has_a_bar_and_a_bold_name_in_the_colour_of_its_health() {
    let mut tui = site();
    for (keys, name, color, rest) in [
        ("", "lobby", Color::Yellow, Modifier::empty()),
        ("j", "parking-north", Color::Reset, Modifier::DIM),
        ("jjjj", "studio-feed", Color::Red, Modifier::empty()),
    ] {
        let _ = tui.type_keys(keys);
        let buffer = tui.view_buffer(noon());
        let screen = lines(&buffer);
        assert_eq!(tui.selected(noon()).len(), 1);
        let y = row_of(&screen, name);
        assert_eq!(buffer[(0, y)].symbol(), "▌", "{name}");
        assert_eq!(buffer[(0, y)].fg, Color::Cyan, "{name}");
        let name_end = 3 + name.len() as u16;
        for x in 3..name_end {
            assert_eq!(
                (buffer[(x, y)].fg, buffer[(x, y)].modifier),
                (color, Modifier::BOLD)
            );
        }
        let others = styles(&buffer, y, name_end);
        assert!(
            others.iter().all(|&cell| cell == (color, rest)),
            "{others:?}"
        );
        let reversed = |cell: &ratatui::buffer::Cell| cell.modifier.contains(Modifier::REVERSED);
        assert!(!buffer.content().iter().any(reversed));
    }
}

/// The style of the first cell of `text` in the row that names `name`.
fn style_of(buffer: &Buffer, name: &str, text: &str) -> (Color, Modifier) {
    let y = row_of(&lines(buffer), name);
    let (fg, _, modifier) = style_at(buffer, usize::from(y), text);
    (fg, modifier)
}

#[test]
fn a_figure_maek_did_not_measure_is_dim_rather_than_its_health_colour() {
    let mut tui = Tui::new(&[
        ("gone", "rtsp://cam-1/live"),
        ("quiet", "rtsp://cam-2/live"),
        ("jittery", "rtsp://cam-3/live"),
        ("held", "rtsp://cam-4/live"),
        ("fresh", "rtsp://cam-5/live"),
    ]);
    tui.width = 108;
    tui.observe("gone", measured(1008.0, 13.3), noon());
    tui.observe(
        "quiet",
        Observation::Unmeasured(Unmeasured::NoPackets),
        noon(),
    );
    tui.observe("jittery", rough(0.0, 100.0), noon());
    tui.observe("held", measured(900.0, 0.1), noon());
    let _ = tui.type_keys("jjjp");
    let buffer = tui.view_buffer(noon());
    let dim = (Color::Reset, Modifier::DIM);

    // A figure the stream measured wears that stream's health, a zero of
    // its own included, since 0.0% loss is health and not an absence.
    assert_eq!(
        style_of(&buffer, "gone", "13.3%"),
        (Color::Red, Modifier::empty())
    );
    assert_eq!(
        style_of(&buffer, "jittery", "0.0%"),
        (Color::Yellow, Modifier::empty())
    );
    // A figure it did not measure says nothing, so it takes no colour at
    // all, however the row it sits in is doing.
    assert_eq!(style_of(&buffer, "quiet", "—"), dim);
    assert_eq!(style_of(&buffer, "held", "—"), dim);
    assert_eq!(style_of(&buffer, "fresh", "—"), dim);
    assert_eq!(
        style_of(&buffer, "quiet", "◌ unmeasured"),
        (Color::Magenta, Modifier::empty())
    );
    assert_eq!(
        style_of(&buffer, "held", "⏸ paused"),
        (Color::DarkGray, Modifier::empty())
    );

    // The Selected stream panel and Detail write their figures the same way.
    let buffer = tui.buffer(noon());
    let panel = lines(&buffer)
        .iter()
        .position(|line| line.contains("loss —"))
        .expect("no unmeasured panel");
    assert_eq!(style_at(&buffer, panel, "—").2, Modifier::DIM);
    let _ = tui.type_keys("2");
    let buffer = tui.view_buffer(noon());
    let heading = lines(&buffer)
        .iter()
        .position(|line| line.starts_with(" bitrate "))
        .unwrap();
    assert_eq!(style_at(&buffer, heading, "—").2, Modifier::DIM);
}

#[test]
fn a_count_of_nothing_is_dim() {
    let mut tui = site();
    tui.width = 108;
    let dim = (Color::Reset, Color::Reset, Modifier::DIM);

    // No alert has been sent yet, which is nothing to report.
    tui.ui.status.webhooks = vec![Delivery::new("https://hooks.slack.com".into())];
    let buffer = tui.buffer(noon());
    assert_eq!(style_at(&buffer, 2, "alerts 0 sent"), dim);
    let mut sent = Delivery::new("https://hooks.slack.com".into());
    sent.record(Ok(()));
    tui.ui.status.webhooks = vec![sent];
    let plain = (Color::Reset, Color::Reset, Modifier::empty());
    assert_eq!(style_at(&tui.buffer(noon()), 2, "alerts 1 sent"), plain);

    // No stream left to watch, in the Summary panel and in the header.
    let _ = tui.type_keys("dydydydydydy");
    let buffer = tui.buffer(noon());
    assert!(lines(&buffer)[1].starts_with("│ 0 streams"));
    assert_eq!(style_at(&buffer, 1, "0 streams"), dim);
    // With no row to keep, the Summary panel fits in fewer lines than it
    // needs for six streams.
    tui.height = 11;
    let buffer = tui.buffer(noon());
    assert_eq!(style_at(&buffer, 0, "0 streams"), dim);
}

/// The runs of cells in row `y` that sit on a raised ground, each as its
/// first column and how many cells it covers.
fn ground_runs(buffer: &Buffer, y: u16) -> Vec<(u16, u16)> {
    let mut runs: Vec<(u16, u16)> = Vec::new();
    for x in 0..buffer.area.width {
        if buffer[(x, y)].bg == Color::Reset {
            continue;
        }
        match runs.last_mut() {
            Some((start, width)) if *start + *width == x => *width += 1,
            _ => runs.push((x, 1)),
        }
    }
    runs
}

#[test]
fn the_selected_row_puts_each_of_its_cells_on_a_raised_ground() {
    let mut tui = site();
    tui.width = 108;
    let buffer = tui.view_buffer(noon());
    let screen = lines(&buffer);
    let (header, _) = table(&screen, "NAME");
    let titles: Vec<&str> = header.split_whitespace().collect();
    let y = row_of(&screen, "lobby");

    // One run of ground per column, the loss bar's untitled one included,
    // so the row reads as its values and not as one stripe.
    let runs = ground_runs(&buffer, y);
    assert_eq!(runs.len(), titles.len() + 1, "{runs:?}");
    for title in &titles {
        let x = header.find(title).unwrap() as u16;
        let covered = |&(start, width): &(u16, u16)| (start..start + width).contains(&x);
        assert!(runs.iter().any(covered), "{title} not on the ground");
    }

    // The bar and the gutter beside it keep the panel's own ground, and so
    // do the column titles and every row the selection is not on.
    assert_eq!(buffer[(0, y)].symbol(), "▌");
    assert_eq!(buffer[(0, y)].fg, Color::Cyan);
    for x in 0..3 {
        assert_eq!(buffer[(x, y)].bg, Color::Reset, "gutter cell {x}");
    }
    assert!(ground_runs(&buffer, y - 1).is_empty());
    assert!(ground_runs(&buffer, row_of(&screen, "studio-feed")).is_empty());

    // The row keeps its health and its name still names it.
    assert_eq!(
        style_of(&buffer, "lobby", "lobby"),
        (Color::Yellow, Modifier::BOLD)
    );
    assert_eq!(
        style_of(&buffer, "lobby", "3.9%"),
        (Color::Yellow, Modifier::empty())
    );

    // With no colour there is no second ground to raise it onto, so the bar
    // and the bold name carry the selection.
    tui.theme = Theme::new(false);
    let buffer = tui.view_buffer(noon());
    let y = row_of(&lines(&buffer), "lobby");
    assert!(ground_runs(&buffer, y).is_empty());
    assert_eq!(buffer[(0, y)].symbol(), "▌");
    assert_eq!(
        style_of(&buffer, "lobby", "lobby"),
        (Color::Reset, Modifier::BOLD)
    );
}

/// The loss bar's eight cells in the row of `name`.
fn loss_bar(screen: &[String], name: &str) -> String {
    let (header, _) = table(screen, "NAME");
    let start = header.find("LOSS").unwrap() + "LOSS".len() + 1;
    let row = &screen[usize::from(row_of(screen, name))];
    row.chars().skip(start).take(8).collect()
}

#[test]
fn the_loss_bar_fills_at_the_down_threshold_and_shows_only_once_a_cell_fills() {
    let specs = || {
        ["zero", "low", "one", "half", "edge", "over", "gone"]
            .map(|name| StreamSpec::new(name, format!("rtsp://{name}/live")))
    };
    for (limits, low, one, half, edge, over) in [
        (Thresholds::default(), 1.2, 1.25, 5.0, 10.0, 10.5),
        (
            Thresholds {
                loss_down_pct: 20.0,
                ..Thresholds::default()
            },
            2.4,
            2.5,
            10.0,
            20.0,
            21.0,
        ),
    ] {
        let mut tui = Tui::limited(specs(), limits);
        tui.observe("zero", measured(900.0, 0.0), noon());
        tui.observe("low", measured(900.0, low), noon());
        tui.observe("one", measured(900.0, one), noon());
        tui.observe("half", measured(900.0, half), noon());
        tui.observe("edge", measured(900.0, edge), noon());
        tui.observe("over", measured(900.0, over), noon());
        tui.observe(
            "gone",
            Observation::Unreachable(Unreachable::Timeout),
            noon(),
        );
        let buffer = tui.view_buffer(noon());
        let screen = lines(&buffer);
        for (name, bar) in [
            ("zero", "        "),
            ("low", "        "),
            ("one", "█░░░░░░░"),
            ("half", "████░░░░"),
            ("edge", "███████░"),
            ("over", "████████"),
            ("gone", "        "),
        ] {
            assert_eq!(loss_bar(&screen, name), bar, "{name} under {limits:?}");
        }
        assert!(line(&screen, "edge").contains("▲ degraded"));
        assert!(line(&screen, "over").contains("✖ down"));
        let x = screen[usize::from(row_of(&screen, "over"))]
            .find('█')
            .unwrap();
        let x = screen[usize::from(row_of(&screen, "over"))][..x]
            .chars()
            .count();
        assert_eq!(buffer[(x as u16, row_of(&screen, "over"))].fg, Color::Red);
    }
}

/// The first and last line of the Views panel.
fn views_panel(screen: &[String]) -> (usize, usize) {
    let top = views_border(screen);
    let bottom = screen[top + 1..]
        .iter()
        .position(|line| line.starts_with('╰'))
        .unwrap_or_else(|| panic!("the Views panel has no bottom in {screen:#?}"));
    (top, top + 1 + bottom)
}

/// The Selected stream panel's lines inside its borders, its values first
/// and then its chart rows.
fn selected_inside(screen: &[String]) -> Vec<String> {
    let (_, bottom) = views_panel(screen);
    screen[bottom + 2..]
        .iter()
        .take_while(|line| !line.starts_with('╰'))
        .map(|line| {
            let cells: Vec<char> = line.chars().collect();
            cells[1..cells.len() - 1].iter().collect::<String>()
        })
        .collect()
}

/// How many rows the chart under `metric` reaches in the Selected stream
/// panel, out of the rows the panel gives it.
fn chart_height(inside: &[String], metric: &str) -> usize {
    const METRICS: [&str; 3] = ["bitrate", "loss", "jitter"];
    let values = &inside[0];
    let at = |name: &str| values.find(name).map(|byte| values[..byte].chars().count());
    let index = METRICS.iter().position(|&name| name == metric).unwrap();
    let start = at(metric).unwrap_or_else(|| panic!("no {metric} in {values}"));
    let end = METRICS
        .get(index + 1)
        .and_then(|next| at(next))
        .unwrap_or_else(|| values.chars().count());
    inside[1..]
        .iter()
        .filter(|row| {
            let column = row.chars().skip(start).take(end - start);
            column.filter(|c| !c.is_whitespace()).count() > 0
        })
        .count()
}

/// The panel right under the Views panel, the Selected stream panel when
/// there is one: its top border, and the line of values inside it.
fn selected_panel(screen: &[String]) -> Option<(String, String)> {
    let views = views_border(screen);
    let below = views + 1 + screen[views..].iter().position(|l| l.starts_with('╰'))?;
    let top = screen.get(below).filter(|line| line.starts_with('╭'))?;
    Some((top.clone(), selected_inside(screen).swap_remove(0)))
}

#[test]
fn a_panel_of_rows_takes_the_rows_it_has_and_the_charts_take_what_is_left() {
    let mut tui = site();
    tui.width = 108;
    tui.height = 28;

    // Six streams, a line of column titles and two borders: nine lines,
    // with no blank row inside the panel.
    let screen = tui.screen(noon());
    let (top, bottom) = views_panel(&screen);
    assert_eq!((top, bottom), (4, 12), "{screen:#?}");
    let blank = |line: &String| line.trim_end() == "│";
    assert!(!screen[top + 1..bottom].iter().any(blank), "{screen:#?}");

    // What the list leaves goes to the charts of the Selected stream panel,
    // which say more the taller they are, and the help line stays last.
    let inside = selected_inside(&screen);
    assert_eq!(inside.len(), 12);
    assert_eq!(chart_height(&inside, "bitrate"), 11);
    assert!(screen[27].starts_with(HELP), "{}", screen[27]);

    // The other lists do the same and leave the room they do not need
    // empty, since blank rows inside a border read as missing data.
    let _ = tui.type_keys("3");
    let screen = tui.screen(noon());
    assert_eq!(views_panel(&screen), (4, 12), "{screen:#?}");
    let empty = |line: &String| line.trim().is_empty();
    assert!(screen[13..27].iter().all(empty), "{screen:#?}");

    // Detail's charts grow, so its panel takes every line it is given.
    let _ = tui.type_keys("2");
    let screen = tui.screen(noon());
    assert_eq!(views_panel(&screen), (4, 26), "{screen:#?}");

    // A stream that has measured nothing has nothing to chart, so its
    // panel keeps its smallest shape and follows the table, rather than
    // drawing a border around empty rows.
    let mut tui = Tui::cameras();
    tui.width = 108;
    tui.height = 24;
    let screen = tui.screen(noon());
    assert_eq!(selected_inside(&screen).len(), 2);
    assert!(screen[views_panel(&screen).1 + 1].starts_with('╭'));
    assert!(screen[22].trim().is_empty(), "{screen:#?}");
    tui.observe("lobby", measured(4000.0, 0.1), noon());
    assert_eq!(selected_inside(&tui.screen(noon())).len(), 11);

    // A list longer than the room still fills it, and still scrolls.
    let mut tui = cameras(100);
    tui.width = 108;
    tui.height = 28;
    assert_eq!(views_panel(&tui.screen(noon())), (4, 22));
    let _ = tui.type_keys(&"j".repeat(20));
    assert!(tui.selected(noon())[0].starts_with("▌  cam-020 "));
}

#[test]
fn the_selected_stream_panel_names_the_stream_and_charts_it_while_the_table_keeps_its_rows() {
    let mut tui = site();
    tui.width = 108;
    let buffer = tui.buffer(noon());
    let screen = lines(&buffer);
    let (border, values) = selected_panel(&screen).unwrap();
    let (title, held) = (
        "╭─ lobby ─ rtsp://demo.invalid/lobby ",
        " degraded for 12s ─╮",
    );
    let rule = "─".repeat(108 - title.chars().count() - held.chars().count());
    assert_eq!(border, format!("{title}{rule}{held}"));
    // After a space, a column of 35 cells for each chart: 30 of chart and a
    // gap of 5.
    let columns = |a: &str, b: &str, c: &str| format!(" {a:<35}{b:<35}{c:<35}");
    let values_line = columns("bitrate 1211 kbps", "loss 3.9%", "jitter 2.5 ms");
    assert_eq!(values, values_line);
    // Each chart is as tall as the panel and scaled from zero to its own
    // limit, so the bitrate fills its peak, 3.9% of a 10% limit reaches
    // three of the seven rows, and 2.5 ms of a 50 ms limit stays on the
    // floor.
    let inside = selected_inside(&screen);
    assert_eq!(inside.len(), 8);
    let heights = ["bitrate", "loss", "jitter"].map(|metric| chart_height(&inside, metric));
    assert_eq!(heights, [7, 3, 1]);

    let y = screen.iter().position(|line| *line == border).unwrap();
    let style = |y: usize, text: &str| {
        let (fg, _, modifier) = style_at(&buffer, y, text);
        (fg, modifier)
    };
    assert_eq!(style(y, "lobby"), (Color::Reset, Modifier::BOLD));
    assert_eq!(style(y, "rtsp://"), (Color::Reset, Modifier::DIM));
    assert_eq!(style(y, "degraded"), (Color::Yellow, Modifier::empty()));
    assert_eq!(style(y + 1, "loss"), (Color::Reset, Modifier::DIM));
    assert_eq!(style(y + 1, "3.9%"), (Color::Yellow, Modifier::empty()));
    // The charts are the stream's own, so they take its health too.
    assert_eq!(
        style(y + inside.len(), "█"),
        (Color::Yellow, Modifier::empty())
    );

    let _ = tui.type_keys("jjjjj");
    let (border, _) = selected_panel(&tui.screen(noon())).unwrap();
    assert!(
        border.starts_with("╭─ studio-feed ─ rtp://239.1.1.1:5004 ─"),
        "{border}"
    );
    assert!(border.ends_with("─ down for 12s ─╮"), "{border}");
    let _ = tui.type_keys("k");
    let (border, _) = selected_panel(&tui.screen(noon())).unwrap();
    let y = tui.screen(noon()).iter().position(|line| *line == border);
    let healthy = style_at(&tui.buffer(noon()), y.unwrap(), "healthy for");
    assert_eq!(healthy, (Color::Reset, Color::Reset, Modifier::DIM));

    // Six rows need the header line, the Views panel's borders, its column
    // titles and the rows, the Selected stream panel, and the help line: 15
    // lines.
    for (height, shown) in [(15, true), (14, false)] {
        tui.height = height;
        let screen = tui.screen(noon());
        assert_eq!(selected_panel(&screen).is_some(), shown, "{screen:#?}");
        assert_eq!(table(&tui.view(noon()), "NAME").1.len(), 6);
    }
    tui.height = 24;
    let _ = tui.type_keys("2");
    assert!(selected_panel(&tui.screen(noon())).is_none());
    assert!(!tui.screen(noon()).concat().contains("healthy for"));
}

#[test]
fn a_long_name_in_the_selected_stream_title_is_cut_to_keep_its_health() {
    let long = "warehouse-east-loading-dock-camera-07-north-gate";
    let mut tui = Tui::new(&[(long, "rtsps://cam-7/live")]);
    tui.observe(
        long,
        Observation::Unreachable(Unreachable::Timeout),
        before(12),
    );
    for (width, border) in [
        (
            108,
            format!(
                "╭─ {long} ─ rtsps://cam-7/live {}─ down for 12s ─╮",
                "─".repeat(18)
            ),
        ),
        (80, format!("╭─ {long} ─ rtsps:/… ─ down for 12s ─╮")),
        (40, "╭─ warehouse-east-loa… ─ down for 12s ─╮".to_owned()),
    ] {
        tui.width = width;
        let (shown, _) = selected_panel(&tui.screen(noon())).unwrap();
        assert_eq!(shown, border, "at {width}");
    }
}

#[test]
fn the_selected_stream_panel_says_why_nothing_was_measured_and_what_goes_unchecked() {
    let mut tui = Tui::with([
        StreamSpec {
            tls_verify: false,
            ..StreamSpec::new("gate", "rtsps://cam-7/live")
        },
        StreamSpec::new("dock", "rtsp://cam-8/live"),
    ]);
    tui.width = 108;
    tui.observe("gate", measured(900.0, 0.0), noon());
    tui.observe(
        "dock",
        Observation::Unreachable(Unreachable::ConnectFailed),
        noon(),
    );
    let buffer = tui.buffer(noon());
    let (_, values) = selected_panel(&lines(&buffer)).unwrap();
    assert!(values.ends_with("  TLS unverified "), "{values}");
    let y = lines(&buffer)
        .iter()
        .position(|line| line.contains("TLS unverified"));
    let unverified = style_at(&buffer, y.unwrap(), "TLS unverified").0;
    assert_eq!(unverified, Color::Yellow);

    let _ = tui.type_keys("j");
    let buffer = tui.buffer(noon());
    let (_, values) = selected_panel(&lines(&buffer)).unwrap();
    assert!(values.ends_with("  connection failed "), "{values}");
    let y = lines(&buffer)
        .iter()
        .position(|line| line.contains("connection failed"));
    assert_eq!(style_at(&buffer, y.unwrap(), "connection").0, Color::Red);

    // A stream that fails and accepts any certificate gives the reason
    // first, and both when they fit.
    tui.observe(
        "gate",
        Observation::Unreachable(Unreachable::ConnectFailed),
        noon(),
    );
    let _ = tui.type_keys("k");
    let (_, values) = selected_panel(&tui.screen(noon())).unwrap();
    assert!(values.ends_with("  connection failed "), "{values}");
    assert!(!values.contains("TLS"), "{values}");
    tui.width = 140;
    let (_, values) = selected_panel(&tui.screen(noon())).unwrap();
    assert!(
        values.ends_with("  connection failed  TLS unverified "),
        "{values}"
    );
}

#[test]
fn the_selected_stream_charts_scale_loss_and_jitter_to_their_limits_and_clip_nothing_above() {
    let specs =
        || ["calm", "under", "over"].map(|n| StreamSpec::new(n, format!("rtsp://{n}/live")));
    let observed = [
        ("calm", [(0.0, 1.0), (0.3, 3.0), (0.1, 2.0)]),
        ("under", [(1.25, 6.25), (2.5, 12.5), (5.0, 25.0)]),
        ("over", [(5.0, 25.0), (10.0, 50.0), (20.0, 100.0)]),
    ];
    let looser = Thresholds {
        loss_down_pct: 40.0,
        ..Thresholds::default()
    };
    // How many of the chart's seven rows each stream's worst observation
    // reaches: a limit twice as loose halves what the same loss draws, and
    // a value past the limit raises the top instead of being cut.
    for (limits, loss) in [(Thresholds::default(), [1, 5, 10]), (looser, [1, 2, 5])] {
        let mut tui = Tui::limited(specs(), limits);
        for (name, values) in observed {
            for (loss, jitter) in values {
                tui.observe(name, rough(loss, jitter), noon());
            }
        }
        for (index, (name, _)) in observed.iter().enumerate() {
            let screen = tui.screen(noon());
            let (border, _) = selected_panel(&screen).unwrap();
            assert!(border.starts_with(&format!("╭─ {name} ")), "{border}");
            // Three streams leave the panel eleven lines, ten of chart.
            let inside = selected_inside(&screen);
            assert_eq!(inside.len(), 11);
            let reached = |metric: &str| chart_height(&inside, metric);
            assert_eq!(reached("bitrate"), 10, "{name} under {limits:?}");
            assert_eq!(reached("loss"), loss[index], "{name} under {limits:?}");
            let jitter = [1, 5, 10][index];
            assert_eq!(reached("jitter"), jitter, "{name} under {limits:?}");
            let _ = tui.type_keys("j");
        }
    }
}

#[test]
fn the_selected_stream_panel_gives_way_when_a_long_table_would_keep_fewer_than_ten_rows() {
    let mut tui = Tui::with(
        (0..30).map(|i| StreamSpec::new(format!("cam-{i:02}"), format!("rtsp://cam-{i}/live"))),
    );
    for (height, shown, rows) in [(19, true, 10), (18, false, 13)] {
        tui.height = height;
        let screen = tui.screen(noon());
        assert_eq!(selected_panel(&screen).is_some(), shown, "at {height}");
        assert_eq!(
            table(&tui.view(noon()), "NAME").1.len(),
            rows,
            "at {height}"
        );
    }
}

#[test]
fn a_stream_without_a_value_shows_a_dash_and_no_loss_bar() {
    let mut tui = site();
    tui.observe(
        "lobby",
        Observation::Unmeasured(Unmeasured::NoPackets),
        noon(),
    );
    let screen = tui.view(noon());
    for (title, width) in [("BITRATE", 10), ("LOSS", 6), ("JITTER", 8), ("FPS", 3)] {
        assert_eq!(figures(&screen, title, width)[0], "—", "{title}");
    }
    assert_eq!(loss_bar(&screen, "lobby"), "        ");
    assert!(line(&screen, "lobby").contains("◌ unmeasured"));
    assert_eq!(column(&screen, "INFO", 20)[0], "no packets");
    let inside = selected_inside(&tui.screen(noon()));
    let words: Vec<&str> = inside[0].split_whitespace().collect();
    assert_eq!(
        words,
        ["bitrate", "—", "loss", "—", "jitter", "—", "no", "packets"]
    );
    // The charts keep what the stream measured before, and the observation
    // that measured nothing is a gap at their right edge.
    let heights = ["bitrate", "loss", "jitter"].map(|metric| chart_height(&inside, metric));
    assert_eq!(heights, [7, 3, 1]);
    assert!(
        inside[1..].iter().all(|row| row.ends_with("     ")),
        "{inside:#?}"
    );
}

#[test]
fn narrow_terminals_drop_whole_columns_in_order() {
    let mut tui = site();
    for (width, titles) in [
        (140, "NAME STATE FOR BITRATE LOSS JITTER FPS TREND INFO"),
        (108, "NAME STATE FOR BITRATE LOSS JITTER FPS TREND"),
        (96, "NAME STATE FOR BITRATE LOSS JITTER FPS"),
        (84, "NAME STATE FOR BITRATE LOSS JITTER FPS"),
        (74, "NAME STATE FOR BITRATE LOSS JITTER"),
        (72, "NAME STATE FOR BITRATE LOSS"),
    ] {
        tui.width = width;
        let screen = tui.view(noon());
        let (header, rows) = table(&screen, "NAME");
        let shown: Vec<&str> = header.split_whitespace().collect();
        assert_eq!(shown.join(" "), titles, "at {width}");
        let bar = rows.iter().any(|row| row.contains('░'));
        assert_eq!(bar, width > 84, "loss bar at {width}");
        for row in rows {
            assert!(row.trim_end().chars().count() < usize::from(width), "{row}");
            assert!(!row.contains('…') || width == 140, "{row}");
        }
    }
}

#[test]
fn a_long_name_ends_in_an_ellipsis_and_the_selected_stream_panel_shows_it_whole() {
    let long = "warehouse-east-loading-dock-camera-07";
    let mut tui = Tui::new(&[(long, "rtsp://cam-7/live"), ("gate", "rtsp://cam-8/live")]);
    tui.width = 108;
    let view = tui.view(noon());
    let (header, rows) = table(&view, "NAME");
    assert_eq!(header.find("STATE"), Some(3 + 24 + 2));
    assert!(
        rows[0].starts_with("▌  warehouse-east-loading-…  ? unknown"),
        "{}",
        rows[0]
    );
    assert!(
        rows[1].starts_with("   gate                      ? unknown"),
        "{}",
        rows[1]
    );
    let (border, _) = selected_panel(&tui.screen(noon())).unwrap();
    assert!(
        border.starts_with(&format!("╭─ {long} ─ rtsp://cam-7/live ─")),
        "{border}"
    );
}

#[test]
fn a_hundred_streams_scroll_to_keep_the_selection_on_screen() {
    let mut tui = Tui::with(
        (0..100).map(|i| StreamSpec::new(format!("cam-{i:03}"), format!("rtsp://cam-{i}/live"))),
    );
    assert!(tui.counts(noon()).contains(" 100 unknown "));
    let _ = tui.type_keys(&"j".repeat(60));
    let view = tui.view(noon());
    let names: Vec<String> = rows(&view, "NAME")
        .iter()
        .map(|row| row.split(' ').next().unwrap().to_owned())
        .collect();
    let shown = view.len() - 1;
    let expected: Vec<String> = (61 - shown..=60).map(|i| format!("cam-{i:03}")).collect();
    assert_eq!(names, expected);
    assert!(tui.selected(noon())[0].starts_with("▌  cam-060 "));
    let (border, _) = selected_panel(&tui.screen(noon())).unwrap();
    assert!(
        border.starts_with("╭─ cam-060 ─ rtsp://cam-60/live ─"),
        "{border}"
    );
}

#[test]
fn a_narrow_history_view_drops_the_widest_window_first() {
    let mut tui = Tui::cameras();
    tui.record_history(before(60));
    tui.observe(
        "lobby",
        Observation::Unreachable(Unreachable::Timeout),
        before(30),
    );
    let _ = tui.type_keys("4");
    tui.history_read(noon());
    for (width, titles) in [
        (
            108,
            "NAME 24H DOWN 24H INCIDENTS 7D DOWN 7D INCIDENTS 30D DOWN 30D INCIDENTS LAST INCIDENT",
        ),
        (
            96,
            "NAME 24H DOWN 24H INCIDENTS 7D DOWN 7D INCIDENTS LAST INCIDENT",
        ),
        (72, "NAME 24H DOWN 24H INCIDENTS LAST INCIDENT"),
    ] {
        tui.width = width;
        let screen = tui.view(noon());
        let (header, rows) = table(&screen, "NAME");
        assert_eq!(
            header.split_whitespace().collect::<Vec<_>>().join(" "),
            titles
        );
        assert!(rows[0].trim_end().ends_with("1  13:04:36"), "{}", rows[0]);
    }
}

#[test]
fn with_no_color_every_view_uses_only_bold_and_dim() {
    let mut tui = site();
    tui.theme = Theme::new(false);
    tui.record_history(before(60));
    tui.ui.status.history = Recording::Stopped("history stopped: disk full".into());
    let _ = tui.type_keys("jjjjp");
    let _ = tui.type_keys("j");
    for view in ['1', '2', '3', '4'] {
        let _ = tui.press([KeyCode::Char(view)]);
        if view == '4' {
            tui.history_read(noon());
        }
        let buffer = tui.buffer(noon());
        for cell in buffer.content() {
            assert_eq!(
                (cell.fg, cell.bg),
                (Color::Reset, Color::Reset),
                "view {view}"
            );
        }
        let screen = lines(&buffer);
        let notice = screen.iter().position(|l| l.contains("disk full")).unwrap();
        assert_eq!(
            buffer[(1, notice as u16)].modifier,
            Modifier::BOLD,
            "view {view}"
        );
    }
    let _ = tui.type_keys("1");
    let buffer = tui.view_buffer(noon());
    let screen = lines(&buffer);
    for (name, modifier) in [
        ("lobby", Modifier::empty()),
        ("parking-north", Modifier::DIM),
        ("server-room", Modifier::DIM),
    ] {
        let cells = styles(&buffer, row_of(&screen, name), 3);
        assert!(
            cells.iter().all(|&(_, m)| m == modifier),
            "{name}: {cells:?}"
        );
    }
    let y = row_of(&screen, "studio-feed");
    assert_eq!(buffer[(0, y)].symbol(), "▌");
    assert_eq!(buffer[(3, y)].modifier, Modifier::BOLD);
    assert_eq!(styles(&buffer, y, 20)[0].1, Modifier::empty());
}
