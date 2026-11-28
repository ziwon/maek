//! Which health changes to tell someone about: a problem alert when a stream
//! turns bad, and a recovery alert when it is healthy again.

use std::collections::{BTreeMap, BTreeSet};
use std::mem;
use std::time::{Duration, SystemTime};

use crate::health::Health;
use crate::model::StreamId;
use crate::monitor::{Monitor, Transition};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AlertRules {
    /// The states that raise a problem alert, among Degraded, Unmeasured
    /// and Down.
    pub notify: BTreeSet<Health>,
    /// Whether a recovery alert follows a problem alert.
    pub recovery: bool,
    /// After a problem alert, how long the same stream raises another only
    /// for a worse state.
    pub cooldown: Duration,
}

impl Default for AlertRules {
    fn default() -> Self {
        Self {
            notify: [Health::Unmeasured, Health::Down].into(),
            recovery: true,
            cooldown: Duration::from_secs(300),
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct Alert {
    pub kind: AlertKind,
    /// The change the alert reports.
    pub transition: Transition,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AlertKind {
    Problem,
    /// The stream is healthy again, after a problem alert for a change at
    /// `since`.
    Recovery {
        since: SystemTime,
    },
}

/// Decides which of the changes a [`Monitor`] logs raise an alert.
#[derive(Debug)]
pub struct Alerter {
    rules: AlertRules,
    /// How many of the monitor's changes this alerter has read.
    seen: u64,
    streams: BTreeMap<StreamId, Record>,
}

/// What a stream's alerts so far mean for its next one.
#[derive(Debug, Default)]
struct Record {
    /// The last problem alert sent: the state it reported, and when.
    last: Option<(Health, SystemTime)>,
    incident: Incident,
}

#[derive(Debug, Default)]
enum Incident {
    /// No problem alert is waiting for a recovery.
    #[default]
    Closed,
    /// A problem alert went out for a change at `since`, and the stream has
    /// not been healthy since.
    Open { since: SystemTime },
    /// A problem the cooldown held back. It goes out when the cooldown ends,
    /// unless the stream leaves that state first.
    Held(Transition),
}

impl Alerter {
    pub fn new(rules: AlertRules) -> Self {
        Self {
            rules,
            seen: 0,
            streams: BTreeMap::new(),
        }
    }

    /// Returns the alerts raised by the changes `monitor` logged since the
    /// last call, then the held problems whose cooldown is over at `now`.
    pub fn update(&mut self, monitor: &Monitor, now: SystemTime) -> Vec<Alert> {
        let (changes, seen) = monitor.transitions_since(self.seen);
        self.seen = seen;
        let mut alerts: Vec<Alert> = changes
            .filter_map(|change| self.on_transition(change))
            .collect();
        self.streams
            .retain(|id, _| monitor.streams().iter().any(|s| s.spec.id == *id));
        for record in self.streams.values_mut() {
            alerts.extend(record.due(&self.rules, now));
        }
        alerts
    }

    fn on_transition(&mut self, change: &Transition) -> Option<Alert> {
        // A first verdict, at startup, once added or once resumed, starts the
        // stream over: a resumed stream owes no recovery, and its next
        // problem is a new one.
        if change.from == Health::Unknown {
            self.streams.remove(&change.stream);
        }
        let record = self.streams.entry(change.stream.clone()).or_default();
        let kind = record.on_transition(&self.rules, change)?;
        Some(Alert {
            kind,
            transition: change.clone(),
        })
    }
}

impl Record {
    fn on_transition(&mut self, rules: &AlertRules, change: &Transition) -> Option<AlertKind> {
        if change.to == Health::Healthy {
            let Incident::Open { since } = mem::take(&mut self.incident) else {
                return None;
            };
            return rules.recovery.then_some(AlertKind::Recovery { since });
        }
        if !rules.notify.contains(&change.to) {
            if matches!(self.incident, Incident::Held(_)) {
                self.incident = Incident::Closed;
            }
            return None;
        }
        // Health orders the problem states from least to most bad.
        let cooling = self.last.is_some_and(|(reported, sent)| {
            change.to <= reported && elapsed(sent, change.at) < rules.cooldown
        });
        if cooling {
            if !matches!(self.incident, Incident::Open { .. }) {
                self.incident = Incident::Held(change.clone());
            }
            return None;
        }
        self.last = Some((change.to, change.at));
        if !matches!(self.incident, Incident::Open { .. }) {
            self.incident = Incident::Open { since: change.at };
        }
        Some(AlertKind::Problem)
    }

    /// The held problem, once the cooldown is over at `now`.
    fn due(&mut self, rules: &AlertRules, now: SystemTime) -> Option<Alert> {
        let Incident::Held(change) = &self.incident else {
            return None;
        };
        if self
            .last
            .is_some_and(|(_, sent)| elapsed(sent, now) < rules.cooldown)
        {
            return None;
        }
        let change = change.clone();
        self.last = Some((change.to, now));
        self.incident = Incident::Open { since: change.at };
        Some(Alert {
            kind: AlertKind::Problem,
            transition: change,
        })
    }
}

fn elapsed(from: SystemTime, to: SystemTime) -> Duration {
    to.duration_since(from).unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use std::time::UNIX_EPOCH;

    use super::*;
    use crate::health::Thresholds;
    use crate::model::{Observation, Sample, StreamSpec, Unmeasured, Unreachable};
    use Health::{Degraded, Down, Healthy, Paused, Unknown};
    use Step::{Readd, Remove, Tick, To};

    #[derive(Clone, Copy)]
    enum Step {
        /// Observe the stream in this state, or pause (`Paused`) or resume
        /// (`Unknown`) it.
        To(Health),
        /// Let time pass.
        Tick,
        Remove,
        /// Remove the stream and add it again before the alerter looks.
        Readd,
    }

    const PROBLEM: Option<AlertKind> = Some(AlertKind::Problem);

    fn at(seconds: u64) -> SystemTime {
        UNIX_EPOCH + Duration::from_secs(seconds)
    }

    fn recovered(since: u64) -> Option<AlertKind> {
        Some(AlertKind::Recovery { since: at(since) })
    }

    fn spec(name: &str) -> StreamSpec {
        StreamSpec::new(name, format!("rtsp://user:pw@cam-{name}/s"))
    }

    fn observation(health: Health) -> Observation {
        let measured = |loss_pct| {
            Observation::Measured(Sample {
                bitrate_kbps: 4000.0,
                loss_pct,
                jitter_ms: 2.0,
                fps: None,
                setup_latency_ms: None,
                packets_received: 400,
                packets_lost: 0,
            })
        };
        match health {
            Healthy => measured(0.0),
            Degraded => measured(3.0),
            Health::Unmeasured => Observation::Unmeasured(Unmeasured::NoPackets),
            Down => Observation::Unreachable(Unreachable::Timeout),
            Unknown | Paused => unreachable!("no observation is {health:?}"),
        }
    }

    /// Drives a monitor of streams `a` and `b` through `steps`, and checks
    /// the alerts each step raises. Each alert reports the stream's current
    /// state.
    fn check(rules: AlertRules, steps: &[(u64, &str, Step, Option<AlertKind>)]) {
        let mut monitor = Monitor::new([spec("a"), spec("b")], Thresholds::default());
        let mut alerter = Alerter::new(rules);
        for &(seconds, name, step, expected) in steps {
            let id = spec(name).id;
            let now = at(seconds);
            match step {
                To(Paused) => drop(monitor.pause(&id, now)),
                To(Unknown) => drop(monitor.resume(&id, now)),
                To(health) => drop(monitor.record(&id, observation(health), now)),
                Tick => {}
                Remove => drop(monitor.remove(&id)),
                Readd => {
                    monitor.remove(&id);
                    monitor.add(spec(name), now).unwrap();
                }
            }
            let alerts = alerter.update(&monitor, now);
            let kinds: Vec<_> = alerts.iter().map(|alert| alert.kind).collect();
            assert_eq!(kinds, Vec::from_iter(expected), "at {seconds}s for {name}");
            let health = monitor.streams().iter().find(|s| s.spec.id == id);
            for alert in alerts {
                assert_eq!(alert.transition.stream, id);
                assert_eq!(Some(alert.transition.to), health.map(|s| s.health));
            }
        }
    }

    #[test]
    fn a_first_verdict_alerts_only_when_it_is_a_problem() {
        check(
            AlertRules::default(),
            &[
                (0, "a", To(Healthy), None),
                (0, "b", To(Down), PROBLEM),
                (1, "a", To(Health::Unmeasured), PROBLEM),
            ],
        );
    }

    #[test]
    fn within_the_cooldown_only_a_worse_problem_alerts() {
        check(
            AlertRules::default(),
            &[
                (0, "a", To(Health::Unmeasured), PROBLEM),
                (1, "b", To(Down), PROBLEM),
                (2, "a", To(Down), PROBLEM),
                (3, "a", To(Health::Unmeasured), None),
                (4, "a", To(Down), None),
                (301, "a", Tick, None),
                (302, "a", To(Health::Unmeasured), PROBLEM),
                (303, "a", To(Healthy), recovered(0)),
            ],
        );
    }

    #[test]
    fn a_recovery_follows_only_a_reported_problem_and_is_never_delayed() {
        check(
            AlertRules::default(),
            &[
                (0, "a", To(Degraded), None),
                (1, "a", To(Healthy), None),
                (2, "a", To(Health::Unmeasured), PROBLEM),
                (3, "a", To(Degraded), None),
                (4, "a", To(Healthy), recovered(2)),
                (5, "a", To(Degraded), None),
                (6, "a", To(Healthy), None),
            ],
        );
    }

    #[test]
    fn the_rules_choose_the_states_and_whether_to_recover() {
        check(
            AlertRules {
                notify: [Degraded].into(),
                recovery: false,
                ..AlertRules::default()
            },
            &[
                (0, "a", To(Down), None),
                (1, "a", To(Degraded), PROBLEM),
                (2, "a", To(Healthy), None),
            ],
        );
    }

    #[test]
    fn a_flapping_stream_sends_one_problem_and_one_recovery_per_cooldown() {
        check(
            AlertRules::default(),
            &[
                (0, "a", To(Down), PROBLEM),
                (1, "a", To(Healthy), recovered(0)),
                (2, "a", To(Down), None),
                (3, "a", To(Healthy), None),
                (298, "a", To(Down), None),
                (299, "a", To(Healthy), None),
                (300, "a", To(Down), PROBLEM),
                (301, "a", To(Healthy), recovered(300)),
                (302, "a", To(Down), None),
            ],
        );
    }

    #[test]
    fn a_problem_the_cooldown_held_goes_out_when_it_ends() {
        check(
            AlertRules::default(),
            &[
                (0, "a", To(Down), PROBLEM),
                (1, "a", To(Healthy), recovered(0)),
                (2, "a", To(Down), None),
                (299, "a", Tick, None),
                (300, "a", Tick, PROBLEM),
                (301, "a", Tick, None),
                (310, "a", To(Healthy), recovered(2)),
                (400, "b", To(Down), PROBLEM),
                (401, "b", To(Healthy), recovered(400)),
                (402, "b", To(Down), None),
                (403, "b", To(Degraded), None),
                (700, "b", Tick, None),
            ],
        );
    }

    #[test]
    fn a_pause_never_alerts_and_drops_a_held_problem() {
        check(
            AlertRules::default(),
            &[
                (0, "a", To(Healthy), None),
                (1, "a", To(Paused), None),
                (2, "a", To(Down), None),
                (3, "b", To(Down), PROBLEM),
                (4, "b", To(Healthy), recovered(3)),
                (5, "b", To(Down), None),
                (6, "b", To(Paused), None),
                (400, "b", Tick, None),
            ],
        );
    }

    #[test]
    fn a_stream_paused_in_trouble_sends_no_recovery() {
        check(
            AlertRules::default(),
            &[
                (0, "a", To(Down), PROBLEM),
                (1, "a", To(Paused), None),
                (2, "a", To(Unknown), None),
                (3, "a", To(Healthy), None),
                (4, "a", To(Down), PROBLEM),
            ],
        );
    }

    #[test]
    fn a_problem_after_a_resume_alerts_as_a_new_one() {
        check(
            AlertRules::default(),
            &[
                (0, "a", To(Down), PROBLEM),
                (1, "a", To(Paused), None),
                (2, "a", To(Unknown), None),
                (3, "a", To(Down), PROBLEM),
                (4, "a", To(Healthy), recovered(3)),
            ],
        );
    }

    #[test]
    fn a_resumed_stream_turning_healthy_is_silent() {
        check(
            AlertRules::default(),
            &[
                (0, "a", To(Healthy), None),
                (1, "a", To(Paused), None),
                (2, "a", To(Unknown), None),
                (3, "a", To(Healthy), None),
            ],
        );
    }

    #[test]
    fn a_removed_stream_is_forgotten() {
        check(
            AlertRules::default(),
            &[
                (0, "a", To(Down), PROBLEM),
                (1, "a", To(Healthy), recovered(0)),
                (2, "a", To(Down), None),
                (3, "a", Remove, None),
                (400, "a", Tick, None),
                (401, "a", Readd, None),
                (402, "a", To(Down), PROBLEM),
                (403, "a", Readd, None),
                (404, "a", To(Healthy), None),
                (405, "a", To(Down), PROBLEM),
            ],
        );
    }
}
