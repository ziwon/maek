use std::path::Path;
use std::time::UNIX_EPOCH;
use std::{fs, process};

use maek_core::health::Thresholds;
use maek_core::model::{Observation, Sample, StreamSpec, Unreachable};

use super::*;

fn at(seconds: u64) -> SystemTime {
    UNIX_EPOCH + Duration::from_secs(1_800_000_000 + seconds)
}

fn healthy() -> Observation {
    Observation::Measured(Sample {
        bitrate_kbps: 4000.0,
        loss_pct: 0.0,
        jitter_ms: 2.0,
        fps: Some(25.0),
        setup_latency_ms: None,
        packets_received: 400,
        packets_lost: 0,
    })
}

const DOWN: Observation = Observation::Unreachable(Unreachable::Timeout);

/// A history file of its own for one test, removed when the test ends.
struct TempFile(PathBuf);

impl TempFile {
    fn new(name: &str) -> Self {
        let path = env::temp_dir().join(format!("maek-{name}-{}.sqlite3", process::id()));
        let _ = fs::remove_file(&path);
        Self(path)
    }

    fn read(&self, now: SystemTime) -> Vec<StreamSummary> {
        Store::open_read_only(&self.0)
            .unwrap()
            .summary(Window::Day, now)
            .unwrap()
    }
}

impl Drop for TempFile {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.0);
    }
}

fn writer(file: &TempFile, start: SystemTime) -> HistoryWriter {
    HistoryWriter::start(Target::File(Some(file.0.clone())), start)
}

fn id(url: &str) -> StreamId {
    StreamId::from_url(url)
}

#[test]
fn every_change_and_every_added_stream_reaches_the_file() {
    let file = TempFile::new("history-feed");
    let lobby = StreamSpec::new("lobby", "rtsp://admin:secret@cam/lobby");
    let mut monitor = Monitor::new([lobby.clone()], Thresholds::default());
    let mut history = writer(&file, at(0));

    history.feed(&monitor, at(0));
    monitor.record(&lobby.id, healthy(), at(1));
    history.feed(&monitor, at(1));
    // Changes made between two feeds, by an observation and by the operator.
    monitor.record(&lobby.id, DOWN, at(10));
    monitor.pause(&lobby.id, at(20));
    history.feed(&monitor, at(20));
    monitor
        .add(StreamSpec::new("dock", "rtp://239.1.1.1:5004"), at(25))
        .unwrap();
    history.feed(&monitor, at(25));
    monitor.resume(&lobby.id, at(30));
    monitor.record(&lobby.id, healthy(), at(31));
    history.close(&monitor, at(40));

    assert_eq!(history.error(), None);
    let summaries: Vec<_> = file
        .read(at(40))
        .into_iter()
        .map(|s| (s.name, s.down, s.paused, s.incidents, s.last_incident))
        .collect();
    assert_eq!(
        summaries,
        [
            ("dock".into(), Duration::ZERO, Duration::ZERO, 0, None),
            (
                "lobby".into(),
                Duration::from_secs(10),
                Duration::from_secs(10),
                1,
                Some(at(10))
            ),
        ]
    );
    let bytes = fs::read(&file.0).unwrap();
    assert!(!bytes.windows(6).any(|window| window == b"secret"));
}

#[test]
fn a_running_session_is_seen_every_thirty_seconds() {
    let file = TempFile::new("history-touch");
    let lobby = StreamSpec::from_url("rtp://239.1.1.1:5004");
    let mut monitor = Monitor::new([lobby.clone()], Thresholds::default());
    let mut history = writer(&file, at(0));

    monitor.record(&lobby.id, DOWN, at(1));
    history.feed(&monitor, at(1));
    history.feed(&monitor, at(29));
    history.feed(&monitor, at(31));
    history.feed(&monitor, at(50));
    // Closing at an earlier time leaves the sightings that feeding made, as a
    // crash would.
    history.close(&monitor, at(2));

    assert_eq!(file.read(at(100))[0].down, Duration::from_secs(30));
}

#[test]
fn history_that_cannot_open_its_file_says_why_and_lets_monitoring_go_on() {
    let blocker = TempFile::new("history-blocker");
    fs::write(&blocker.0, "not a directory").unwrap();
    let path = blocker.0.join("history.sqlite3");
    let lobby = StreamSpec::from_url("rtp://239.1.1.1:5004");
    let mut monitor = Monitor::new([lobby.clone()], Thresholds::default());
    let mut history = HistoryWriter::start(Target::File(Some(path.clone())), at(0));

    monitor.record(&lobby.id, DOWN, at(1));
    history.feed(&monitor, at(1));
    history.close(&monitor, at(2));

    let error = history.error().unwrap_or_default();
    assert!(
        error.starts_with(&format!("history stopped: cannot open {}", path.display())),
        "{error}"
    );
}

#[test]
fn turning_history_off_wins_over_demo_and_demo_never_uses_the_file() {
    let target = |args: &[&str], config: &str| {
        let cli = <Cli as clap::Parser>::try_parse_from(args).unwrap();
        Target::of(&cli, &toml::from_str(config).unwrap())
    };
    let custom = "history_path = \"/srv/maek.sqlite3\"";
    assert!(matches!(
        target(&["maek", "--no-history", "--demo"], ""),
        Target::Off
    ));
    assert!(matches!(
        target(&["maek", "rtp://239.1.1.1:5004"], "history = false"),
        Target::Off
    ));
    assert!(matches!(
        target(&["maek", "--demo"], custom),
        Target::Memory
    ));
    assert!(matches!(
        target(&["maek", "rtp://239.1.1.1:5004"], custom),
        Target::File(Some(path)) if path == Path::new("/srv/maek.sqlite3")
    ));
}

fn summary(name: &str, url: &str) -> StreamSummary {
    StreamSummary {
        stream: id(url),
        name: name.into(),
        down: Duration::ZERO,
        unmeasured: Duration::ZERO,
        degraded: Duration::ZERO,
        paused: Duration::ZERO,
        incidents: 0,
        last_incident: None,
    }
}

/// A day, a week and a month of two streams. Only down and unmeasured time
/// count as downtime.
fn windows() -> Vec<StreamHistory> {
    let dock = summary("dock, east", "rtp://239.1.1.1:5004");
    let lobby = |down: u64, unmeasured: u64, incidents| StreamSummary {
        down: Duration::from_secs(down),
        unmeasured: Duration::from_secs(unmeasured),
        degraded: Duration::from_secs(600),
        paused: Duration::from_secs(900),
        incidents,
        last_incident: Some(UNIX_EPOCH + Duration::from_secs(1_795_000_000)),
        ..summary("lobby", "rtsp://cam/lobby")
    };
    vec![
        StreamHistory {
            stream: dock.stream.clone(),
            name: dock.name.clone(),
            windows: [dock.clone(), dock.clone(), dock],
        },
        StreamHistory {
            stream: id("rtsp://cam/lobby"),
            name: "lobby".into(),
            windows: [lobby(0, 5, 1), lobby(3_600, 5, 2), lobby(3_600, 400_000, 3)],
        },
    ]
}

#[test]
fn the_table_lines_up_durations_like_the_for_column() {
    assert_eq!(
        table(&windows()),
        "\
NAME        24H DOWN  24H INCIDENTS  7D DOWN  7D INCIDENTS  30D DOWN  30D INCIDENTS  LAST INCIDENT
dock, east        0s              0       0s             0        0s              0  —
lobby             5s              1    1h00m             2     4d16h              3  2026-11-18T11:06:40Z
"
    );
}

#[test]
fn csv_has_the_same_columns_in_whole_seconds() {
    assert_eq!(
        csv(&windows()),
        "\
NAME,24H DOWN,24H INCIDENTS,7D DOWN,7D INCIDENTS,30D DOWN,30D INCIDENTS,LAST INCIDENT
\"dock, east\",0,0,0,0,0,0,
lobby,5,1,3605,2,403600,3,2026-11-18T11:06:40Z
"
    );
}

/// A stream's name, its downtime in seconds and incidents in each window,
/// and its last incident.
type Tally = (String, [(u64, u64); 3], Option<SystemTime>);

fn tallies(streams: &[StreamHistory]) -> Vec<Tally> {
    streams
        .iter()
        .map(|stream| {
            let windows = stream
                .windows
                .each_ref()
                .map(|summary| (downtime(summary).as_secs(), summary.incidents));
            (stream.name.clone(), windows, stream.last_incident())
        })
        .collect()
}

fn read_now(history: &HistoryWriter, now: SystemTime) -> Result<Vec<StreamHistory>, String> {
    history.read(now).expect("history is on").wait()
}

#[test]
fn a_read_counts_the_current_health_until_the_time_it_asks_about() {
    for in_file in [false, true] {
        let file = TempFile::new("history-read");
        let target = if in_file {
            Target::File(Some(file.0.clone()))
        } else {
            Target::Memory
        };
        let lobby = StreamSpec::new("lobby", "rtsp://admin:secret@cam/lobby");
        let dock = StreamSpec::new("dock", "rtp://239.1.1.1:5004");
        let mut monitor = Monitor::new([lobby.clone(), dock.clone()], Thresholds::default());
        let mut history = HistoryWriter::start(target, at(0));

        monitor.record(&lobby.id, healthy(), at(1));
        monitor.record(&dock.id, healthy(), at(1));
        monitor.record(&lobby.id, DOWN, at(10));
        history.feed(&monitor, at(10));
        assert_eq!(
            tallies(&read_now(&history, at(25)).unwrap()),
            [
                ("dock".into(), [(0, 0); 3], None),
                ("lobby".into(), [(15, 1); 3], Some(at(10))),
            ],
            "in a file: {in_file}"
        );

        monitor.record(&lobby.id, healthy(), at(30));
        history.feed(&monitor, at(30));
        let read = read_now(&history, at(40)).unwrap();
        assert_eq!(tallies(&read)[1].1, [(20, 1); 3], "in a file: {in_file}");
        assert_eq!(read[1].stream, id("rtsp://cam/lobby"));
        history.close(&monitor, at(40));
        assert_eq!(history.error(), None);
    }
}

#[test]
fn reading_says_when_history_is_off_or_why_it_stopped() {
    assert!(
        HistoryWriter::start(Target::Off, at(0))
            .read(at(1))
            .is_none()
    );
    assert!(!HistoryWriter::start(Target::Off, at(0)).enabled());

    let blocker = TempFile::new("history-read-blocker");
    fs::write(&blocker.0, "not a directory").unwrap();
    let path = blocker.0.join("history.sqlite3");
    let history = HistoryWriter::start(Target::File(Some(path.clone())), at(0));
    assert!(history.enabled());
    let error = read_now(&history, at(1)).unwrap_err();
    assert!(
        error.starts_with(&format!("history stopped: cannot open {}", path.display())),
        "{error}"
    );
    assert_eq!(history.error(), Some(error.as_str()));

    let homeless = HistoryWriter::start(Target::File(None), at(0));
    assert_eq!(
        read_now(&homeless, at(1)),
        Err("history is off: neither XDG_STATE_HOME nor HOME is set".into())
    );
}
