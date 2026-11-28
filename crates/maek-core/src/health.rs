//! Turning an observation into a health verdict.
//!
//! This is the single place thresholds are applied. The UI, alerting and
//! history all consume [`Health`]; none of them re-derive it.

use crate::model::{Observation, Sample};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Health {
    /// No observation yet.
    Unknown,
    Healthy,
    Degraded,
    /// The server answers but no media could be measured.
    Unmeasured,
    Down,
    /// The operator stopped monitoring the stream. [`classify`] never returns
    /// it, so maintenance is not counted as downtime.
    Paused,
}

/// User-configurable limits. Exceeding a `degraded` limit yields
/// [`Health::Degraded`]; exceeding a `down` limit yields [`Health::Down`].
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Thresholds {
    pub loss_degraded_pct: f64,
    pub loss_down_pct: f64,
    pub jitter_degraded_ms: f64,
    pub min_bitrate_kbps: f64,
}

impl Default for Thresholds {
    fn default() -> Self {
        Self {
            loss_degraded_pct: 2.0,
            loss_down_pct: 10.0,
            jitter_degraded_ms: 50.0,
            min_bitrate_kbps: 10.0,
        }
    }
}

pub fn classify(observation: &Observation, limits: &Thresholds) -> Health {
    match observation {
        Observation::Unreachable(_) => Health::Down,
        Observation::Unmeasured(_) => Health::Unmeasured,
        Observation::Measured(sample) => classify_sample(sample, limits),
    }
}

fn classify_sample(sample: &Sample, limits: &Thresholds) -> Health {
    if sample.loss_pct > limits.loss_down_pct || sample.bitrate_kbps < limits.min_bitrate_kbps {
        Health::Down
    } else if sample.loss_pct > limits.loss_degraded_pct
        || sample.jitter_ms > limits.jitter_degraded_ms
    {
        Health::Degraded
    } else {
        Health::Healthy
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{Unmeasured, Unreachable};

    fn sample(bitrate_kbps: f64, loss_pct: f64, jitter_ms: f64) -> Observation {
        Observation::Measured(Sample {
            bitrate_kbps,
            loss_pct,
            jitter_ms,
            fps: None,
            setup_latency_ms: None,
            packets_received: 1000,
            packets_lost: 0,
        })
    }

    #[test]
    fn clean_sample_is_healthy() {
        let limits = Thresholds::default();
        assert_eq!(
            classify(&sample(4000.0, 0.1, 3.0), &limits),
            Health::Healthy
        );
    }

    #[test]
    fn loss_or_jitter_over_limit_is_degraded() {
        let limits = Thresholds::default();
        assert_eq!(
            classify(&sample(4000.0, 3.0, 3.0), &limits),
            Health::Degraded
        );
        assert_eq!(
            classify(&sample(4000.0, 0.1, 80.0), &limits),
            Health::Degraded
        );
    }

    #[test]
    fn heavy_loss_or_no_bitrate_is_down() {
        let limits = Thresholds::default();
        assert_eq!(classify(&sample(4000.0, 25.0, 3.0), &limits), Health::Down);
        assert_eq!(classify(&sample(2.0, 0.0, 0.0), &limits), Health::Down);
    }

    #[test]
    fn thresholds_are_honoured() {
        let strict = Thresholds {
            loss_degraded_pct: 0.5,
            ..Thresholds::default()
        };
        assert_eq!(
            classify(&sample(4000.0, 1.0, 3.0), &strict),
            Health::Degraded
        );
    }

    #[test]
    fn answering_without_media_is_not_healthy() {
        let limits = Thresholds::default();
        let observation = Observation::Unmeasured(Unmeasured::AuthRejected);
        assert_eq!(classify(&observation, &limits), Health::Unmeasured);
    }

    #[test]
    fn unreachable_is_down() {
        let limits = Thresholds::default();
        let observation = Observation::Unreachable(Unreachable::Timeout);
        assert_eq!(classify(&observation, &limits), Health::Down);
    }
}
