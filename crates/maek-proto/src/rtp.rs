//! RTP (RFC 3550): header parsing and per-SSRC receiver statistics —
//! extended sequence numbers across wraparound, loss, reordering and
//! interarrival jitter.

use std::num::NonZeroU32;
use std::time::Duration;

use thiserror::Error;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Error)]
pub enum RtpError {
    #[error("not an RTP version 2 packet")]
    Version,
    #[error("RTP packet is shorter than its header says")]
    Truncated,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Packet<'a> {
    /// For video, set on the last packet of a frame.
    pub marker: bool,
    pub payload_type: u8,
    pub sequence: u16,
    pub timestamp: u32,
    pub ssrc: u32,
    /// The payload with CSRCs, header extension and padding removed.
    pub payload: &'a [u8],
}

impl<'a> Packet<'a> {
    pub fn parse(data: &'a [u8]) -> Result<Self, RtpError> {
        const FIXED_HEADER: usize = 12;
        let header = data
            .first_chunk::<FIXED_HEADER>()
            .ok_or(RtpError::Truncated)?;
        if header[0] >> 6 != 2 {
            return Err(RtpError::Version);
        }
        let has_padding = header[0] & 0x20 != 0;
        let has_extension = header[0] & 0x10 != 0;
        let csrc_count = usize::from(header[0] & 0x0f);

        let mut start = FIXED_HEADER + csrc_count * 4;
        if has_extension {
            let extension = data.get(start..start + 4).ok_or(RtpError::Truncated)?;
            let words = usize::from(u16::from_be_bytes([extension[2], extension[3]]));
            start += 4 + words * 4;
        }
        let mut end = data.len();
        if has_padding {
            let padding = usize::from(data[end - 1]);
            if padding == 0 {
                return Err(RtpError::Truncated);
            }
            end = end.checked_sub(padding).ok_or(RtpError::Truncated)?;
        }

        Ok(Self {
            marker: header[1] & 0x80 != 0,
            payload_type: header[1] & 0x7f,
            sequence: u16::from_be_bytes([header[2], header[3]]),
            timestamp: u32::from_be_bytes([header[4], header[5], header[6], header[7]]),
            ssrc: u32::from_be_bytes([header[8], header[9], header[10], header[11]]),
            payload: data.get(start..end).ok_or(RtpError::Truncated)?,
        })
    }

    /// The SSRC and sequence number, from the fixed header alone, so that
    /// the first 12 bytes of a datagram are enough. `None` when they are not
    /// an RTP version 2 header.
    pub fn ssrc_and_sequence(header: &[u8]) -> Option<(u32, u16)> {
        let header = header.first_chunk::<12>()?;
        (header[0] >> 6 == 2).then(|| {
            (
                u32::from_be_bytes([header[8], header[9], header[10], header[11]]),
                u16::from_be_bytes([header[2], header[3]]),
            )
        })
    }
}

/// A forward jump larger than this is not loss but a new sequence space.
const MAX_DROPOUT: u16 = 3000;
/// A packet at most this far behind the newest one is late, not a restart.
const MAX_MISORDER: u16 = 100;

/// Cumulative counters of a [`Receiver`]. Subtract two snapshots to get the
/// figures for the interval between them.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct ReceiverStats {
    /// Packets the sender is known to have sent, from the sequence numbers.
    pub expected: u64,
    pub received: u64,
    /// Packets that arrived after a newer one, or twice.
    pub out_of_order: u64,
    /// Times the sender started a new sequence space.
    pub restarts: u64,
    /// Interarrival jitter, RFC 3550 §6.4.1.
    pub jitter: Duration,
}

impl ReceiverStats {
    pub fn lost(&self) -> u64 {
        self.expected.saturating_sub(self.received)
    }
}

/// Receiver-side statistics for the packets of one SSRC.
///
/// The caller demultiplexes by SSRC and supplies each packet's arrival time
/// as a duration since any fixed monotonic instant.
#[derive(Debug, Clone)]
pub struct Receiver {
    clock_rate: f64,
    run: Option<Run>,
    /// Totals of the runs that ended with a sender restart.
    finished_expected: u64,
    finished_received: u64,
    restart_candidate: Option<u16>,
    out_of_order: u64,
    restarts: u64,
    /// In RTP timestamp units.
    jitter: f64,
    previous: Option<(Duration, u32)>,
}

/// One unbroken sequence space, tracked with 64-bit extended sequence numbers.
#[derive(Debug, Clone, Copy)]
struct Run {
    lowest: u64,
    highest: u64,
    received: u64,
}

impl Run {
    fn start(sequence: u16) -> Self {
        // Offset by one cycle so that packets arriving late, before the first
        // one seen, still have a non-negative extended sequence number.
        let extended = (1 << 16) + u64::from(sequence);
        Self {
            lowest: extended,
            highest: extended,
            received: 1,
        }
    }

    fn expected(&self) -> u64 {
        self.highest - self.lowest + 1
    }
}

impl Receiver {
    pub fn new(clock_rate: NonZeroU32) -> Self {
        Self {
            clock_rate: f64::from(clock_rate.get()),
            run: None,
            finished_expected: 0,
            finished_received: 0,
            restart_candidate: None,
            out_of_order: 0,
            restarts: 0,
            jitter: 0.0,
            previous: None,
        }
    }

    pub fn record(&mut self, sequence: u16, timestamp: u32, arrival: Duration) {
        let Some(run) = &mut self.run else {
            self.run = Some(Run::start(sequence));
            self.previous = Some((arrival, timestamp));
            return;
        };

        let ahead = sequence.wrapping_sub(run.highest as u16);
        let behind = ahead.wrapping_neg();
        if ahead == 0 {
            self.out_of_order += 1;
        } else if ahead < MAX_DROPOUT {
            run.highest += u64::from(ahead);
            run.received += 1;
        } else if behind <= MAX_MISORDER {
            run.lowest = run.lowest.min(run.highest - u64::from(behind));
            run.received += 1;
            self.out_of_order += 1;
        } else if self.restart_candidate == Some(sequence) {
            // Two consecutive packets from elsewhere in the sequence space:
            // the sender restarted (RFC 3550 §A.1).
            self.finished_expected += run.expected();
            self.finished_received += run.received;
            *run = Run::start(sequence);
            self.restarts += 1;
            self.restart_candidate = None;
            self.previous = Some((arrival, timestamp));
            return;
        } else {
            self.restart_candidate = Some(sequence.wrapping_add(1));
            return;
        }
        self.restart_candidate = None;
        self.update_jitter(timestamp, arrival);
    }

    fn update_jitter(&mut self, timestamp: u32, arrival: Duration) {
        if let Some((previous_arrival, previous_timestamp)) = self.previous {
            let arrival_delta =
                (arrival.as_secs_f64() - previous_arrival.as_secs_f64()) * self.clock_rate;
            // Reinterpreting the wrapped difference as signed handles both
            // timestamp wraparound and packets that go back in time.
            let timestamp_delta = f64::from(timestamp.wrapping_sub(previous_timestamp) as i32);
            let deviation = (arrival_delta - timestamp_delta).abs();
            self.jitter += (deviation - self.jitter) / 16.0;
        }
        self.previous = Some((arrival, timestamp));
    }

    pub fn stats(&self) -> ReceiverStats {
        let (expected, received) = self
            .run
            .map_or((0, 0), |run| (run.expected(), run.received));
        ReceiverStats {
            expected: self.finished_expected + expected,
            received: self.finished_received + received,
            out_of_order: self.out_of_order,
            restarts: self.restarts,
            jitter: Duration::from_secs_f64(self.jitter / self.clock_rate),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const VIDEO_CLOCK: NonZeroU32 = NonZeroU32::new(90_000).unwrap();

    /// Feeds sequence numbers with perfectly paced timestamps.
    fn receive(sequences: impl IntoIterator<Item = u16>) -> ReceiverStats {
        let mut receiver = Receiver::new(VIDEO_CLOCK);
        for (index, sequence) in sequences.into_iter().enumerate() {
            let index = index as u32;
            receiver.record(sequence, index * 3000, Duration::from_millis(33) * index);
        }
        receiver.stats()
    }

    fn header(first: u8, second: u8) -> Vec<u8> {
        let mut packet = vec![first, second, 0x12, 0x34];
        packet.extend_from_slice(&0xdead_beef_u32.to_be_bytes());
        packet.extend_from_slice(&0x0102_0304_u32.to_be_bytes());
        packet
    }

    #[test]
    fn parses_a_plain_packet() {
        let mut data = header(0x80, 0x80 | 96);
        data.extend_from_slice(b"payload");
        assert_eq!(
            Packet::parse(&data),
            Ok(Packet {
                marker: true,
                payload_type: 96,
                sequence: 0x1234,
                timestamp: 0xdead_beef,
                ssrc: 0x0102_0304,
                payload: b"payload",
            })
        );
    }

    #[test]
    fn reads_ssrc_and_sequence_from_the_fixed_header_alone() {
        // V=2, P=1, X=1, CC=2, with none of what those flags announce.
        let data = header(0x80 | 0x20 | 0x10 | 2, 33);
        assert_eq!(
            Packet::ssrc_and_sequence(&data),
            Some((0x0102_0304, 0x1234))
        );
        assert_eq!(Packet::ssrc_and_sequence(&header(0x40, 96)), None);
        assert_eq!(Packet::ssrc_and_sequence(&data[..11]), None);
    }

    #[test]
    fn skips_csrcs_extension_and_padding() {
        // V=2, P=1, X=1, CC=2
        let mut data = header(0x80 | 0x20 | 0x10 | 2, 33);
        data.extend_from_slice(&[0; 8]); // two CSRCs
        data.extend_from_slice(&[0xbe, 0xde, 0x00, 0x01]); // extension, one word
        data.extend_from_slice(&[9; 4]);
        data.extend_from_slice(b"data");
        data.extend_from_slice(&[0, 0, 3]); // three bytes of padding
        let packet = Packet::parse(&data).unwrap();
        assert!(!packet.marker);
        assert_eq!(packet.payload_type, 33);
        assert_eq!(packet.payload, b"data");
    }

    #[test]
    fn rejects_malformed_packets() {
        assert_eq!(Packet::parse(&[0x80; 11]), Err(RtpError::Truncated));
        assert_eq!(Packet::parse(&header(0x40, 0)), Err(RtpError::Version));
        // Four CSRCs announced, none present.
        assert_eq!(Packet::parse(&header(0x84, 0)), Err(RtpError::Truncated));
        // Extension announced, none present.
        assert_eq!(Packet::parse(&header(0x90, 0)), Err(RtpError::Truncated));
        // Padding length larger than the packet.
        let mut data = header(0xa0, 0);
        data.push(200);
        assert_eq!(Packet::parse(&data), Err(RtpError::Truncated));
        // Padding length of zero.
        let mut data = header(0xa0, 0);
        data.push(0);
        assert_eq!(Packet::parse(&data), Err(RtpError::Truncated));
    }

    #[test]
    fn in_order_packets_lose_nothing() {
        let stats = receive(100..200);
        assert_eq!(
            (stats.expected, stats.received, stats.lost()),
            (100, 100, 0)
        );
        assert_eq!(stats.out_of_order, 0);
    }

    #[test]
    fn sequence_wraparound_is_not_loss() {
        let stats = receive((65_530..=65_535).chain(0..=5));
        assert_eq!((stats.expected, stats.received, stats.lost()), (12, 12, 0));
        assert_eq!(stats.restarts, 0);
    }

    #[test]
    fn gaps_count_as_loss() {
        let stats = receive([10, 11, 15, 16]);
        assert_eq!((stats.expected, stats.received, stats.lost()), (7, 4, 3));
    }

    #[test]
    fn loss_across_wraparound() {
        let stats = receive([65_534, 2]);
        assert_eq!((stats.expected, stats.lost()), (5, 3));
    }

    #[test]
    fn late_packets_fill_their_gap() {
        let stats = receive([10, 12, 11, 13]);
        assert_eq!((stats.expected, stats.received, stats.lost()), (4, 4, 0));
        assert_eq!(stats.out_of_order, 1);
    }

    #[test]
    fn packet_older_than_the_first_one_extends_the_range() {
        let stats = receive([10, 9, 11]);
        assert_eq!((stats.expected, stats.received, stats.lost()), (3, 3, 0));
        let stats = receive([0, 65_535, 1]);
        assert_eq!((stats.expected, stats.received, stats.lost()), (3, 3, 0));
    }

    #[test]
    fn duplicate_of_the_newest_packet_is_not_counted_as_received() {
        let stats = receive([10, 11, 11, 13]);
        assert_eq!((stats.expected, stats.received, stats.lost()), (4, 3, 1));
        assert_eq!(stats.out_of_order, 1);
    }

    #[test]
    fn a_single_stray_packet_is_ignored() {
        let stats = receive([10, 11, 40_000, 12, 13]);
        assert_eq!((stats.expected, stats.received, stats.lost()), (4, 4, 0));
        assert_eq!(stats.restarts, 0);
    }

    #[test]
    fn two_consecutive_far_packets_restart_the_sequence() {
        let stats = receive([10, 11, 13, 40_000, 40_001, 40_002, 40_004]);
        // First run: 10..=13 with one lost. The packet that announced the
        // restart (40000) is not counted. Second run: 40001..=40004, one lost.
        assert_eq!((stats.expected, stats.received, stats.lost()), (8, 6, 2));
        assert_eq!(stats.restarts, 1);
    }

    #[test]
    fn evenly_paced_packets_have_no_jitter() {
        let mut receiver = Receiver::new(VIDEO_CLOCK);
        for i in 0..50u32 {
            receiver.record(i as u16, i * 3600, Duration::from_millis(40) * i);
        }
        assert_eq!(receiver.stats().jitter, Duration::ZERO);
    }

    #[test]
    fn jitter_follows_the_rfc_3550_estimator() {
        let mut receiver = Receiver::new(VIDEO_CLOCK);
        receiver.record(1, 0, Duration::ZERO);
        // Sent 20 ms later (1800 ticks), arrived 30 ms later: deviation of
        // 10 ms = 900 ticks, and the estimator moves 1/16 of the way there.
        receiver.record(2, 1800, Duration::from_millis(30));
        let jitter_ticks = receiver.stats().jitter.as_secs_f64() * 90_000.0;
        assert!((jitter_ticks - 900.0 / 16.0).abs() < 1e-6, "{jitter_ticks}");
    }

    #[test]
    fn timestamp_wraparound_does_not_spike_jitter() {
        let mut receiver = Receiver::new(VIDEO_CLOCK);
        let start = u32::MAX - 5000;
        for i in 0..10u32 {
            receiver.record(
                i as u16,
                start.wrapping_add(i * 3600),
                Duration::from_millis(40) * i,
            );
        }
        assert_eq!(receiver.stats().jitter, Duration::ZERO);
    }

    #[test]
    fn no_packets_means_empty_stats() {
        let stats = Receiver::new(VIDEO_CLOCK).stats();
        assert_eq!(stats, ReceiverStats::default());
    }
}
