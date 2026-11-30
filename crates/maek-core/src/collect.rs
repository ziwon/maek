//! Collectors: the code that yields
//! [`Observation`](crate::model::Observation)s for a stream.
//!
//! [`run`] monitors one real stream, choosing the collector by URL scheme:
//! an RTSP session for `rtsp://` and `rtsps://`, a UDP listener for
//! `rtp://`. [`sim`] generates synthetic observations instead. [`Track`]
//! turns one track's packets into samples for any of them.

mod listener;
mod probe;
pub mod sim;
mod track;
mod udp;

use std::sync::mpsc::Sender;
use std::time::Duration;

use maek_proto::url::{Scheme, StreamUrl};
use tokio::time::{Instant, sleep};

use crate::model::{Observation, RtspTransport, StreamId, StreamSpec, Unmeasured, Unreachable};
pub use listener::ReceiveBuffer;
pub use probe::Tls;
pub use track::Track;

const RETRY_MIN: Duration = Duration::from_secs(2);
const RETRY_MAX: Duration = Duration::from_secs(30);

/// Monitors one stream until the receiving end of `observations` is dropped.
///
/// One observation is sent per interval while the stream can be collected.
/// When collection fails, the reason is sent and collection is retried with
/// a growing delay. `rtsps://` servers are checked against `tls`.
pub async fn run(
    spec: StreamSpec,
    interval: Duration,
    tls: Tls,
    observations: Sender<(StreamId, Observation)>,
) {
    let report = |observation| observations.send((spec.id.clone(), observation)).is_ok();
    let url = match StreamUrl::parse(&spec.url) {
        Ok(url) => url,
        Err(_) => {
            // Retrying cannot fix a URL.
            report(Observation::Unreachable(Unreachable::BadUrl));
            return;
        }
    };

    let mut retry = RETRY_MIN;
    loop {
        let started = Instant::now();
        let Err(end) = match url.scheme {
            Scheme::Rtp => udp::session(&spec.id, &url, interval, &observations).await,
            Scheme::Rtsp | Scheme::Rtsps => {
                probe::session(&spec, &url, interval, &tls, &observations).await
            }
        };
        let End::Failed(observation) = end else {
            return;
        };
        if !report(observation) {
            return;
        }
        // A session that outlived the longest delay was working, so the next
        // failure is a new incident rather than a repeat of the last one.
        if started.elapsed() > RETRY_MAX {
            retry = RETRY_MIN;
        }
        sleep(retry).await;
        retry = (retry * 2).min(RETRY_MAX);
    }
}

/// Whether [`run`] receives this stream's RTP on a UDP socket of maek's own,
/// with the buffer [`ReceiveBuffer`] describes.
pub fn listens_on_udp(spec: &StreamSpec) -> bool {
    match StreamUrl::parse(&spec.url).map(|url| url.scheme) {
        Ok(Scheme::Rtp) => true,
        Ok(Scheme::Rtsp | Scheme::Rtsps) => spec.transport == RtspTransport::Udp,
        Err(_) => false,
    }
}

/// Why a collection session ended.
enum End {
    Failed(Observation),
    /// Nobody is listening for observations any more.
    Stopped,
}

impl From<Unreachable> for End {
    fn from(reason: Unreachable) -> Self {
        Self::Failed(Observation::Unreachable(reason))
    }
}

impl From<Unmeasured> for End {
    fn from(reason: Unmeasured) -> Self {
        Self::Failed(Observation::Unmeasured(reason))
    }
}

#[cfg(test)]
mod testing {
    use std::sync::mpsc::{Receiver, channel};

    use super::*;

    pub const INTERVAL: Duration = Duration::from_millis(300);
    pub const RTP_PAYLOAD_LEN: usize = 100;

    pub type Inbox = Receiver<(StreamId, Observation)>;

    /// An RTP packet of 112 bytes whose timestamp advances 5 ms per sequence
    /// number at a 90 kHz clock.
    pub fn rtp(sequence: u16, ssrc: u32, marker: bool) -> Vec<u8> {
        let mut packet = vec![0x80, 96 | (u8::from(marker) << 7)];
        packet.extend_from_slice(&sequence.to_be_bytes());
        packet.extend_from_slice(&(u32::from(sequence) * 450).to_be_bytes());
        packet.extend_from_slice(&ssrc.to_be_bytes());
        packet.resize(12 + RTP_PAYLOAD_LEN, 0xab);
        packet
    }

    /// More packets of 1412 bytes than the largest receive buffer maek asks
    /// for can hold.
    pub const OVERFLOW: u16 = 6_000;

    /// [`rtp`] padded to 1412 bytes, the size cameras send.
    pub fn full_rtp(sequence: u16) -> Vec<u8> {
        let mut packet = rtp(sequence, 7, false);
        packet.resize(1412, 0xab);
        packet
    }

    /// The next `count` observations, oldest first.
    // Only the drop-count tests use it, and only Linux runs those.
    #[cfg_attr(not(target_os = "linux"), allow(dead_code))]
    pub async fn take(mut inbox: Inbox, count: usize) -> Vec<Observation> {
        let mut observations = Vec::new();
        for _ in 0..count {
            let (observation, rest) = next(inbox).await;
            observations.push(observation);
            inbox = rest;
        }
        observations
    }

    /// Checks what a collector reported around a burst that overflowed its
    /// socket: one window says the receiver dropped packets, the window after
    /// it is measured, and no measurement counts the drops as loss.
    // Only Linux counts the drops, so only Linux can check this.
    #[cfg_attr(not(target_os = "linux"), allow(dead_code))]
    pub fn assert_drops_are_not_loss(observations: &[Observation]) {
        let dropped = Observation::Unmeasured(Unmeasured::ReceiverDropped);
        let at = observations
            .iter()
            .position(|observation| *observation == dropped)
            .unwrap_or_else(|| panic!("no window reported the drops: {observations:?}"));
        assert!(
            matches!(observations.get(at + 1), Some(Observation::Measured(_))),
            "{observations:?}"
        );
        for observation in observations {
            if let Observation::Measured(sample) = observation {
                assert_eq!(sample.packets_lost, 0, "{observations:?}");
            }
        }
    }

    /// Starts a collector for `url`.
    pub fn collect(url: impl Into<String>) -> Inbox {
        let (sender, inbox) = channel();
        tokio::spawn(run(
            StreamSpec::from_url(url),
            INTERVAL,
            Tls::system(),
            sender,
        ));
        inbox
    }

    /// Waits for the collector's next observation.
    pub async fn next(inbox: Inbox) -> (Observation, Inbox) {
        tokio::task::spawn_blocking(move || {
            let (_, observation) = inbox
                .recv_timeout(Duration::from_secs(10))
                .expect("the collector reports within ten seconds");
            (observation, inbox)
        })
        .await
        .unwrap()
    }
}

#[cfg(test)]
mod tests {
    use super::testing::*;
    use super::*;

    #[test]
    fn rtp_and_rtsp_over_udp_listen_on_udp() {
        let mut over_udp = StreamSpec::from_url("rtsp://cam.local/live");
        over_udp.transport = RtspTransport::Udp;
        let cases = [
            (StreamSpec::from_url("rtp://239.1.1.1:5004"), true),
            (over_udp, true),
            (StreamSpec::from_url("rtsp://cam.local/live"), false),
            (StreamSpec::from_url("rtsps://cam.local/live"), false),
            (StreamSpec::from_url("not a url"), false),
        ];
        for (spec, listens) in cases {
            assert_eq!(listens_on_udp(&spec), listens, "{}", spec.url);
        }
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn reports_urls_it_cannot_collect_once_and_stops() {
        for url in ["not a url", "http://cam.local/s"] {
            let (observation, inbox) = next(collect(url)).await;
            assert_eq!(observation, Observation::Unreachable(Unreachable::BadUrl));
            let stopped = tokio::task::spawn_blocking(move || inbox.recv().is_err());
            assert!(
                stopped.await.unwrap(),
                "the collector for {url} kept running"
            );
        }
    }
}
