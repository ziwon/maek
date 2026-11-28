//! Wire-level protocol code for maek.
//!
//! Everything in this crate is sans-I/O: it takes bytes or text in and hands
//! parsed values or serialized requests back. It never opens a socket, reads a
//! clock, or spawns a task, so every function can be tested with plain byte
//! fixtures. Callers pass arrival times in.

pub mod auth;
pub mod rtcp;
pub mod rtp;
pub mod rtsp;
pub mod sdp;
pub mod url;
