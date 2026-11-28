//! RTP over UDP collector for `rtp://address:port`.
//!
//! A multicast address is joined on the default interface; any other address
//! is a local address to listen on. This is plain reception, so the loss
//! reported is real loss between the sender and this host.
//!
//! Nothing describes the stream, so the clock rate is taken from the payload
//! type where RFC 3551 fixes it and assumed to be 90 kHz otherwise, and no
//! frame rate is reported.

use std::convert::Infallible;
use std::io;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};
use std::num::NonZeroU32;
use std::sync::mpsc::Sender;
use std::time::Duration;

use maek_proto::rtp::Packet;
use maek_proto::sdp::static_clock_rate;
use maek_proto::url::StreamUrl;
use socket2::{Domain, Protocol, Socket, Type};
use tokio::net::UdpSocket;
use tokio::time::{Instant, MissedTickBehavior, interval_at};

use super::End;
use super::track::Track;
use crate::model::{Observation, StreamId, Unmeasured, Unreachable};

const DEFAULT_CLOCK: NonZeroU32 = NonZeroU32::new(90_000).unwrap();
pub(super) const MAX_DATAGRAM: usize = 65_536;
/// Room for bursts, so that this host dropping packets is not mistaken for
/// the network losing them. The OS may grant less.
const RECEIVE_BUFFER: usize = 4 * 1024 * 1024;

pub(super) async fn session(
    id: &StreamId,
    url: &StreamUrl,
    interval: Duration,
    observations: &Sender<(StreamId, Observation)>,
) -> Result<Infallible, End> {
    let address: IpAddr = url.host.parse().map_err(|_| Unreachable::BadUrl)?;
    let socket = listen(address, url.port).map_err(|_| Unreachable::BindFailed)?;

    let mut track: Option<Track> = None;
    let mut datagram = vec![0; MAX_DATAGRAM];
    let started = Instant::now();
    let mut window_start = started;
    let mut report = interval_at(started + interval, interval);
    report.set_missed_tick_behavior(MissedTickBehavior::Delay);

    loop {
        tokio::select! {
            received = socket.recv(&mut datagram) => {
                let len = received.map_err(|_| Unreachable::BindFailed)?;
                let data = &datagram[..len];
                if track.is_none()
                    && let Ok(first) = Packet::parse(data)
                {
                    let clock_rate = static_clock_rate(first.payload_type)
                        .and_then(NonZeroU32::new)
                        .unwrap_or(DEFAULT_CLOCK);
                    track = Some(Track::new(clock_rate, false));
                }
                if let Some(track) = &mut track {
                    track.packet(data, started.elapsed());
                }
            }
            now = report.tick() => {
                let sample = track
                    .as_mut()
                    .and_then(|track| track.sample(now - window_start, None));
                window_start = now;
                let observation = match sample {
                    Some(sample) => Observation::Measured(sample),
                    None => Observation::Unmeasured(Unmeasured::NoPackets),
                };
                observations
                    .send((id.clone(), observation))
                    .map_err(|_| End::Stopped)?;
            }
        }
    }
}

pub(super) fn listen(address: IpAddr, port: u16) -> io::Result<UdpSocket> {
    let socket = Socket::new(
        Domain::for_address(SocketAddr::new(address, port)),
        Type::DGRAM,
        Some(Protocol::UDP),
    )?;
    socket.set_nonblocking(true)?;
    let _ = socket.set_recv_buffer_size(RECEIVE_BUFFER);

    if !address.is_multicast() {
        socket.bind(&SocketAddr::new(address, port).into())?;
        return UdpSocket::from_std(socket.into());
    }

    // Other receivers of the group on this host must be able to share the port.
    socket.set_reuse_address(true)?;
    // Binding to the group keeps out other groups that use the same port;
    // Windows cannot bind to a multicast address.
    let bind_address = match address {
        _ if !cfg!(windows) => address,
        IpAddr::V4(_) => Ipv4Addr::UNSPECIFIED.into(),
        IpAddr::V6(_) => Ipv6Addr::UNSPECIFIED.into(),
    };
    socket.bind(&SocketAddr::new(bind_address, port).into())?;
    match address {
        IpAddr::V4(group) => socket.join_multicast_v4(&group, &Ipv4Addr::UNSPECIFIED)?,
        IpAddr::V6(group) => socket.join_multicast_v6(&group, 0)?,
    }
    UdpSocket::from_std(socket.into())
}

#[cfg(test)]
mod tests {
    use tokio::time::sleep;

    use super::super::testing::*;
    use super::*;

    /// A local port that was free a moment ago.
    fn free_port() -> u16 {
        let socket = std::net::UdpSocket::bind("127.0.0.1:0").unwrap();
        socket.local_addr().unwrap().port()
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn measures_loss_on_a_unicast_stream() {
        let port = free_port();
        let inbox = collect(format!("rtp://127.0.0.1:{port}"));
        tokio::spawn(async move {
            let sender = UdpSocket::bind("127.0.0.1:0").await.unwrap();
            // Every tenth packet is never sent.
            for sequence in (0..u16::MAX).filter(|sequence| sequence % 10 != 9) {
                let _ = sender
                    .send_to(&rtp(sequence, 7, false), ("127.0.0.1", port))
                    .await;
                sleep(Duration::from_millis(2)).await;
            }
        });

        // The first window may open before the listener is bound or the
        // sender has started, so judge the second.
        let (_, inbox) = next(inbox).await;
        let (observation, _inbox) = next(inbox).await;
        let Observation::Measured(sample) = observation else {
            panic!("expected a measurement, got {observation:?}");
        };
        assert!((7.0..13.0).contains(&sample.loss_pct), "{sample:?}");
        assert!((50.0..450.0).contains(&sample.bitrate_kbps), "{sample:?}");
        assert_eq!(sample.fps, None);
        assert_eq!(sample.setup_latency_ms, None);
    }

    /// This runtime has one thread, so the collector reads nothing while the
    /// test sends a burst, and the burst overflows the collector's socket.
    #[cfg(target_os = "linux")]
    #[tokio::test]
    async fn packets_this_host_dropped_are_not_loss() {
        let port = free_port();
        let (_, inbox) = next(collect(format!("rtp://127.0.0.1:{port}"))).await;
        let sender = std::net::UdpSocket::bind("127.0.0.1:0").unwrap();
        for sequence in 0..OVERFLOW {
            sender
                .send_to(&full_rtp(sequence), ("127.0.0.1", port))
                .unwrap();
        }
        tokio::spawn(async move {
            let sender = UdpSocket::bind("127.0.0.1:0").await.unwrap();
            for sequence in OVERFLOW..u16::MAX {
                let _ = sender
                    .send_to(&full_rtp(sequence), ("127.0.0.1", port))
                    .await;
                sleep(Duration::from_millis(2)).await;
            }
        });

        assert_drops_are_not_loss(&take(inbox, 5).await);
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn a_silent_address_is_unmeasured() {
        let inbox = collect(format!("rtp://127.0.0.1:{}", free_port()));
        let (observation, _inbox) = next(inbox).await;
        assert_eq!(observation, Observation::Unmeasured(Unmeasured::NoPackets));
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn reports_an_address_it_cannot_listen_on() {
        let occupied = std::net::UdpSocket::bind("127.0.0.1:0").unwrap();
        let port = occupied.local_addr().unwrap().port();
        let inbox = collect(format!("rtp://127.0.0.1:{port}"));
        let (observation, _inbox) = next(inbox).await;
        assert_eq!(
            observation,
            Observation::Unreachable(Unreachable::BindFailed)
        );
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn a_host_name_is_not_a_listen_address() {
        let inbox = collect("rtp://localhost:5004");
        let (observation, _inbox) = next(inbox).await;
        assert_eq!(observation, Observation::Unreachable(Unreachable::BadUrl));
    }
}
