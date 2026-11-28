//! Telling an RTP flow from other UDP traffic, and counting what it carries.

use std::ops::RangeInclusive;
use std::time::Duration;

use maek_proto::rtp::Packet;

use crate::discovery::Rate;

/// A flow shorter than this is not called RTP, however well it parses.
const MIN_PACKETS: u64 = 20;
/// RTCP packet types 200–204 read as these RTP payload types, with the
/// marker bit set.
const RTCP_TYPES: RangeInclusive<u8> = 72..=76;

/// Whether `data` is an RTP packet and not RTCP.
pub(crate) fn is_media(data: &[u8]) -> bool {
    Packet::parse(data).is_ok_and(|packet| !RTCP_TYPES.contains(&packet.payload_type))
}

/// Packets and bytes seen over a stretch of capture time.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct Traffic {
    first: Duration,
    first_len: usize,
    last: Duration,
    packets: u64,
    bytes: u64,
}

impl Traffic {
    pub(crate) fn new(at: Duration, len: usize) -> Self {
        Self {
            first: at,
            first_len: len,
            last: at,
            packets: 1,
            bytes: len as u64,
        }
    }

    pub(crate) fn add(&mut self, at: Duration, len: usize) {
        self.merge(Self::new(at, len));
    }

    pub(crate) fn merge(&mut self, other: Self) {
        if other.first < self.first {
            (self.first, self.first_len) = (other.first, other.first_len);
        }
        self.last = self.last.max(other.last);
        self.packets += other.packets;
        self.bytes += other.bytes;
    }

    /// Rates over the time from the first packet to the last. The first
    /// packet opens that time, so it is not counted in it.
    pub(crate) fn rate(&self) -> Option<Rate> {
        let span = (self.last - self.first).as_secs_f64();
        (span > 0.0).then(|| Rate {
            packets_per_sec: (self.packets - 1) as f64 / span,
            kbps: (self.bytes - self.first_len as u64) as f64 * 8.0 / span / 1000.0,
        })
    }
}

/// What the packets of one UDP flow, from one address and port to another,
/// say about whether it is RTP.
#[derive(Debug, Default)]
pub(crate) enum Flow {
    /// No RTP packet yet, perhaps only RTCP.
    #[default]
    Empty,
    Rtp(Track),
    NotRtp,
}

#[derive(Debug)]
pub(crate) struct Track {
    ssrc: u32,
    last_sequence: u16,
    /// Packets whose sequence number is one more than the previous one's.
    in_order: u64,
    pub(crate) traffic: Traffic,
}

impl Flow {
    pub(crate) fn packet(&mut self, at: Duration, data: &[u8]) {
        let packet = match Packet::parse(data) {
            Ok(packet) if RTCP_TYPES.contains(&packet.payload_type) => return,
            Ok(packet) => packet,
            Err(_) => {
                *self = Self::NotRtp;
                return;
            }
        };
        match self {
            Self::Empty => {
                *self = Self::Rtp(Track {
                    ssrc: packet.ssrc,
                    last_sequence: packet.sequence,
                    in_order: 0,
                    traffic: Traffic::new(at, data.len()),
                });
            }
            Self::Rtp(track) if track.ssrc != packet.ssrc => *self = Self::NotRtp,
            Self::Rtp(track) => {
                if packet.sequence == track.last_sequence.wrapping_add(1) {
                    track.in_order += 1;
                }
                track.last_sequence = packet.sequence;
                track.traffic.add(at, data.len());
            }
            Self::NotRtp => {}
        }
    }

    /// The flow's track, if the flow is RTP: one SSRC over enough packets,
    /// most of them one sequence number after the one before.
    pub(crate) fn rtp(&self) -> Option<&Track> {
        let Self::Rtp(track) = self else {
            return None;
        };
        let steps = track.traffic.packets - 1;
        (track.traffic.packets >= MIN_PACKETS && track.in_order * 2 >= steps).then_some(track)
    }
}
