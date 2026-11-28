//! The current state of every monitored stream.

use std::collections::VecDeque;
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
    pub cause: Observation,
}

#[derive(Debug, Clone)]
pub struct StreamState {
    pub spec: StreamSpec,
    pub health: Health,
    pub since: Option<SystemTime>,
    history: VecDeque<Observation>,
}

impl StreamState {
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
    transitions: VecDeque<Transition>,
}

impl Monitor {
    /// Streams keep the order given. A stream whose id was already seen is
    /// dropped, since two entries for one URL would be indistinguishable.
    pub fn new(specs: impl IntoIterator<Item = StreamSpec>, thresholds: Thresholds) -> Self {
        let mut streams: Vec<StreamState> = Vec::new();
        for spec in specs {
            if streams.iter().all(|stream| stream.spec.id != spec.id) {
                streams.push(StreamState {
                    spec,
                    health: Health::Unknown,
                    since: None,
                    history: VecDeque::with_capacity(HISTORY_LEN),
                });
            }
        }
        Self {
            thresholds,
            streams,
            transitions: VecDeque::new(),
        }
    }

    pub fn streams(&self) -> &[StreamState] {
        &self.streams
    }

    /// The last 1000 health changes across all streams, in recording order.
    pub fn transitions(&self) -> &VecDeque<Transition> {
        &self.transitions
    }

    /// Returns the updated stream and any change in health. An unknown stream
    /// id is ignored.
    pub fn record(
        &mut self,
        id: &StreamId,
        observation: Observation,
        at: SystemTime,
    ) -> Option<(&StreamState, Option<Transition>)> {
        let stream = self
            .streams
            .iter_mut()
            .find(|stream| stream.spec.id == *id)?;
        let from = stream.health;
        let to = health::classify(&observation, &self.thresholds);
        let transition = (to != from).then(|| {
            stream.health = to;
            stream.since = Some(at);
            let change = Transition {
                stream: id.clone(),
                from,
                to,
                at,
                cause: observation,
            };
            if self.transitions.len() == TRANSITION_LIMIT {
                self.transitions.pop_front();
            }
            self.transitions.push_back(change.clone());
            change
        });
        if stream.history.len() == HISTORY_LEN {
            stream.history.pop_front();
        }
        stream.history.push_back(observation);
        Some((stream, transition))
    }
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
                cause,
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
        for (seconds, event) in (2..1002).zip(log) {
            assert_eq!(event.at, at(seconds));
            assert_eq!(&event.stream, if seconds % 2 == 0 { &a } else { &b });
        }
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
}
