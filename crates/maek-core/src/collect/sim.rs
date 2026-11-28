//! Synthetic streams for `--demo` and for exercising front ends.
//!
//! A [`Sim`] is a deterministic generator: the same stream id always yields
//! the same sequence of observations, with long steady stretches broken by
//! short incidents (packet loss, a stalled stream, an outage).

use crate::model::{Observation, Sample, StreamId, Unmeasured, Unreachable};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Phase {
    Steady,
    Lossy,
    Stalled,
    Outage,
}

#[derive(Debug, Clone)]
pub struct Sim {
    rng: Rng,
    base_kbps: f64,
    fps: f64,
    phase: Phase,
    steps_left: u32,
}

impl Sim {
    pub fn new(id: &StreamId) -> Self {
        let mut rng = Rng::seeded(id.as_str());
        let base_kbps = rng.range(800.0, 8000.0);
        let fps = [15.0, 25.0, 30.0][rng.below(3)];
        Self {
            rng,
            base_kbps,
            fps,
            // An incident-length "previous phase" so the first step starts a
            // steady stretch.
            phase: Phase::Outage,
            steps_left: 0,
        }
    }

    /// Produces the next observation; call once per collection interval.
    pub fn step(&mut self) -> Observation {
        if self.steps_left == 0 {
            self.next_phase();
        }
        self.steps_left -= 1;

        let rng = &mut self.rng;
        match self.phase {
            Phase::Steady => Observation::Measured(sample(
                self.base_kbps * rng.range(0.95, 1.05),
                rng.range(0.0, 0.3),
                rng.range(1.0, 6.0),
                self.fps + rng.range(-0.5, 0.5),
            )),
            Phase::Lossy => Observation::Measured(sample(
                self.base_kbps * rng.range(0.6, 0.9),
                rng.range(3.0, 14.0),
                rng.range(30.0, 90.0),
                self.fps * rng.range(0.5, 0.9),
            )),
            Phase::Stalled => Observation::Unmeasured(Unmeasured::NoPackets),
            Phase::Outage => Observation::Unreachable(Unreachable::Timeout),
        }
    }

    fn next_phase(&mut self) {
        let rng = &mut self.rng;
        (self.phase, self.steps_left) = if self.phase == Phase::Steady {
            match rng.below(5) {
                0 => (Phase::Stalled, 3 + rng.below(6) as u32),
                1 => (Phase::Outage, 3 + rng.below(10) as u32),
                _ => (Phase::Lossy, 5 + rng.below(15) as u32),
            }
        } else {
            (Phase::Steady, 30 + rng.below(90) as u32)
        };
    }
}

fn sample(bitrate_kbps: f64, loss_pct: f64, jitter_ms: f64, fps: f64) -> Sample {
    const PACKET_BYTES: f64 = 1200.0;
    let packets_received = (bitrate_kbps * 1000.0 / 8.0 / PACKET_BYTES) as u64;
    let packets_lost = (packets_received as f64 * loss_pct / (100.0 - loss_pct)) as u64;
    Sample {
        bitrate_kbps,
        loss_pct,
        jitter_ms,
        fps: Some(fps),
        setup_latency_ms: None,
        packets_received,
        packets_lost,
    }
}

/// xorshift64*, seeded with FNV-1a. Small, and stable across Rust versions,
/// unlike `std`'s hasher.
#[derive(Debug, Clone)]
struct Rng(u64);

impl Rng {
    fn seeded(text: &str) -> Self {
        let hash = text.bytes().fold(0xcbf2_9ce4_8422_2325_u64, |hash, byte| {
            (hash ^ u64::from(byte)).wrapping_mul(0x0000_0100_0000_01b3)
        });
        Self(hash | 1)
    }

    fn next(&mut self) -> u64 {
        self.0 ^= self.0 >> 12;
        self.0 ^= self.0 << 25;
        self.0 ^= self.0 >> 27;
        self.0.wrapping_mul(0x2545_f491_4f6c_dd1d)
    }

    /// Uniform in `low..high`.
    fn range(&mut self, low: f64, high: f64) -> f64 {
        let unit = (self.next() >> 11) as f64 / (1u64 << 53) as f64;
        low + unit * (high - low)
    }

    /// Uniform in `0..bound`.
    fn below(&mut self, bound: usize) -> usize {
        self.range(0.0, bound as f64) as usize
    }
}

#[cfg(test)]
mod tests {
    use std::collections::HashSet;

    use super::*;
    use crate::health::{Health, Thresholds, classify};

    fn run(url: &str, steps: usize) -> Vec<Observation> {
        let mut sim = Sim::new(&StreamId::from_url(url));
        (0..steps).map(|_| sim.step()).collect()
    }

    #[test]
    fn same_stream_gives_the_same_sequence() {
        assert_eq!(run("rtsp://cam-a/s", 500), run("rtsp://cam-a/s", 500));
    }

    #[test]
    fn different_streams_differ() {
        assert_ne!(run("rtsp://cam-a/s", 50), run("rtsp://cam-b/s", 50));
    }

    #[test]
    fn starts_steady() {
        let limits = Thresholds::default();
        for url in ["rtsp://cam-a/s", "rtsp://cam-b/s", "rtp://239.1.1.1:5004"] {
            assert_eq!(classify(&run(url, 1)[0], &limits), Health::Healthy);
        }
    }

    #[test]
    fn visits_every_health_state_but_is_mostly_healthy() {
        let limits = Thresholds::default();
        let healths: Vec<_> = run("rtsp://cam-a/s", 5000)
            .iter()
            .map(|observation| classify(observation, &limits))
            .collect();
        let seen: HashSet<_> = healths.iter().copied().collect();
        assert_eq!(
            seen,
            HashSet::from([
                Health::Healthy,
                Health::Degraded,
                Health::Unmeasured,
                Health::Down
            ])
        );
        let healthy = healths.iter().filter(|h| **h == Health::Healthy).count();
        assert!(
            healthy > healths.len() * 3 / 4,
            "{healthy} of {}",
            healths.len()
        );
    }

    #[test]
    fn samples_are_plausible() {
        for observation in run("rtsp://cam-a/s", 2000) {
            let Observation::Measured(sample) = observation else {
                continue;
            };
            assert!((400.0..9000.0).contains(&sample.bitrate_kbps));
            assert!((0.0..100.0).contains(&sample.loss_pct));
            assert!(sample.jitter_ms > 0.0);
            assert!(sample.fps.is_some_and(|fps| fps > 0.0));
            assert!(sample.packets_received > 0);
        }
    }
}
