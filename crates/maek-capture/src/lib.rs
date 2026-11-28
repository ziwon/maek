//! Reads captured traffic: finds what to monitor in it, RTSP sessions, RTP
//! flows over UDP and the multicast groups hosts join, and measures the
//! streams it carries.
//!
//! [`Discovery`] and [`Tap`] are sans-I/O. They take each captured frame with
//! the time it was captured and never touch a socket, file or clock, so tests
//! feed them frames they build. [`render`] writes Discovery's [`Findings`] as
//! maek config, and the Tap yields an observation per stream for each window
//! of capture time. With the `pcap` feature, [`Capture`] reads frames from a
//! capture file or an interface through libpcap, and [`report`] runs
//! Discovery over them.

mod discovery;
#[cfg(feature = "pcap")]
mod read;
mod report;
mod rtp;
mod rtsp;
mod tap;
mod tcp;
#[cfg(test)]
mod testing;
mod wire;

pub use discovery::{
    Carrier, Discovery, Findings, Group, MulticastStream, Rate, RtpFlow, RtspStream,
};
#[cfg(feature = "pcap")]
pub use read::{Capture, CaptureError, Read, report};
pub use report::{Source, render};
pub use tap::{Tap, Window};
pub use wire::Link;
