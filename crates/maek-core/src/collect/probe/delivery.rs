//! How RTP reaches an RTSP session: interleaved on its connection, or as UDP
//! datagrams to a port pair of its own. Everything else about the session is
//! the same for both.

use std::io;
use std::net::{IpAddr, SocketAddr};

use maek_proto::rtsp::{Frame, Method, Response};
use tokio::net::UdpSocket;
use tokio::time::Instant;

use super::super::udp::{MAX_DATAGRAM, listen};
use super::{Connection, End, Track, Unmeasured, Unreachable};
use crate::model::RtspTransport;

pub(super) enum Delivery {
    /// RTP arrives on this interleaved channel.
    Interleaved(u8),
    Udp {
        rtp: UdpSocket,
        /// Bound so that the server's RTCP has somewhere to go, and read only
        /// so that it does not pile up.
        rtcp: UdpSocket,
        server: Server,
        buffer: Vec<u8>,
    },
}

/// Where the server sends RTP from. Datagrams from anywhere else are not
/// part of the session.
pub(super) struct Server {
    ip: IpAddr,
    /// The RTP port the SETUP reply named, if it named one.
    port: Option<u16>,
}

impl Server {
    fn sent(&self, from: SocketAddr) -> bool {
        from.ip() == self.ip && self.port.is_none_or(|port| port == from.port())
    }
}

impl Delivery {
    /// Sends SETUP for `uri` asking for `transport`, and returns the reply and
    /// how its RTP will arrive. A server that refuses the transport, or picks
    /// another one, is `setup refused`: maek never measures over a transport
    /// the user did not ask for.
    pub(super) async fn setup(
        connection: &mut Connection,
        uri: &str,
        transport: RtspTransport,
    ) -> Result<(Response, Self), End> {
        match transport {
            RtspTransport::Tcp => {
                let setup = connection
                    .request(
                        Method::Setup,
                        uri,
                        &[("Transport", "RTP/AVP/TCP;unicast;interleaved=0-1")],
                    )
                    .await?;
                if !setup.is_success() {
                    return Err(Unmeasured::SetupRefused.into());
                }
                let channel = setup
                    .transport()
                    .and_then(|transport| transport.interleaved)
                    .map_or(0, |(rtp, _rtcp)| rtp);
                Ok((setup, Self::Interleaved(channel)))
            }
            RtspTransport::Udp => {
                let ip = connection
                    .link
                    .tcp()
                    .local_addr()
                    .map_err(|_| Unreachable::BindFailed)?
                    .ip();
                let (rtp, rtcp) = bind_pair(ip).map_err(|_| Unreachable::BindFailed)?;
                let port = rtp
                    .local_addr()
                    .map_err(|_| Unreachable::BindFailed)?
                    .port();
                let ports = (port, port + 1);
                let offer = format!("RTP/AVP;unicast;client_port={port}-{}", port + 1);
                let setup = connection
                    .request(Method::Setup, uri, &[("Transport", &offer)])
                    .await?;
                let selected = setup.transport().unwrap_or_default();
                if !setup.is_success()
                    || selected.interleaved.is_some()
                    || selected.client_port.is_some_and(|chosen| chosen != ports)
                {
                    return Err(Unmeasured::SetupRefused.into());
                }
                let server = Server {
                    ip: connection
                        .link
                        .tcp()
                        .peer_addr()
                        .map_err(|_| Unreachable::ConnectFailed)?
                        .ip(),
                    port: selected.server_port.map(|(rtp, _rtcp)| rtp),
                };
                let buffer = vec![0; MAX_DATAGRAM];
                Ok((
                    setup,
                    Self::Udp {
                        rtp,
                        rtcp,
                        server,
                        buffer,
                    },
                ))
            }
        }
    }

    /// Waits for the next thing to arrive and feeds RTP to `track`. Over UDP
    /// this also reads the connection, for keepalive replies and so that a
    /// closed connection ends the session.
    pub(super) async fn receive(
        &mut self,
        connection: &mut Connection,
        track: &mut Track,
        start: Instant,
    ) -> Result<(), End> {
        match self {
            Self::Interleaved(rtp_channel) => {
                if let Frame::Interleaved { channel, payload } = connection.read_frame().await?
                    && channel == *rtp_channel
                {
                    track.packet(&payload, start.elapsed());
                }
            }
            Self::Udp {
                rtp,
                rtcp,
                server,
                buffer,
            } => {
                let mut ignored = [0; 1500];
                tokio::select! {
                    frame = connection.read_frame() => {
                        frame?;
                    }
                    received = rtp.recv_from(buffer) => {
                        let (len, from) = received.map_err(|_| Unreachable::BindFailed)?;
                        if server.sent(from) {
                            track.packet(&buffer[..len], start.elapsed());
                        }
                    }
                    received = rtcp.recv(&mut ignored) => {
                        received.map_err(|_| Unreachable::BindFailed)?;
                    }
                }
            }
        }
        Ok(())
    }
}

/// An even port for RTP and the odd one above it for RTCP, as RFC 3550 §11
/// asks.
fn bind_pair(ip: IpAddr) -> io::Result<(UdpSocket, UdpSocket)> {
    for _ in 0..32 {
        let first = listen(ip, 0)?;
        let port = first.local_addr()?.port();
        match listen(ip, port ^ 1) {
            Ok(other) if port % 2 == 0 => return Ok((first, other)),
            Ok(other) => return Ok((other, first)),
            Err(error) if error.kind() == io::ErrorKind::AddrInUse => {}
            Err(error) => return Err(error),
        }
    }
    Err(io::ErrorKind::AddrInUse.into())
}
