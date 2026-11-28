//! Finds what to monitor in captured traffic: RTSP sessions, RTP flows over
//! UDP, and the multicast groups hosts join.
//!
//! [`Discovery`] is sans-I/O. It takes each captured frame with the time it
//! was captured and never touches a socket, file or clock, so tests feed it
//! frames they build. [`render`] writes its [`Findings`] as maek config.

mod discovery;
mod report;
mod rtp;
mod rtsp;
mod tcp;

pub use discovery::{
    Carrier, Discovery, Findings, Group, Link, MulticastStream, Rate, RtpFlow, RtspStream,
};
pub use report::{Source, render};
