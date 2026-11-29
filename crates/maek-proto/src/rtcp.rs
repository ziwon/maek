//! RTCP (RFC 3550 §6): compound packet iteration, sender reports and receiver
//! report blocks.

use thiserror::Error;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Error)]
pub enum RtcpError {
    #[error("not an RTCP version 2 packet")]
    Version,
    #[error("RTCP packet is shorter than its header says")]
    Truncated,
}

/// One reception report: how a receiver sees the source `ssrc`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ReportBlock {
    pub ssrc: u32,
    /// Loss since the previous report, as a fraction of 256.
    pub fraction_lost: u8,
    /// Can be negative when duplicates were received.
    pub cumulative_lost: i32,
    pub highest_sequence: u32,
    /// In RTP timestamp units of the reported source.
    pub jitter: u32,
    /// Middle 32 bits of the NTP timestamp of the last sender report.
    pub last_sender_report: u32,
    /// In units of 1/65536 s.
    pub delay_since_last_sender_report: u32,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Packet {
    SenderReport {
        ssrc: u32,
        /// 64-bit NTP timestamp: seconds since 1900 in the high half.
        ntp_timestamp: u64,
        rtp_timestamp: u32,
        packet_count: u32,
        octet_count: u32,
        reports: Vec<ReportBlock>,
    },
    ReceiverReport {
        ssrc: u32,
        reports: Vec<ReportBlock>,
    },
    /// SDES, BYE, APP, feedback and anything else: recognized, not decoded.
    Other { packet_type: u8 },
}

const SENDER_REPORT: u8 = 200;
const RECEIVER_REPORT: u8 = 201;
const SENDER_INFO_LEN: usize = 20;
const REPORT_BLOCK_LEN: usize = 24;

/// Parses every packet of a compound RTCP datagram.
pub fn parse_compound(mut data: &[u8]) -> Result<Vec<Packet>, RtcpError> {
    let mut packets = Vec::new();
    while !data.is_empty() {
        let header = data.first_chunk::<4>().ok_or(RtcpError::Truncated)?;
        if header[0] >> 6 != 2 {
            return Err(RtcpError::Version);
        }
        let count = usize::from(header[0] & 0x1f);
        let packet_type = header[1];
        let len = (usize::from(u16::from_be_bytes([header[2], header[3]])) + 1) * 4;
        let body = data.get(4..len).ok_or(RtcpError::Truncated)?;
        data = &data[len..];

        packets.push(match packet_type {
            SENDER_REPORT => {
                let ssrc = u32_at(body, 0)?;
                let info = body
                    .get(4..4 + SENDER_INFO_LEN)
                    .ok_or(RtcpError::Truncated)?;
                Packet::SenderReport {
                    ssrc,
                    ntp_timestamp: (u64::from(u32_at(info, 0)?) << 32)
                        | u64::from(u32_at(info, 4)?),
                    rtp_timestamp: u32_at(info, 8)?,
                    packet_count: u32_at(info, 12)?,
                    octet_count: u32_at(info, 16)?,
                    reports: parse_reports(&body[4 + SENDER_INFO_LEN..], count)?,
                }
            }
            RECEIVER_REPORT => Packet::ReceiverReport {
                ssrc: u32_at(body, 0)?,
                reports: parse_reports(body.get(4..).ok_or(RtcpError::Truncated)?, count)?,
            },
            _ => Packet::Other { packet_type },
        });
    }
    Ok(packets)
}

fn parse_reports(data: &[u8], count: usize) -> Result<Vec<ReportBlock>, RtcpError> {
    let blocks = data
        .get(..count * REPORT_BLOCK_LEN)
        .ok_or(RtcpError::Truncated)?;
    blocks
        .as_chunks::<REPORT_BLOCK_LEN>()
        .0
        .iter()
        .map(|block| {
            Ok(ReportBlock {
                ssrc: u32_at(block, 0)?,
                fraction_lost: block[4],
                // 24-bit two's complement: load into the top bytes, then
                // shift back down with sign extension.
                cumulative_lost: i32::from_be_bytes([block[5], block[6], block[7], 0]) >> 8,
                highest_sequence: u32_at(block, 8)?,
                jitter: u32_at(block, 12)?,
                last_sender_report: u32_at(block, 16)?,
                delay_since_last_sender_report: u32_at(block, 20)?,
            })
        })
        .collect()
}

fn u32_at(data: &[u8], offset: usize) -> Result<u32, RtcpError> {
    data.get(offset..offset + 4)
        .and_then(|bytes| bytes.try_into().ok())
        .map(u32::from_be_bytes)
        .ok_or(RtcpError::Truncated)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn packet(count: u8, packet_type: u8, body: &[u8]) -> Vec<u8> {
        assert_eq!(body.len() % 4, 0);
        let words = (body.len() / 4) as u16;
        let mut data = vec![0x80 | count, packet_type];
        data.extend_from_slice(&words.to_be_bytes());
        data.extend_from_slice(body);
        data
    }

    fn words(values: &[u32]) -> Vec<u8> {
        values
            .iter()
            .flat_map(|value| value.to_be_bytes())
            .collect()
    }

    const BLOCK: [u32; 6] = [
        0x1111_1111, // source SSRC
        0x40ff_fffe, // fraction lost 0x40, cumulative lost -2
        0x0001_0203, // highest sequence
        900,         // jitter
        0xaaaa_bbbb, // last SR
        65_536,      // delay since last SR
    ];

    const EXPECTED_BLOCK: ReportBlock = ReportBlock {
        ssrc: 0x1111_1111,
        fraction_lost: 0x40,
        cumulative_lost: -2,
        highest_sequence: 0x0001_0203,
        jitter: 900,
        last_sender_report: 0xaaaa_bbbb,
        delay_since_last_sender_report: 65_536,
    };

    #[test]
    fn parses_a_receiver_report() {
        let mut body = words(&[0x2222_2222]);
        body.extend(words(&BLOCK));
        assert_eq!(
            parse_compound(&packet(1, RECEIVER_REPORT, &body)),
            Ok(vec![Packet::ReceiverReport {
                ssrc: 0x2222_2222,
                reports: vec![EXPECTED_BLOCK],
            }])
        );
    }

    #[test]
    fn positive_cumulative_loss() {
        let mut block = BLOCK;
        block[1] = 0x0000_0123;
        let mut body = words(&[1]);
        body.extend(words(&block));
        let packets = parse_compound(&packet(1, RECEIVER_REPORT, &body)).unwrap();
        let Packet::ReceiverReport { reports, .. } = &packets[0] else {
            panic!("expected a receiver report");
        };
        assert_eq!(reports[0].cumulative_lost, 0x123);
        assert_eq!(reports[0].fraction_lost, 0);
    }

    #[test]
    fn parses_a_compound_packet() {
        let mut sender_report = words(&[
            0x3333_3333, // sender SSRC
            0xe000_0001, // NTP seconds
            0x8000_0000, // NTP fraction
            123_456,     // RTP timestamp
            1000,        // packet count
            1_400_000,   // octet count
        ]);
        sender_report.extend(words(&BLOCK));
        let mut data = packet(1, SENDER_REPORT, &sender_report);
        data.extend(packet(
            1,
            202,
            &words(&[0x3333_3333, 0x0104_6d61, 0x656b_0000]),
        ));
        data.extend(packet(0, RECEIVER_REPORT, &words(&[0x4444_4444])));

        assert_eq!(
            parse_compound(&data),
            Ok(vec![
                Packet::SenderReport {
                    ssrc: 0x3333_3333,
                    ntp_timestamp: 0xe000_0001_8000_0000,
                    rtp_timestamp: 123_456,
                    packet_count: 1000,
                    octet_count: 1_400_000,
                    reports: vec![EXPECTED_BLOCK],
                },
                Packet::Other { packet_type: 202 },
                Packet::ReceiverReport {
                    ssrc: 0x4444_4444,
                    reports: Vec::new(),
                },
            ])
        );
    }

    #[test]
    fn empty_input_has_no_packets() {
        assert_eq!(parse_compound(&[]), Ok(Vec::new()));
    }

    #[test]
    fn rejects_malformed_packets() {
        assert_eq!(parse_compound(&[0x80, 201]), Err(RtcpError::Truncated));
        assert_eq!(parse_compound(&[0x40, 201, 0, 0]), Err(RtcpError::Version));
        // Length field promises more than the datagram holds.
        assert_eq!(
            parse_compound(&[0x80, 201, 0, 5, 0, 0, 0, 1]),
            Err(RtcpError::Truncated)
        );
        // One report block announced, none present.
        assert_eq!(
            parse_compound(&packet(1, RECEIVER_REPORT, &words(&[1]))),
            Err(RtcpError::Truncated)
        );
        // Sender report without sender info.
        assert_eq!(
            parse_compound(&packet(0, SENDER_REPORT, &words(&[1]))),
            Err(RtcpError::Truncated)
        );
        // Receiver report without even an SSRC.
        assert_eq!(
            parse_compound(&packet(0, RECEIVER_REPORT, &[])),
            Err(RtcpError::Truncated)
        );
    }
}
