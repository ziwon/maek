use std::time::{Duration, SystemTime, UNIX_EPOCH};
use std::{env, fs, process};

use maek_core::health::Health::{self, Degraded, Down, Healthy, Paused, Unknown, Unmeasured};
use maek_core::model::StreamId;
use maek_core::monitor::{Cause, Transition};

use super::*;

const DAY: u64 = 86_400;

fn at(seconds: u64) -> SystemTime {
    UNIX_EPOCH + Duration::from_secs(1_800_000_000 + seconds)
}

fn secs(seconds: u64) -> Duration {
    Duration::from_secs(seconds)
}

fn lobby() -> StreamId {
    StreamId::from_url("rtsp://admin:secret@cam/lobby")
}

/// An in-memory store that knows the lobby stream.
fn store() -> Store {
    let mut store = Store::in_memory().unwrap();
    store.name(&lobby(), "lobby").unwrap();
    store
}

/// Begins a session at `start`, appends one lobby change per `(second,
/// health)`, each from the one before, and last sees the session at `end`.
fn session(store: &mut Store, start: u64, changes: &[(u64, Health)], end: u64) {
    store.begin_session(at(start)).unwrap();
    let mut from = Unknown;
    for &(second, to) in changes {
        let change = Transition {
            stream: lobby(),
            from,
            to,
            at: at(second),
            cause: Cause::Operator,
        };
        store.append(&change, "operator").unwrap();
        from = to;
    }
    store.touch(at(end)).unwrap();
}

fn lobby_summary(store: &Store, window: Window, now: u64) -> StreamSummary {
    let summaries = store.summary(window, at(now)).unwrap();
    assert_eq!(summaries.len(), 1, "{summaries:?}");
    summaries.into_iter().next().unwrap()
}

fn quiet(name: &str, stream: StreamId) -> StreamSummary {
    StreamSummary {
        stream,
        name: name.into(),
        down: Duration::ZERO,
        unmeasured: Duration::ZERO,
        degraded: Duration::ZERO,
        paused: Duration::ZERO,
        incidents: 0,
        last_incident: None,
    }
}

#[test]
fn a_stream_that_goes_down_and_back_has_exact_durations() {
    let mut store = store();
    session(
        &mut store,
        0,
        &[(0, Healthy), (10, Down), (25, Healthy)],
        100,
    );
    assert_eq!(
        lobby_summary(&store, Window::Day, 100),
        StreamSummary {
            down: secs(15),
            incidents: 1,
            last_incident: Some(at(10)),
            ..quiet("lobby", lobby())
        }
    );
}

#[test]
fn the_current_health_counts_until_now_and_no_later_than_the_last_sighting() {
    let mut store = store();
    session(&mut store, 0, &[(0, Healthy), (50, Down)], 200);
    assert_eq!(lobby_summary(&store, Window::Day, 80).down, secs(30));
    assert_eq!(lobby_summary(&store, Window::Day, 500).down, secs(150));
}

#[test]
fn time_between_sessions_is_not_counted() {
    let mut store = store();
    session(&mut store, 0, &[(0, Healthy), (10, Down)], 20);
    session(&mut store, 100, &[(101, Unmeasured)], 110);
    assert_eq!(
        lobby_summary(&store, Window::Day, 200),
        StreamSummary {
            down: secs(10),
            unmeasured: secs(9),
            incidents: 2,
            last_incident: Some(at(101)),
            ..quiet("lobby", lobby())
        }
    );
}

#[test]
fn a_window_counts_only_the_part_of_an_interval_inside_it() {
    let mut store = store();
    session(
        &mut store,
        0,
        &[(0, Down), (2 * DAY, Healthy)],
        2 * DAY + 10,
    );
    let now = DAY + DAY / 2;
    assert_eq!(
        lobby_summary(&store, Window::Day, now),
        StreamSummary {
            down: secs(DAY),
            ..quiet("lobby", lobby())
        }
    );
    assert_eq!(
        lobby_summary(&store, Window::Week, now),
        StreamSummary {
            down: secs(now),
            incidents: 1,
            last_incident: Some(at(0)),
            ..quiet("lobby", lobby())
        }
    );
}

#[test]
fn a_pause_is_its_own_state_and_never_starts_an_incident() {
    let mut store = store();
    let changes = [
        (0, Healthy),
        (10, Down),
        (20, Paused),
        (30, Unknown),
        (31, Down),
        (40, Healthy),
        (50, Paused),
        (60, Unknown),
        (61, Down),
        (70, Healthy),
    ];
    session(&mut store, 0, &changes, 100);
    assert_eq!(
        lobby_summary(&store, Window::Day, 100),
        StreamSummary {
            down: secs(10 + 9 + 9),
            paused: secs(20),
            incidents: 2,
            last_incident: Some(at(61)),
            ..quiet("lobby", lobby())
        }
    );
}

#[test]
fn incidents_start_from_healthy_or_from_a_session_start() {
    let mut store = store();
    let changes = [
        (0, Degraded),
        (5, Down),
        (10, Healthy),
        (20, Unmeasured),
        (25, Down),
        (30, Healthy),
    ];
    session(&mut store, 0, &changes, 40);
    assert_eq!(
        lobby_summary(&store, Window::Day, 40),
        StreamSummary {
            down: secs(10),
            unmeasured: secs(5),
            degraded: secs(5),
            incidents: 2,
            last_incident: Some(at(20)),
            ..quiet("lobby", lobby())
        }
    );
}

#[test]
fn every_named_stream_is_listed_by_its_latest_name() {
    let mut store = store();
    let dock = StreamId::from_url("rtp://239.1.1.1:5004");
    store.name(&lobby(), "entrance").unwrap();
    store.name(&dock, "dock").unwrap();
    assert_eq!(
        store.summary(Window::Month, at(0)).unwrap(),
        [quiet("dock", dock), quiet("entrance", lobby())]
    );
}

#[test]
fn a_reopened_file_keeps_its_rows_in_a_private_directory() {
    let dir = env::temp_dir().join(format!("maek-history-test-{}", process::id()));
    let _ = fs::remove_dir_all(&dir);
    let path = dir.join("state").join("history.sqlite3");

    let mut first = Store::open(&path).unwrap();
    first.name(&lobby(), "lobby").unwrap();
    session(&mut first, 0, &[(0, Healthy), (10, Down)], 20);
    drop(first);
    let mut second = Store::open(&path).unwrap();
    session(&mut second, 100, &[(100, Unmeasured)], 130);
    drop(second);

    let reader = Store::open_read_only(&path).unwrap();
    let summary = lobby_summary(&reader, Window::Day, 200);
    #[cfg(unix)]
    let mode = std::os::unix::fs::PermissionsExt::mode(
        &fs::metadata(dir.join("state")).unwrap().permissions(),
    );
    fs::remove_dir_all(&dir).unwrap();

    assert_eq!(
        summary,
        StreamSummary {
            down: secs(10),
            unmeasured: secs(30),
            incidents: 2,
            last_incident: Some(at(100)),
            ..quiet("lobby", lobby())
        }
    );
    #[cfg(unix)]
    assert_eq!(mode & 0o777, 0o700);
}

#[test]
fn a_file_from_another_format_version_is_refused() {
    let path = env::temp_dir().join(format!("maek-history-version-{}.sqlite3", process::id()));
    let _ = fs::remove_file(&path);
    drop(Store::open(&path).unwrap());
    Connection::open(&path)
        .unwrap()
        .execute_batch("PRAGMA user_version = 2")
        .unwrap();

    let errors = [
        Store::open(&path).err().map(|error| error.to_string()),
        Store::open_read_only(&path)
            .err()
            .map(|error| error.to_string()),
    ];
    fs::remove_file(&path).unwrap();
    for error in errors {
        assert!(
            error
                .as_ref()
                .is_some_and(|e| e.contains("format version 2")),
            "{error:?}"
        );
    }
}
