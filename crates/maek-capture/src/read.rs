//! Frames read through libpcap, from a capture file or a network interface.

use std::time::{Duration, Instant};

use pcap::{Activated, Linktype, PacketHeader};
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

/// Frames read from a capture file or a network interface.
pub struct Capture {
    handle: pcap::Capture<dyn Activated>,
    link: Link,
    /// The file or interface, for errors.
    label: String,
    interface: bool,
    /// The packets libpcap has said it dropped, so far.
    dropped: u64,
}

/// What [`Capture::read`] read.
#[derive(Debug, PartialEq, Eq)]
pub enum Read<'a> {
    /// A frame, and the time it was captured since the Unix epoch.
    Frame { at: Duration, data: &'a [u8] },
    /// An interface had no frame within the read timeout.
    Quiet,
    /// The file has no more frames.
    End,
}

impl Capture {
    /// Opens a file to read from its start, or an interface to capture on in
    /// promiscuous mode.
    pub fn open(source: &Source) -> Result<Self, CaptureError> {
        let label = source.label();
        let (handle, interface): (pcap::Capture<dyn Activated>, bool) = match source {
            Source::File(path) => {
                let capture = pcap::Capture::from_file(path)
                    .map_err(|error| CaptureError::File(label.clone(), reason(error, &label)))?;
                (capture.into(), false)
            }
            Source::Interface(name) => {
                let capture = pcap::Capture::from_device(name.as_str())
                    .and_then(|capture| {
                        capture
                            .promisc(true)
                            .timeout(READ_TIMEOUT_MS)
                            .immediate_mode(true)
                            .open()
                    })
                    .map_err(|error| interface_error(&label, error))?;
                (capture.into(), true)
            }
        };
        let link = link(handle.get_datalink()).map_err(|reason| {
            if interface {
                CaptureError::Interface(label.clone(), reason)
            } else {
                CaptureError::File(label.clone(), reason)
            }
        })?;
        Ok(Self {
            handle,
            link,
            label,
            interface,
            dropped: 0,
        })
    }

    pub fn link(&self) -> Link {
        self.link
    }

    /// Reads the next frame, waiting on an interface for at most its read
    /// timeout.
    pub fn read(&mut self) -> Result<Read<'_>, CaptureError> {
        match self.handle.next_packet() {
            Ok(packet) => Ok(Read::Frame {
                at: timestamp(packet.header),
                data: packet.data,
            }),
            Err(pcap::Error::TimeoutExpired) => Ok(Read::Quiet),
            Err(pcap::Error::NoMorePackets) => Ok(Read::End),
            Err(error) if self.interface => Err(interface_error(&self.label, error)),
            Err(error) => Err(CaptureError::File(
                self.label.clone(),
                reason(error, &self.label),
            )),
        }
    }

    /// How many packets libpcap dropped since the last call, because maek
    /// read too slowly or the interface lost them. A file drops none.
    pub fn dropped(&mut self) -> u64 {
        if !self.interface {
            return 0;
        }
        let Ok(stats) = self.handle.stats() else {
            return 0;
        };
        let total = u64::from(stats.dropped) + u64::from(stats.if_dropped);
        let new = total.saturating_sub(self.dropped);
        self.dropped = total;
        new
    }
}

/// Reads `source` and writes what it holds as maek config. A file is read
/// to its end, or for its first `limit` of capture time. An interface is
/// captured for `limit`, 30 s if none is given.
pub fn report(source: &Source, limit: Option<Duration>) -> Result<String, CaptureError> {
    let mut capture = Capture::open(source)?;
    let mut discovery = Discovery::new(capture.link());
    match source {
        Source::File(_) => {
            let mut first = None;
            loop {
                let (at, data) = match capture.read()? {
                    Read::Frame { at, data } => (at, data),
                    Read::Quiet => continue,
                    Read::End => break,
                };
                let first = *first.get_or_insert(at);
                if limit.is_some_and(|limit| at.saturating_sub(first) > limit) {
                    break;
                }
                discovery.push(at, data);
            }
            let findings = discovery.findings();
            Ok(render(source, findings.span, &findings))
        }
        Source::Interface(_) => {
            let limit = limit.unwrap_or(DEFAULT_LISTEN);
            let started = Instant::now();
            while started.elapsed() < limit {
                if let Read::Frame { at, data } = capture.read()? {
                    discovery.push(at, data);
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
    fn a_capture_file_yields_its_frames_with_their_times_then_ends() {
        let frames = [multicast_rtp(7), multicast_rtp(8)];
        let path = pcap_file(
            "frames",
            &[(1_764_300_000, &frames[0]), (1_764_300_002, &frames[1])],
        );
        let mut capture = Capture::open(&Source::File(path.clone())).unwrap();
        std::fs::remove_file(&path).unwrap();
        assert_eq!(capture.link(), Link::Ethernet);
        for (seconds, frame) in [(1_764_300_000, &frames[0]), (1_764_300_002, &frames[1])] {
            let read = capture.read().unwrap();
            let expected = Read::Frame {
                at: Duration::from_secs(seconds),
                data: frame,
            };
            assert_eq!(read, expected);
        }
        assert_eq!(capture.read().unwrap(), Read::End);
        assert_eq!(capture.dropped(), 0);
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
