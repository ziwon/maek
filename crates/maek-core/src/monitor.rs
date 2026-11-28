//! The current state of every monitored stream.

use std::collections::VecDeque;

use crate::health::{self, Health, Thresholds};
use crate::model::{Observation, StreamId, StreamSpec};

/// Observations kept per stream, newest last.
pub const HISTORY_LEN: usize = 120;

#[derive(Debug, Clone)]
pub struct StreamState {
    pub spec: StreamSpec,
    pub health: Health,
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
                    history: VecDeque::with_capacity(HISTORY_LEN),
                });
            }
        }
        Self {
            thresholds,
            streams,
        }
    }

    pub fn streams(&self) -> &[StreamState] {
        &self.streams
    }

    /// Stores a collector's result and returns the updated stream, or `None`
    /// for a stream that is not monitored.
    pub fn record(&mut self, id: &StreamId, observation: Observation) -> Option<&StreamState> {
        let stream = self
            .streams
            .iter_mut()
            .find(|stream| stream.spec.id == *id)?;
        stream.health = health::classify(&observation, &self.thresholds);
        if stream.history.len() == HISTORY_LEN {
            stream.history.pop_front();
        }
        stream.history.push_back(observation);
        Some(stream)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{Sample, Unreachable};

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
    }

    #[test]
    fn recording_updates_health_of_that_stream_only() {
        let mut monitor = monitor();
        let b = monitor.streams()[1].spec.id.clone();
        monitor.record(&b, measured(0.0));
        assert_eq!(monitor.streams()[0].health, Health::Unknown);
        assert_eq!(monitor.streams()[1].health, Health::Healthy);

        monitor.record(&b, Observation::Unreachable(Unreachable::Timeout));
        assert_eq!(monitor.streams()[1].health, Health::Down);
        assert_eq!(
            monitor.streams()[1].latest(),
            Some(&Observation::Unreachable(Unreachable::Timeout))
        );
        assert_eq!(monitor.streams()[1].history().len(), 2);
    }

    #[test]
    fn history_is_bounded_and_keeps_the_newest() {
        let mut monitor = monitor();
        let a = monitor.streams()[0].spec.id.clone();
        for i in 0..HISTORY_LEN + 10 {
            monitor.record(&a, measured(i as f64));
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

        let recorded = monitor.record(&StreamId::from_url("rtsp://elsewhere/s"), measured(0.0));
        assert!(recorded.is_none());
        assert_eq!(monitor.streams()[0].health, Health::Unknown);
    }
}
