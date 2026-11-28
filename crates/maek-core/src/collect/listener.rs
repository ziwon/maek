//! The UDP sockets that both collectors receive RTP on.
//!
//! On Linux the kernel counts the datagrams it dropped at a socket because
//! its receive buffer was full, and hands the count over with each datagram
//! read through `recvmsg` (`SO_RXQ_OVFL`). A dropped RTP packet always shows
//! as a gap before the next one that arrives, so a listener reads that count
//! with every datagram that does not follow the previous one in sequence,
//! and a collector learns of its own drops in the same window as the gap they
//! left. Other systems keep no count.
//!
//! `recvmsg` costs several times what `recv` does, so the `rtp://` listener
//! peeks at each header and reads the count only for a datagram out of
//! sequence. When the last run of reads, from one time the queue ran empty
//! to the next, took a single datagram, it skips even the peek for the next
//! one. The kernel drops only once the buffer is full, a full buffer holds at
//! least two datagrams, and they are all read in one run, so that datagram
//! cannot be the first after a drop.

use std::io;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};

use socket2::{Domain, Protocol, Socket, Type};
use tokio::net::UdpSocket;

const MAX_DATAGRAM: usize = 65_536;
/// Room for bursts, so that this host dropping packets is not mistaken for
/// the network losing them. The OS may grant less.
const RECEIVE_BUFFER: usize = 4 * 1024 * 1024;

/// The receive buffer maek asks for each socket it receives RTP on, and what
/// the system grants it, in bytes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ReceiveBuffer {
    pub asked: usize,
    pub granted: usize,
}

impl ReceiveBuffer {
    /// Asks for the buffer on a socket of its own, as each listener does.
    pub fn granted() -> io::Result<Self> {
        let socket = Socket::new(Domain::IPV4, Type::DGRAM, Some(Protocol::UDP))?;
        let _ = socket.set_recv_buffer_size(RECEIVE_BUFFER);
        let reported = socket.recv_buffer_size()?;
        // Linux reports twice what it grants, the other half being room for
        // its own bookkeeping (socket(7)).
        let granted = if cfg!(target_os = "linux") {
            reported / 2
        } else {
            reported
        };
        Ok(Self {
            asked: RECEIVE_BUFFER,
            granted,
        })
    }

    pub fn is_short(&self) -> bool {
        self.granted < self.asked
    }
}

pub(super) struct Listener {
    socket: UdpSocket,
    buffer: Vec<u8>,
    reads: os::Reads,
    /// The kernel's drop count as of the last datagram that carried it.
    drops: u32,
    dropped: bool,
}

impl Listener {
    /// Listens on `address`, joining it when it is a multicast group.
    pub(super) fn bind(address: IpAddr, port: u16) -> io::Result<Self> {
        let socket = Socket::new(
            Domain::for_address(SocketAddr::new(address, port)),
            Type::DGRAM,
            Some(Protocol::UDP),
        )?;
        socket.set_nonblocking(true)?;
        let _ = socket.set_recv_buffer_size(RECEIVE_BUFFER);
        os::count_drops(&socket);

        if address.is_multicast() {
            // Other receivers of the group on this host must be able to share
            // the port.
            socket.set_reuse_address(true)?;
            // Binding to the group keeps out other groups that use the same
            // port; Windows cannot bind to a multicast address.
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
        } else {
            socket.bind(&SocketAddr::new(address, port).into())?;
        }
        Ok(Self {
            socket: UdpSocket::from_std(socket.into())?,
            buffer: vec![0; MAX_DATAGRAM],
            reads: os::Reads::default(),
            drops: 0,
            dropped: false,
        })
    }

    pub(super) fn local_addr(&self) -> io::Result<SocketAddr> {
        self.socket.local_addr()
    }

    /// Waits for the next datagram.
    pub(super) async fn recv(&mut self) -> io::Result<&[u8]> {
        let (len, drops) = os::recv(&self.socket, &mut self.buffer, &mut self.reads).await?;
        Ok(self.note(len, drops))
    }

    /// Waits for the next datagram, and returns it with its sender.
    pub(super) async fn recv_from(&mut self) -> io::Result<(&[u8], SocketAddr)> {
        let (len, from, drops) = os::recv_from(&self.socket, &mut self.buffer).await?;
        Ok((self.note(len, drops), from))
    }

    /// Whether the kernel dropped datagrams at this socket before one that
    /// was read since the last call. Always false on systems that keep no
    /// count.
    pub(super) fn dropped(&mut self) -> bool {
        std::mem::take(&mut self.dropped)
    }

    /// Takes in what came with a datagram of `len` bytes just read.
    fn note(&mut self, len: usize, drops: Option<u32>) -> &[u8] {
        let datagram = &self.buffer[..len];
        if let Some(drops) = drops {
            self.dropped |= drops != self.drops;
            self.drops = drops;
        }
        self.reads.followed(datagram);
        datagram
    }
}

#[cfg(target_os = "linux")]
mod os {
    use std::io::{self, IoSliceMut};
    use std::net::{SocketAddr, SocketAddrV4, SocketAddrV6};
    use std::os::fd::{AsRawFd, RawFd};

    use maek_proto::rtp::Packet;
    use nix::sys::socket::{
        ControlMessageOwned, MsgFlags, SockaddrStorage, cmsg_space, recvmsg, setsockopt, sockopt,
    };
    use socket2::Socket;
    use tokio::io::Interest;
    use tokio::net::UdpSocket;

    pub fn count_drops(socket: &Socket) {
        let _ = setsockopt(socket, sockopt::RxqOvfl, &1);
    }

    /// What the datagrams read so far say about how to read the next one.
    #[derive(Debug, Default)]
    pub struct Reads {
        /// The SSRC and sequence number of the RTP packet that would follow
        /// the last datagram read, when that was RTP.
        next: Option<(u32, u16)>,
        /// Datagrams read since the queue last ran empty.
        run: u32,
        /// The run before that took a single datagram.
        quiet: bool,
    }

    impl Reads {
        pub fn followed(&mut self, datagram: &[u8]) {
            self.next = Packet::ssrc_and_sequence(datagram)
                .map(|(ssrc, sequence)| (ssrc, sequence.wrapping_add(1)));
        }

        fn saw<T>(&mut self, read: &io::Result<T>) {
            match read {
                Ok(_) => self.run += 1,
                Err(error) if error.kind() == io::ErrorKind::WouldBlock && self.run > 0 => {
                    self.quiet = self.run == 1;
                    self.run = 0;
                }
                Err(_) => {}
            }
        }
    }

    /// The next datagram's length, and the drop count when the datagram does
    /// not continue the sequence.
    pub async fn recv(
        socket: &UdpSocket,
        buffer: &mut [u8],
        reads: &mut Reads,
    ) -> io::Result<(usize, Option<u32>)> {
        let fd = socket.as_raw_fd();
        socket
            .async_io(Interest::READABLE, || {
                let read = if reads.run == 0 && reads.quiet {
                    plain(fd, buffer)
                } else {
                    in_order(fd, buffer, reads.next)
                };
                reads.saw(&read);
                read
            })
            .await
    }

    fn plain(fd: RawFd, buffer: &mut [u8]) -> io::Result<(usize, Option<u32>)> {
        Ok((nix::sys::socket::recv(fd, buffer, MsgFlags::empty())?, None))
    }

    fn in_order(
        fd: RawFd,
        buffer: &mut [u8],
        next: Option<(u32, u16)>,
    ) -> io::Result<(usize, Option<u32>)> {
        let mut header = [0; 12];
        let peeked = nix::sys::socket::recv(fd, &mut header, MsgFlags::MSG_PEEK)?;
        if next.is_some() && Packet::ssrc_and_sequence(&header[..peeked]) == next {
            plain(fd, buffer)
        } else {
            let (len, _, drops) = counted(fd, buffer)?;
            Ok((len, drops))
        }
    }

    /// The next datagram's length and sender, and the drop count.
    pub async fn recv_from(
        socket: &UdpSocket,
        buffer: &mut [u8],
    ) -> io::Result<(usize, SocketAddr, Option<u32>)> {
        let fd = socket.as_raw_fd();
        socket
            .async_io(Interest::READABLE, || counted(fd, buffer))
            .await
    }

    fn counted(fd: RawFd, buffer: &mut [u8]) -> io::Result<(usize, SocketAddr, Option<u32>)> {
        let mut iov = [IoSliceMut::new(buffer)];
        let mut control = [0; cmsg_space::<u32>()];
        let message =
            recvmsg::<SockaddrStorage>(fd, &mut iov, Some(&mut control), MsgFlags::empty())?;
        // The kernel leaves the count out until it has dropped something.
        let drops = message
            .cmsgs()?
            .find_map(|control| match control {
                ControlMessageOwned::RxqOvfl(drops) => Some(drops),
                _ => None,
            })
            .unwrap_or(0);
        let from = message.address.and_then(|address| {
            let v4 = address.as_sockaddr_in().map(|v4| SocketAddrV4::from(*v4));
            let v6 = address.as_sockaddr_in6().map(|v6| SocketAddrV6::from(*v6));
            v4.map(SocketAddr::from).or(v6.map(SocketAddr::from))
        });
        Ok((
            message.bytes,
            from.ok_or(io::ErrorKind::InvalidData)?,
            Some(drops),
        ))
    }
}

#[cfg(not(target_os = "linux"))]
mod os {
    use std::io;
    use std::net::SocketAddr;

    use socket2::Socket;
    use tokio::net::UdpSocket;

    pub fn count_drops(_: &Socket) {}

    #[derive(Debug, Default)]
    pub struct Reads;

    impl Reads {
        pub fn followed(&mut self, _: &[u8]) {}
    }

    pub async fn recv(
        socket: &UdpSocket,
        buffer: &mut [u8],
        _: &mut Reads,
    ) -> io::Result<(usize, Option<u32>)> {
        Ok((socket.recv(buffer).await?, None))
    }

    pub async fn recv_from(
        socket: &UdpSocket,
        buffer: &mut [u8],
    ) -> io::Result<(usize, SocketAddr, Option<u32>)> {
        let (len, from) = socket.recv_from(buffer).await?;
        Ok((len, from, None))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Linux grants what a socket asks for, up to `net.core.rmem_max`.
    #[cfg(target_os = "linux")]
    #[test]
    fn the_buffer_granted_is_what_linux_allows() {
        let limit: usize = std::fs::read_to_string("/proc/sys/net/core/rmem_max")
            .unwrap()
            .trim()
            .parse()
            .unwrap();
        let buffer = ReceiveBuffer::granted().unwrap();
        assert_eq!(buffer.asked, 4 * 1024 * 1024);
        assert_eq!(buffer.granted, buffer.asked.min(limit));
        assert_eq!(buffer.is_short(), limit < buffer.asked);
    }
}
