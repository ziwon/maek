//! The current state of every monitored stream.

use std::collections::VecDeque;
use std::fmt;
use std::time::SystemTime;

use crate::health::{self, Health, Thresholds};
use crate::model::{Observation, StreamId, StreamSpec};

/// Observations kept per stream, newest last.
pub const HISTORY_LEN: usize = 120;
const TRANSITION_LIMIT: usize = 1000;

#[derive(Debug, Clone, PartialEq)]
pub struct Transition {
    pub stream: StreamId,
    pub from: Health,
    pub to: Health,
    pub at: SystemTime,
    pub cause: Cause,
}

/// What changed a stream's health.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Cause {
    /// An observation that classified differently from the one before.
    Observed(Observation),
    /// The operator paused or resumed the stream.
    Operator,
}

/// [`Monitor::add`] was given a stream whose id is already monitored.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AlreadyMonitored(pub StreamId);

impl fmt::Display for AlreadyMonitored {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{} is already monitored", self.0)
    }
}

impl std::error::Error for AlreadyMonitored {}

#[derive(Debug, Clone)]
pub struct StreamState {
    pub spec: StreamSpec,
    pub health: Health,
    pub since: Option<SystemTime>,
    history: VecDeque<Observation>,
}

impl StreamState {
    fn new(spec: StreamSpec, since: Option<SystemTime>) -> Self {
        Self {
            spec,
            health: Health::Unknown,
            since,
            history: VecDeque::with_capacity(HISTORY_LEN),
        }
    }

    pub fn latest(&self) -> Option<&Observation> {
        self.history.back()
    }

    /// Up to [`HISTORY_LEN`] observations, oldest first.
    pub fn history(&self) -> &VecDeque<Observation> {
        &self.history
    }
}

#[derive(Debug, Clone)]
pub struct Monitor {
    thresholds: Thresholds,
    streams: Vec<StreamState>,
    log: Log,
}

/// The newest changes, and how many there have been in all.
#[derive(Debug, Clone, Default)]
struct Log {
    recent: VecDeque<Transition>,
    recorded: u64,
}

impl Monitor {
    /// Streams keep the order given. A stream whose id was already seen is
    /// dropped, since two entries for one URL would be indistinguishable.
    pub fn new(specs: impl IntoIterator<Item = StreamSpec>, thresholds: Thresholds) -> Self {
        let mut streams: Vec<StreamState> = Vec::new();
        for spec in specs {
            if streams.iter().all(|stream| stream.spec.id != spec.id) {
                streams.push(StreamState::new(spec, None));
            }
        }
        Self {
            thresholds,
            streams,
            log: Log::default(),
        }
    }

    pub fn streams(&self) -> &[StreamState] {
        &self.streams
    }

    /// The limits that classify every observation.
    pub fn thresholds(&self) -> &Thresholds {
        &self.thresholds
    }

    /// The last 1000 health changes across all streams, in recording order.
    pub fn transitions(&self) -> &VecDeque<Transition> {
        &self.log.recent
    }

    /// The changes recorded after the first `seen`, oldest first, and the
    /// count to pass as `seen` next time, so a reader takes every change
    /// once, whichever call made it. A reader more than 1000 changes behind
    /// misses the oldest of them.
    pub fn transitions_since(&self, seen: u64) -> (impl Iterator<Item = &Transition>, u64) {
        let held = self.log.recent.len();
        let new = self.log.recorded.saturating_sub(seen).min(held as u64) as usize;
        (self.log.recent.range(held - new..), self.log.recorded)
    }

    /// Appends a stream, [`Health::Unknown`] since `at`.
    pub fn add(
        &mut self,
        spec: StreamSpec,
        at: SystemTime,
    ) -> Result<&StreamState, AlreadyMonitored> {
        if self.streams.iter().any(|stream| stream.spec.id == spec.id) {
            return Err(AlreadyMonitored(spec.id));
        }
        let index = self.streams.len();
        self.streams.push(StreamState::new(spec, Some(at)));
        Ok(&self.streams[index])
    }

    /// Stops monitoring a stream and forgets its observations. Its past
    /// changes stay in [`Monitor::transitions`].
    pub fn remove(&mut self, id: &StreamId) -> Option<StreamSpec> {
        let index = self
            .streams
            .iter()
            .position(|stream| stream.spec.id == *id)?;
        Some(self.streams.remove(index).spec)
    }

    /// Returns `None` for an unknown stream or one already paused.
    pub fn pause(&mut self, id: &StreamId, at: SystemTime) -> Option<Transition> {
        let stream = self
            .streams
            .iter_mut()
            .find(|stream| stream.spec.id == *id && stream.health != Health::Paused)?;
        Some(change(
            &mut self.log,
            stream,
            Health::Paused,
            at,
            Cause::Operator,
        ))
    }

    /// Returns a paused stream to [`Health::Unknown`], so that its next
    /// observation decides its health. Returns `None` for any other stream.
    pub fn resume(&mut self, id: &StreamId, at: SystemTime) -> Option<Transition> {
        let stream = self
            .streams
            .iter_mut()
            .find(|stream| stream.spec.id == *id && stream.health == Health::Paused)?;
        Some(change(
            &mut self.log,
            stream,
            Health::Unknown,
            at,
            Cause::Operator,
        ))
    }

    /// Returns the updated stream and any change in health. An observation of
    /// an unknown or paused stream is ignored.
    pub fn record(
        &mut self,
        id: &StreamId,
        observation: Observation,
        at: SystemTime,
    ) -> Option<(&StreamState, Option<Transition>)> {
        let stream = self
            .streams
            .iter_mut()
            .find(|stream| stream.spec.id == *id && stream.health != Health::Paused)?;
        let to = health::classify(&observation, &self.thresholds);
        let transition = (to != stream.health)
            .then(|| change(&mut self.log, stream, to, at, Cause::Observed(observation)));
        if stream.history.len() == HISTORY_LEN {
            stream.history.pop_front();
        }
        stream.history.push_back(observation);
        Some((stream, transition))
    }
}

/// Moves `stream` to `to` and logs the change.
fn change(
    log: &mut Log,
    stream: &mut StreamState,
    to: Health,
    at: SystemTime,
    cause: Cause,
) -> Transition {
    let change = Transition {
        stream: stream.spec.id.clone(),
        from: stream.health,
        to,
        at,
        cause,
    };
    stream.health = to;
    stream.since = Some(at);
    if log.recent.len() == TRANSITION_LIMIT {
        log.recent.pop_front();
    }
    log.recent.push_back(change.clone());
    log.recorded += 1;
    change
}

#[cfg(test)]
mod tests {
    use std::time::{Duration, UNIX_EPOCH};

    use super::*;
    use crate::model::{Sample, Unmeasured, Unreachable};

    fn at(seconds: u64) -> SystemTime {
        UNIX_EPOCH + Duration::from_secs(seconds)
    }

    fn measured(loss_pct: f64) -> Observation {
        Observation::Measured(Sample {
            bitrate_kbps: 4000.0,
            loss_pct,
            jitter_ms: 2.0,
            fps: None,
            setup_latency_ms: None,
            packets_received: 400,
            packets_lost: 0,
        })
    }

    fn monitor() -> Monitor {
        Monitor::new(
            [
                StreamSpec::new("a", "rtsp://cam-a/s"),
                StreamSpec::new("b", "rtsp://cam-b/s"),
            ],
            Thresholds::default(),
        )
    }

    #[test]
    fn streams_start_unknown_in_the_given_order() {
        let monitor = monitor();
        let names: Vec<_> = monitor
            .streams()
            .iter()
            .map(|s| s.spec.name.as_str())
            .collect();
        assert_eq!(names, ["a", "b"]);
        assert!(
            monitor
                .streams()
                .iter()
                .all(|s| s.health == Health::Unknown)
        );
        assert_eq!(monitor.streams()[0].latest(), None);
        assert!(monitor.streams().iter().all(|s| s.since.is_none()));
        assert!(monitor.transitions().is_empty());
    }

    #[test]
    fn recording_updates_health_of_that_stream_only() {
        let mut monitor = monitor();
        let b = monitor.streams()[1].spec.id.clone();
        monitor.record(&b, measured(0.0), at(1));
        assert_eq!(monitor.streams()[0].health, Health::Unknown);
        assert_eq!(monitor.streams()[1].health, Health::Healthy);

        monitor.record(&b, Observation::Unreachable(Unreachable::Timeout), at(2));
        assert_eq!(monitor.streams()[1].health, Health::Down);
        assert_eq!(
            monitor.streams()[1].latest(),
            Some(&Observation::Unreachable(Unreachable::Timeout))
        );
        assert_eq!(monitor.streams()[1].history().len(), 2);
    }

    #[test]
    fn each_change_reports_its_cause_and_starts_a_new_duration() {
        let mut monitor = monitor();
        let a = monitor.streams()[0].spec.id.clone();
        let mut expected = Vec::new();
        for (seconds, from, to, cause) in [
            (
                1,
                Health::Unknown,
                Health::Down,
                Observation::Unreachable(Unreachable::Timeout),
            ),
            (
                2,
                Health::Down,
                Health::Unmeasured,
                Observation::Unmeasured(Unmeasured::NoPackets),
            ),
            (3, Health::Unmeasured, Health::Degraded, measured(3.0)),
            (4, Health::Degraded, Health::Healthy, measured(0.1)),
        ] {
            let time = at(seconds);
            let (state, change) = monitor.record(&a, cause, time).unwrap();
            let event = Transition {
                stream: a.clone(),
                from,
                to,
                at: time,
                cause: Cause::Observed(cause),
            };
            assert_eq!(change.as_ref(), Some(&event));
            assert_eq!((state.health, state.since), (to, Some(time)));
            expected.push(event);
        }
        assert_eq!(monitor.transitions(), &expected);
    }

    #[test]
    fn repeated_health_updates_the_observation_and_preserves_since() {
        let mut monitor = monitor();
        let a = monitor.streams()[0].spec.id.clone();
        monitor.record(&a, measured(0.0), at(5));
        let (state, change) = monitor.record(&a, measured(0.5), at(10)).unwrap();
        assert_eq!(change, None);
        assert_eq!(state.since, Some(at(5)));
        assert_eq!(state.latest(), Some(&measured(0.5)));
        assert_eq!(monitor.transitions().len(), 1);
    }

    #[test]
    fn retains_the_last_thousand_changes_across_streams_in_order() {
        let mut monitor = monitor();
        let a = monitor.streams()[0].spec.id.clone();
        let b = monitor.streams()[1].spec.id.clone();
        for i in 0..501 {
            let cause = measured(if i % 2 == 0 { 0.0 } else { 3.0 });
            monitor.record(&a, cause, at(2 * i));
            monitor.record(&b, cause, at(2 * i + 1));
        }
        let log = monitor.transitions();
        assert_eq!(log.len(), 1000);
        let (behind, recorded) = monitor.transitions_since(0);
        assert_eq!((behind.count(), recorded), (1000, 1002));
        for (seconds, event) in (2..1002).zip(log) {
            assert_eq!(event.at, at(seconds));
            assert_eq!(&event.stream, if seconds % 2 == 0 { &a } else { &b });
        }
    }

    #[test]
    fn a_reader_gets_each_change_once_from_every_source() {
        let mut monitor = monitor();
        let a = monitor.streams()[0].spec.id.clone();
        let mut seen = 0;
        let mut read = |monitor: &Monitor| {
            let (changes, next) = monitor.transitions_since(seen);
            let changes: Vec<_> = changes.map(|change| (change.from, change.to)).collect();
            seen = next;
            changes
        };
        assert_eq!(read(&monitor), []);

        monitor.record(&a, measured(0.0), at(1));
        monitor.record(&a, measured(0.0), at(2));
        assert_eq!(read(&monitor), [(Health::Unknown, Health::Healthy)]);
        assert_eq!(read(&monitor), []);

        monitor.pause(&a, at(3));
        monitor.resume(&a, at(4));
        monitor.record(&a, measured(3.0), at(5));
        assert_eq!(
            read(&monitor),
            [
                (Health::Healthy, Health::Paused),
                (Health::Paused, Health::Unknown),
                (Health::Unknown, Health::Degraded),
            ]
        );

        for i in 0..1001 {
            monitor.record(&a, measured(if i % 2 == 0 { 0.0 } else { 3.0 }), at(6 + i));
        }
        let behind = read(&monitor);
        assert_eq!(behind.len(), 1000);
        assert_eq!(behind.last(), Some(&(Health::Degraded, Health::Healthy)));
    }

    #[test]
    fn history_is_bounded_and_keeps_the_newest() {
        let mut monitor = monitor();
        let a = monitor.streams()[0].spec.id.clone();
        for i in 0..HISTORY_LEN + 10 {
            monitor.record(&a, measured(i as f64), at(i as u64));
        }
        let history = monitor.streams()[0].history();
        assert_eq!(history.len(), HISTORY_LEN);
        assert_eq!(history.front(), Some(&measured(10.0)));
        assert_eq!(history.back(), Some(&measured((HISTORY_LEN + 9) as f64)));
    }

    #[test]
    fn duplicate_and_unknown_streams_are_ignored() {
        let mut monitor = Monitor::new(
            [
                StreamSpec::new("first", "rtsp://user:pw@cam/s"),
                StreamSpec::new("second", "rtsp://cam/s"),
            ],
            Thresholds::default(),
        );
        assert_eq!(monitor.streams().len(), 1);
        assert_eq!(monitor.streams()[0].spec.name, "first");

        let recorded = monitor.record(
            &StreamId::from_url("rtsp://elsewhere/s"),
            measured(0.0),
            at(1),
        );
        assert!(recorded.is_none());
        assert_eq!(monitor.streams()[0].health, Health::Unknown);
        assert!(monitor.transitions().is_empty());
    }

    fn names(monitor: &Monitor) -> Vec<&str> {
        monitor
            .streams()
            .iter()
            .map(|s| s.spec.name.as_str())
            .collect()
    }

    fn changes(monitor: &Monitor) -> Vec<(Health, Health)> {
        monitor
            .transitions()
            .iter()
            .map(|change| (change.from, change.to))
            .collect()
    }

    #[test]
    fn an_added_stream_is_unknown_from_when_it_was_added() {
        let mut monitor = monitor();
        let added = monitor
            .add(StreamSpec::new("c", "rtsp://user:pw@cam-c/s"), at(7))
            .unwrap();
        assert_eq!(added.spec.id.as_str(), "rtsp://cam-c/s");
        assert_eq!((added.health, added.since), (Health::Unknown, Some(at(7))));
        assert!(added.history().is_empty());
        assert_eq!(names(&monitor), ["a", "b", "c"]);

        let c = StreamId::from_url("rtsp://cam-c/s");
        let (state, change) = monitor.record(&c, measured(0.0), at(8)).unwrap();
        assert_eq!(state.health, Health::Healthy);
        assert_eq!(
            change.map(|change| (change.from, change.to)),
            Some((Health::Unknown, Health::Healthy))
        );
    }

    #[test]
    fn adding_a_monitored_url_again_is_refused_whatever_its_credentials() {
        let mut monitor = monitor();
        let a = monitor.streams()[0].spec.id.clone();
        monitor.record(&a, measured(0.0), at(1));
        let refused = monitor
            .add(StreamSpec::new("again", "rtsp://user:pw@cam-a/s"), at(2))
            .unwrap_err();
        assert_eq!(refused, AlreadyMonitored(a));
        assert_eq!(names(&monitor), ["a", "b"]);
        assert_eq!(monitor.streams()[0].health, Health::Healthy);
        assert_eq!(monitor.streams()[0].history().len(), 1);
    }

    #[test]
    fn a_removed_stream_is_forgotten_but_its_changes_stay_in_the_log() {
        let mut monitor = monitor();
        let a = monitor.streams()[0].spec.id.clone();
        let b = monitor.streams()[1].spec.id.clone();
        monitor.record(&a, measured(0.0), at(1));
        monitor.record(&b, measured(0.0), at(2));

        let removed = monitor.remove(&a).unwrap();
        assert_eq!(
            (removed.name.as_str(), removed.url.as_str()),
            ("a", "rtsp://cam-a/s")
        );
        assert_eq!(names(&monitor), ["b"]);
        assert!(monitor.record(&a, measured(3.0), at(3)).is_none());
        assert!(monitor.remove(&a).is_none());
        let log: Vec<_> = monitor
            .transitions()
            .iter()
            .map(|change| (&change.stream, change.at))
            .collect();
        assert_eq!(log, [(&a, at(1)), (&b, at(2))]);

        let again = monitor.add(removed, at(4)).unwrap();
        assert_eq!(again.health, Health::Unknown);
        assert!(again.history().is_empty());
    }

    #[test]
    fn pause_and_resume_are_changes_the_operator_causes() {
        let mut monitor = monitor();
        let a = monitor.streams()[0].spec.id.clone();
        monitor.record(&a, measured(0.0), at(1));

        let operator = |from, to, seconds| Transition {
            stream: a.clone(),
            from,
            to,
            at: at(seconds),
            cause: Cause::Operator,
        };
        assert_eq!(
            monitor.pause(&a, at(5)),
            Some(operator(Health::Healthy, Health::Paused, 5))
        );
        let state = &monitor.streams()[0];
        assert_eq!((state.health, state.since), (Health::Paused, Some(at(5))));
        assert_eq!(monitor.pause(&a, at(6)), None);

        assert_eq!(
            monitor.resume(&a, at(9)),
            Some(operator(Health::Paused, Health::Unknown, 9))
        );
        let state = &monitor.streams()[0];
        assert_eq!((state.health, state.since), (Health::Unknown, Some(at(9))));
        assert_eq!(monitor.resume(&a, at(10)), None);

        let (state, _) = monitor.record(&a, measured(3.0), at(11)).unwrap();
        assert_eq!(
            (state.health, state.since),
            (Health::Degraded, Some(at(11)))
        );
        assert_eq!(
            changes(&monitor),
            [
                (Health::Unknown, Health::Healthy),
                (Health::Healthy, Health::Paused),
                (Health::Paused, Health::Unknown),
                (Health::Unknown, Health::Degraded),
            ]
        );
    }

    #[test]
    fn only_a_monitored_stream_pauses_and_only_a_paused_one_resumes() {
        let mut monitor = monitor();
        let elsewhere = StreamId::from_url("rtsp://elsewhere/s");
        assert_eq!(monitor.pause(&elsewhere, at(1)), None);
        assert_eq!(monitor.resume(&elsewhere, at(1)), None);
        let b = monitor.streams()[1].spec.id.clone();
        assert_eq!(monitor.resume(&b, at(1)), None);
        assert_eq!(monitor.streams()[1].health, Health::Unknown);
        assert!(monitor.transitions().is_empty());

        let paused = monitor.pause(&b, at(2)).unwrap();
        assert_eq!((paused.from, paused.to), (Health::Unknown, Health::Paused));
    }

    #[test]
    fn observations_of_a_paused_stream_are_ignored() {
        let mut monitor = monitor();
        let a = monitor.streams()[0].spec.id.clone();
        monitor.record(&a, measured(0.0), at(1));
        monitor.pause(&a, at(2));

        let late = monitor.record(&a, Observation::Unreachable(Unreachable::Timeout), at(3));
        assert!(late.is_none());
        let state = &monitor.streams()[0];
        assert_eq!((state.health, state.since), (Health::Paused, Some(at(2))));
        assert_eq!(state.history().len(), 1);
        assert_eq!(state.latest(), Some(&measured(0.0)));
        assert_eq!(changes(&monitor).len(), 2);
    }
}
