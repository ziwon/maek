use std::time::Duration;

use maek_core::health::Thresholds;
use maek_core::model::{Observation, Sample, StreamSpec, Unmeasured, Unreachable};
use ratatui::Terminal;
use ratatui::backend::TestBackend;
use ratatui::buffer::Buffer;
use ratatui::style::{Color, Modifier};

use super::*;

/// 2026-11-28T04:05:06Z.
fn noon() -> SystemTime {
    SystemTime::UNIX_EPOCH + Duration::from_secs(1_795_838_706)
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

/// A TUI on a monitor, driven by observations and keys, drawn to a test
/// terminal.
struct Tui {
    monitor: Monitor,
    ui: Ui,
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
        Self {
            monitor: Monitor::new(specs, Thresholds::default()),
            ui: Ui::default(),
        }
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
        self.monitor.record(&id, observation, at);
    }

    fn press(&mut self, codes: impl IntoIterator<Item = KeyCode>) -> ControlFlow<()> {
        for code in codes {
            let flow = self
                .ui
                .handle(KeyEvent::new(code, KeyModifiers::NONE), &self.monitor);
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
        let mut terminal = Terminal::new(TestBackend::new(120, 24)).unwrap();
        terminal
            .draw(|frame| draw(frame, &self.monitor, &self.ui, now))
            .unwrap();
        terminal.backend().buffer().clone()
    }

    fn screen(&self, now: SystemTime) -> Vec<String> {
        lines(&self.buffer(now))
    }

    /// The rows drawn in reverse video.
    fn selected(&self, now: SystemTime) -> Vec<String> {
        let buffer = self.buffer(now);
        lines(&buffer)
            .into_iter()
            .enumerate()
            .filter(|&(y, _)| buffer[(0, y as u16)].modifier.contains(Modifier::REVERSED))
            .map(|(_, line)| line)
            .collect()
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

fn line<'a>(lines: &'a [String], needle: &str) -> &'a str {
    lines
        .iter()
        .find(|line| line.contains(needle))
        .unwrap_or_else(|| panic!("no line with {needle:?} in {lines:#?}"))
}

/// The cells under `title` in the streams table, `width` wide, one per row.
fn column(lines: &[String], title: &str, width: usize) -> Vec<String> {
    let header = lines
        .iter()
        .position(|line| line.starts_with("STATE") && line.contains(title))
        .unwrap_or_else(|| panic!("no streams header in {lines:#?}"));
    let start = lines[header].find(title).unwrap();
    lines[header + 1..lines.len() - 1]
        .iter()
        .map(|line| {
            let cell: String = line.chars().skip(start).take(width).collect();
            cell.trim_end().to_owned()
        })
        .filter(|cell| !cell.is_empty())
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

    let screen = tui.screen(noon());
    let summary = &screen[0];
    assert!(summary.contains("3 streams"), "{summary}");
    assert!(summary.contains("1 ● healthy"), "{summary}");
    assert!(summary.contains("1 ✖ down"), "{summary}");
    assert!(summary.contains("1 ? unknown"), "{summary}");
    assert!(!summary.contains("degraded"), "{summary}");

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
        let screen = tui.screen(start + Duration::from_secs(elapsed));
        assert_eq!(column(&screen, "FOR", 8), [expected, "—", "—"]);
    }
}

#[test]
fn no_view_shows_credentials() {
    let mut tui = Tui::cameras();
    tui.observe("lobby", measured(4000.0, 0.1), noon());
    tui.observe("lobby", measured(4000.0, 3.0), noon());
    for view in ['1', '2'] {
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
    assert_eq!(column(&tui.screen(noon()), "TREND", 20)[0], "▃ █▅");
}

#[test]
fn trend_shows_only_the_most_recent_observations() {
    let mut tui = Tui::cameras();
    for _ in 0..25 {
        tui.observe("lobby", measured(1000.0, 0.0), noon());
    }
    assert_eq!(column(&tui.screen(noon()), "TREND", 20)[0], "█".repeat(20));
}

#[test]
fn tab_line_names_every_view_and_marks_the_active_one_in_color() {
    let mut tui = Tui::cameras();
    for (key, active) in [('1', "1 Streams"), ('2', "2 Detail")] {
        let _ = tui.press([KeyCode::Char(key)]);
        let buffer = tui.buffer(noon());
        let tabs = &lines(&buffer)[1];
        assert!(tabs.starts_with(" 1 Streams   2 Detail "), "{tabs}");
        for title in ["1 Streams", "2 Detail"] {
            let cell = &buffer[(tabs.find(title).unwrap() as u16, 1)];
            assert_eq!(cell.bg == Color::Cyan, title == active, "{title} in {tabs}");
            assert!(!cell.modifier.contains(Modifier::REVERSED));
        }
    }
}

#[test]
fn keys_switch_views() {
    let active = |tui: &Tui| {
        let buffer = tui.buffer(noon());
        let tabs = &lines(&buffer)[1];
        ["Streams", "Detail"]
            .into_iter()
            .find(|title| buffer[(tabs.find(title).unwrap() as u16, 1)].bg == Color::Cyan)
            .unwrap()
    };
    let mut tui = Tui::cameras();
    assert_eq!(active(&tui), "Streams");
    for (code, expected) in [
        (KeyCode::Char('2'), "Detail"),
        (KeyCode::Char('1'), "Streams"),
        (KeyCode::Tab, "Detail"),
        (KeyCode::Tab, "Streams"),
        (KeyCode::BackTab, "Detail"),
        (KeyCode::Esc, "Streams"),
        (KeyCode::Enter, "Detail"),
        (KeyCode::Enter, "Detail"),
        (KeyCode::Esc, "Streams"),
    ] {
        assert!(tui.press([code]).is_continue(), "{code:?}");
        assert_eq!(active(&tui), expected, "after {code:?}");
    }
}

#[test]
fn esc_quits_only_from_streams_and_q_or_ctrl_c_always_quit() {
    let ctrl_c = KeyEvent::new(KeyCode::Char('c'), KeyModifiers::CONTROL);
    for view in ['1', '2'] {
        let mut tui = Tui::cameras();
        let _ = tui.press([KeyCode::Char(view)]);
        assert!(
            tui.press([KeyCode::Char('q')]).is_break(),
            "q in view {view}"
        );
        assert!(
            tui.ui.handle(ctrl_c, &tui.monitor).is_break(),
            "C-c in {view}"
        );
        let esc = tui.press([KeyCode::Esc]);
        assert_eq!(esc.is_break(), view == '1', "esc in view {view}");
    }
    assert!(Tui::cameras().type_keys("c").is_continue());
}

#[test]
fn help_line_lists_the_keys_of_the_current_view() {
    let mut tui = Tui::cameras();
    for (key, help) in [
        (
            '1',
            " q quit   ↑/↓ select   enter detail   s sort   tab/1-2 view",
        ),
        ('2', " q quit   ↑/↓ stream   esc back   tab/1-2 view"),
    ] {
        let _ = tui.press([KeyCode::Char(key)]);
        let screen = tui.screen(noon());
        assert_eq!(screen.last().unwrap().trim_end(), help);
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
        let screen = tui.screen(noon());
        assert!(
            screen[1].trim_end().ends_with(&format!("sorted by {sort}")),
            "{}",
            screen[1]
        );
        assert_eq!(column(&screen, "NAME", 18), names, "sorted by {sort}");
        let _ = tui.type_keys("s");
    }
}

#[test]
fn sort_belongs_to_the_streams_view() {
    let mut tui = Tui::cameras();
    let _ = tui.type_keys("2s");
    assert!(!tui.screen(noon()).concat().contains("sorted by"));
    let _ = tui.type_keys("1");
    assert!(tui.screen(noon())[1].contains("sorted by config order"));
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
    let screen = tui.screen(noon());
    assert_eq!(column(&screen, "NAME", 18), ["garage", "dock", "lobby"]);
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
    assert!(tui.screen(noon())[2].contains("dock"));
    let _ = tui.type_keys("k");
    assert!(tui.screen(noon())[2].contains("garage"));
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

    let screen = tui.screen(noon());
    assert!(
        screen[2].starts_with(" dock   rtsp://cam-2/live"),
        "{}",
        screen[2]
    );
    assert!(
        screen[2].trim_end().ends_with("last 1 observations"),
        "{}",
        screen[2]
    );
    assert_eq!(screen[3].trim_end(), " ● healthy   for 1m");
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
        assert_eq!(tui.screen(noon())[3].trim_end(), status);
        let _ = tui.press([KeyCode::Char(key)]);
    }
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
    let screen = tui.screen(noon());

    let plot = |metric: &str| -> Vec<Vec<char>> {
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
    };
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
    let screen = tui.screen(noon());
    assert!(
        screen[2].starts_with(" studio-feed   rtp://239.1.1.1:5004"),
        "{}",
        screen[2]
    );
    assert!(line(&screen, " fps").trim_end() == " fps", "{screen:#?}");
    line(&screen, " no frame rate for rtp://");

    let _ = tui.type_keys("j");
    let screen = tui.screen(noon());
    assert!(!screen.concat().contains("no frame rate"));
    assert_eq!(
        line(&screen, " fps ").trim_end(),
        " fps      —   min —   max —"
    );

    let _ = tui.type_keys("j");
    let screen = tui.screen(noon());
    assert!(!screen.concat().contains("no frame rate"));
    assert_eq!(
        line(&screen, " fps ").trim_end(),
        " fps      25   min 25   max 25"
    );
}

#[test]
fn detail_names_a_url_named_stream_once() {
    let mut tui = Tui::with([StreamSpec::from_url("rtp://239.1.1.1:5004")]);
    let _ = tui.type_keys("2");
    let title = tui.screen(noon())[2].clone();
    assert_eq!(title.matches("rtp://239.1.1.1:5004").count(), 1, "{title}");
}
