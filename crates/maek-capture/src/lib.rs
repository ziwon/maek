//! Finds what to monitor in captured traffic: RTSP sessions, RTP flows over
//! UDP, and the multicast groups hosts join.
//!
//! [`Discovery`] is sans-I/O. It takes each captured frame with the time it
//! was captured and never touches a socket, file or clock, so tests feed it
//! frames they build. [`render`] writes its [`Findings`] as maek config.
//! With the `pcap` feature, [`report`] reads a capture file or an interface
//! through libpcap and does both.

mod discovery;
#[cfg(feature = "pcap")]
mod read;
mod report;
mod rtp;
mod rtsp;
mod tcp;
#[cfg(test)]
mod testing;
mod wire;

pub use discovery::{
    Carrier, Discovery, Findings, Group, MulticastStream, Rate, RtpFlow, RtspStream,
};
#[cfg(feature = "pcap")]
pub use read::{CaptureError, report};
pub use report::{Source, render};
pub use wire::Link;
