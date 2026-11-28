//! Frames read through libpcap, from a capture file or a network interface.

use std::time::{Duration, Instant};

use pcap::{Capture, Linktype, PacketHeader};
use thiserror::Error;

use crate::discovery::Discovery;
use crate::report::{Source, render};
use crate::wire::Link;

/// How long an interface is captured when no limit is given.
const DEFAULT_LISTEN: Duration = Duration::from_secs(30);
/// How long a quiet interface waits for a packet before the time limit is
/// checked again.
const READ_TIMEOUT_MS: i32 = 100;

#[derive(Debug, Error)]
pub enum CaptureError {
    #[error(
        "cannot capture on {0}: permission denied (run as root, or grant CAP_NET_RAW and CAP_NET_ADMIN to the maek binary)"
    )]
    PermissionDenied(String),
    #[error("cannot capture on {0}: {1}")]
    Interface(String, String),
    #[error("cannot read {0}: {1}")]
    File(String, String),
}

/// Reads `source` and writes what it holds as maek config. A file is read
/// to its end, or for its first `limit` of capture time. An interface is
/// captured for `limit`, 30 s if none is given.
pub fn report(source: &Source, limit: Option<Duration>) -> Result<String, CaptureError> {
    let label = source.label();
    match source {
        Source::File(path) => {
            let fail = |reason: String| CaptureError::File(label.clone(), reason);
            let mut capture =
                Capture::from_file(path).map_err(|error| fail(reason(error, &label)))?;
            let mut discovery = Discovery::new(link(capture.get_datalink()).map_err(fail)?);
            let mut first = None;
            loop {
                let packet = match capture.next_packet() {
                    Ok(packet) => packet,
                    Err(pcap::Error::NoMorePackets) => break,
                    Err(error) => return Err(fail(reason(error, &label))),
                };
                let at = timestamp(packet.header);
                let first = *first.get_or_insert(at);
                if limit.is_some_and(|limit| at.saturating_sub(first) > limit) {
                    break;
                }
                discovery.push(at, packet.data);
            }
            let findings = discovery.findings();
            Ok(render(source, findings.span, &findings))
        }
        Source::Interface(name) => {
            let mut capture = Capture::from_device(name.as_str())
                .and_then(|capture| {
                    capture
                        .promisc(true)
                        .timeout(READ_TIMEOUT_MS)
                        .immediate_mode(true)
                        .open()
                })
                .map_err(|error| interface_error(&label, error))?;
            let link = link(capture.get_datalink())
                .map_err(|reason| CaptureError::Interface(label.clone(), reason))?;
            let mut discovery = Discovery::new(link);
            let limit = limit.unwrap_or(DEFAULT_LISTEN);
            let started = Instant::now();
            while started.elapsed() < limit {
                match capture.next_packet() {
                    Ok(packet) => discovery.push(timestamp(packet.header), packet.data),
                    Err(pcap::Error::TimeoutExpired) => {}
                    Err(error) => return Err(interface_error(&label, error)),
                }
            }
            Ok(render(source, started.elapsed(), &discovery.findings()))
        }
    }
}

fn link(linktype: Linktype) -> Result<Link, String> {
    match linktype {
        Linktype::ETHERNET => Ok(Link::Ethernet),
        Linktype::LINUX_SLL => Ok(Link::LinuxSll),
        // libpcap reports raw IP as 12 or 14, depending on the platform.
        Linktype::RAW | Linktype::IPV4 | Linktype::IPV6 | Linktype(12 | 14) => Ok(Link::RawIp),
        Linktype::NULL | Linktype::LOOP => Ok(Link::Loopback),
        other => Err(format!(
            "frames of link type {} are not supported",
            other.get_name().unwrap_or_else(|_| other.0.to_string())
        )),
    }
}

fn timestamp(header: &PacketHeader) -> Duration {
    let seconds = u64::try_from(header.ts.tv_sec).unwrap_or(0);
    let micros = u64::try_from(header.ts.tv_usec).unwrap_or(0);
    Duration::from_secs(seconds) + Duration::from_micros(micros)
}

/// libpcap's own message, without the crate's prefix or the file or
/// interface name that the error already gives.
fn reason(error: pcap::Error, label: &str) -> String {
    match error {
        pcap::Error::PcapError(message) => match message.strip_prefix(&format!("{label}: ")) {
            Some(rest) => rest.to_owned(),
            None => message,
        },
        other => other.to_string(),
    }
}

/// libpcap reports a missing privilege only in its message, as EPERM or
/// EACCES text or its own "don't have permission" wording.
fn interface_error(label: &str, error: pcap::Error) -> CaptureError {
    let reason = reason(error, label);
    let lower = reason.to_ascii_lowercase();
    if lower.contains("permission") || lower.contains("not permitted") {
        CaptureError::PermissionDenied(label.to_owned())
    } else {
        CaptureError::Interface(label.to_owned(), reason)
    }
}

#[cfg(test)]
mod tests {
    use std::path::{Path, PathBuf};

    use super::*;

    /// A classic pcap file (microsecond timestamps, Ethernet) holding
    /// `frames` at the given seconds since the epoch.
    fn pcap_file(name: &str, frames: &[(u32, &[u8])]) -> PathBuf {
        let mut bytes = Vec::new();
        bytes.extend(0xa1b2_c3d4_u32.to_le_bytes());
        bytes.extend(2_u16.to_le_bytes());
        bytes.extend(4_u16.to_le_bytes());
        bytes.extend([0; 8]);
        bytes.extend(65_535_u32.to_le_bytes());
        bytes.extend(1_u32.to_le_bytes());
        for (seconds, frame) in frames {
            bytes.extend(seconds.to_le_bytes());
            bytes.extend(0_u32.to_le_bytes());
            bytes.extend((frame.len() as u32).to_le_bytes());
            bytes.extend((frame.len() as u32).to_le_bytes());
            bytes.extend(*frame);
        }
        let path =
            std::env::temp_dir().join(format!("maek-capture-{name}-{}.pcap", std::process::id()));
        std::fs::write(&path, bytes).unwrap();
        path
    }

    /// An Ethernet frame of one UDP datagram from 10.0.0.31:40000 to
    /// 239.1.1.1:5004 carrying RTP sequence number `sequence`.
    fn multicast_rtp(sequence: u16) -> Vec<u8> {
        let mut rtp = vec![0x80, 96];
        rtp.extend(sequence.to_be_bytes());
        rtp.extend([0; 4]);
        rtp.extend(0x1234_u32.to_be_bytes());
        rtp.resize(112, 0);
        let mut frame = Vec::new();
        etherparse::PacketBuilder::ethernet2([2, 0, 0, 0, 0, 1], [1, 0, 0x5e, 1, 1, 1])
            .ipv4([10, 0, 0, 31], [239, 1, 1, 1], 4)
            .udp(40000, 5004)
            .write(&mut frame, &rtp)
            .unwrap();
        frame
    }

    fn read(path: &Path, limit: Option<Duration>) -> Result<String, CaptureError> {
        let result = report(&Source::File(path.to_owned()), limit);
        std::fs::remove_file(path).unwrap();
        result
    }

    #[test]
    fn reads_a_capture_file_to_its_end() {
        let frames: Vec<_> = (0..30).map(multicast_rtp).collect();
        let timed: Vec<_> = frames
            .iter()
            .enumerate()
            .map(|(index, frame)| (1_764_300_000 + index as u32, frame.as_slice()))
            .collect();
        let path = pcap_file("whole", &timed);
        let label = path.display().to_string();
        assert_eq!(
            read(&path, None).unwrap(),
            format!(
                "# maek sense: read 30 packets, 29.0 s of traffic, from {label}\n\
                 \n\
                 # from 10.0.0.31:40000 to group 239.1.1.1, ~1 kbps, 1 packets/s\n\
                 [[streams]]\n\
                 url = \"rtp://239.1.1.1:5004\"\n"
            )
        );
    }

    #[test]
    fn a_limit_reads_only_the_start_of_a_file() {
        let frames: Vec<_> = (0..30).map(multicast_rtp).collect();
        let timed: Vec<_> = frames
            .iter()
            .enumerate()
            .map(|(index, frame)| (1_764_300_000 + index as u32, frame.as_slice()))
            .collect();
        let path = pcap_file("limited", &timed);
        let label = path.display().to_string();
        // Ten seconds hold eleven packets, too few to call the flow RTP.
        assert_eq!(
            read(&path, Some(Duration::from_secs(10))).unwrap(),
            format!(
                "# maek sense: read 11 packets, 10.0 s of traffic, from {label}\n\
                 # no streams found in {label}\n"
            )
        );
    }

    #[test]
    fn a_missing_file_is_named_once_in_the_error() {
        let error = report(&Source::File("/nonexistent/lobby.pcap".into()), None).unwrap_err();
        assert!(matches!(error, CaptureError::File(..)), "{error:?}");
        let message = error.to_string();
        assert!(
            message.starts_with("cannot read /nonexistent/lobby.pcap: "),
            "{message}"
        );
        assert_eq!(message.matches("lobby.pcap").count(), 1, "{message}");
    }

    #[test]
    fn an_unknown_interface_is_named_in_the_error() {
        let error = report(&Source::Interface("maek-none0".into()), None).unwrap_err();
        assert!(
            error
                .to_string()
                .starts_with("cannot capture on maek-none0: "),
            "{error}"
        );
    }
}
