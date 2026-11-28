//! Turning the RTP packets of one track into samples.

use std::num::NonZeroU32;
use std::time::Duration;

use maek_proto::rtp::{Packet, Receiver, ReceiverStats};

use crate::model::Sample;

/// Accumulates the packets of one track and yields a [`Sample`] per window.
#[derive(Debug)]
pub struct Track {
    clock_rate: NonZeroU32,
    counts_frames: bool,
    source: Option<(u32, Receiver)>,
    /// Receiver counters as of the previous sample.
    reported: ReceiverStats,
    bytes: u64,
    frames: u64,
}

impl Track {
    /// `counts_frames` is for video, where the RTP marker bit ends a frame.
    pub fn new(clock_rate: NonZeroU32, counts_frames: bool) -> Self {
        Self {
            clock_rate,
            counts_frames,
            source: None,
            reported: ReceiverStats::default(),
            bytes: 0,
            frames: 0,
        }
    }

    /// Takes one datagram, with its arrival time since any fixed instant.
    pub fn packet(&mut self, data: &[u8], arrival: Duration) {
        let Ok(packet) = Packet::parse(data) else {
            return;
        };
        // RTCP sharing the port parses as RTP with one of these payload
        // types, which RFC 5761 §4 reserves for exactly that reason.
        if (72..=76).contains(&packet.payload_type) {
            return;
        }
        let receiver = match &mut self.source {
            Some((ssrc, receiver)) if *ssrc == packet.ssrc => receiver,
            // First packet, or the sender started a new source.
            source => {
                self.reported = ReceiverStats::default();
                &mut source
                    .insert((packet.ssrc, Receiver::new(self.clock_rate)))
                    .1
            }
        };
        receiver.record(packet.sequence, packet.timestamp, arrival);
        self.bytes += data.len() as u64;
        self.frames += u64::from(packet.marker);
    }

    /// The sample for the window since the previous call, or `None` if no
    /// packet arrived in it.
    pub fn sample(&mut self, window: Duration, setup_latency_ms: Option<f64>) -> Option<Sample> {
        let bytes = std::mem::take(&mut self.bytes);
        let frames = std::mem::take(&mut self.frames);
        let stats = self.source.as_ref()?.1.stats();
        let received = stats.received - self.reported.received;
        let expected = stats.expected - self.reported.expected;
        self.reported = stats;
        if received == 0 {
            return None;
        }

        let lost = expected.saturating_sub(received);
        let seconds = window.as_secs_f64();
        Some(Sample {
            bitrate_kbps: bytes as f64 * 8.0 / 1000.0 / seconds,
            loss_pct: lost as f64 / expected.max(1) as f64 * 100.0,
            jitter_ms: stats.jitter.as_secs_f64() * 1000.0,
            fps: self.counts_frames.then(|| frames as f64 / seconds),
            setup_latency_ms,
            packets_received: received,
            packets_lost: lost,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::super::testing::rtp;
    use super::*;

    const SECOND: Duration = Duration::from_secs(1);

    fn video() -> Track {
        Track::new(NonZeroU32::new(90_000).unwrap(), true)
    }

    #[test]
    fn a_window_without_packets_has_no_sample() {
        let mut track = video();
        assert_eq!(track.sample(SECOND, None), None);
        track.packet(&rtp(1, 7, false), Duration::ZERO);
        assert!(track.sample(SECOND, None).is_some());
        assert_eq!(track.sample(SECOND, None), None);
    }

    #[test]
    fn a_sample_covers_only_its_own_window() {
        let mut track = video();
        for sequence in [0, 1, 2, 3] {
            track.packet(&rtp(sequence, 7, sequence == 3), Duration::ZERO);
        }
        let first = track.sample(SECOND * 2, Some(12.5)).unwrap();
        assert_eq!((first.packets_received, first.packets_lost), (4, 0));
        assert_eq!(first.loss_pct, 0.0);
        assert_eq!(first.bitrate_kbps, (4 * 112 * 8) as f64 / 1000.0 / 2.0);
        assert_eq!(first.fps, Some(0.5));
        assert_eq!(first.setup_latency_ms, Some(12.5));

        // Sequence numbers 4 and 5 never arrive.
        for sequence in [6, 7] {
            track.packet(&rtp(sequence, 7, false), Duration::ZERO);
        }
        let second = track.sample(SECOND, None).unwrap();
        assert_eq!((second.packets_received, second.packets_lost), (2, 2));
        assert_eq!(second.loss_pct, 50.0);
        assert_eq!(second.fps, Some(0.0));
        assert_eq!(second.setup_latency_ms, None);
    }

    #[test]
    fn a_new_source_starts_counting_afresh() {
        let mut track = video();
        for sequence in 0..10 {
            track.packet(&rtp(sequence, 7, false), Duration::ZERO);
        }
        track.sample(SECOND, None).unwrap();
        for sequence in 500..503 {
            track.packet(&rtp(sequence, 8, false), Duration::ZERO);
        }
        let sample = track.sample(SECOND, None).unwrap();
        assert_eq!((sample.packets_received, sample.packets_lost), (3, 0));
    }

    #[test]
    fn tracks_that_do_not_count_frames_report_no_frame_rate() {
        let mut track = Track::new(NonZeroU32::new(8000).unwrap(), false);
        track.packet(&rtp(1, 7, true), Duration::ZERO);
        assert_eq!(track.sample(SECOND, None).unwrap().fps, None);
    }

    #[test]
    fn garbage_and_multiplexed_rtcp_are_not_counted() {
        let mut track = video();
        track.packet(b"junk", Duration::ZERO);
        // An RTCP sender report: version 2, packet type 200.
        let mut sender_report = vec![0x80, 200, 0, 6];
        sender_report.resize(28, 0);
        track.packet(&sender_report, Duration::ZERO);
        assert_eq!(track.sample(SECOND, None), None);

        // RTCP between RTP packets must not look like a new source.
        track.packet(&rtp(1, 7, false), Duration::ZERO);
        track.packet(&sender_report, Duration::ZERO);
        track.packet(&rtp(3, 7, false), Duration::ZERO);
        let sample = track.sample(SECOND, None).unwrap();
        assert_eq!((sample.packets_received, sample.packets_lost), (2, 1));
    }
}
