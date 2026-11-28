//! Streams measured from captured packets: a thread reads them through
//! libpcap and feeds a [`Tap`], and the front end takes each window it
//! closes.

use std::net::{IpAddr, ToSocketAddrs as _};
use std::sync::mpsc::{Receiver, Sender, TryRecvError, channel};
use std::thread::JoinHandle;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use anyhow::{Context as _, Result};
use maek_capture::{Read, Tap, Window};
use maek_core::model::{StreamId, StreamSpec};
use maek_proto::url::{Scheme, StreamUrl};

use super::Batch;
use crate::Defaults;

/// How often the thread asks libpcap whether it dropped packets.
const DROP_CHECK: Duration = Duration::from_millis(100);

pub struct Capture {
    commands: Sender<Command>,
    reports: Receiver<Report>,
    clock: Clock,
    ended: bool,
    failure: Option<String>,
    pub(super) defaults: Defaults,
    thread: Option<JoinHandle<()>>,
}

/// Where the monitor's time comes from.
enum Clock {
    /// An interface's packets are captured now.
    Wall,
    /// A file's packets were captured in the past: the time is the capture
    /// time its windows have reached.
    Replay(SystemTime),
}

enum Command {
    /// A stream to measure, and the addresses its host name resolved to.
    Watch(StreamSpec, Vec<IpAddr>),
    Unwatch(StreamId),
}

enum Report {
    Window(Window),
    End,
    Failed(String),
}

impl Capture {
    /// Opens the capture, so a missing file or privilege fails at once, and
    /// starts the thread that reads it.
    pub fn open(
        streams: &[StreamSpec],
        input: &maek_capture::Source,
        interval: Duration,
        defaults: Defaults,
    ) -> Result<Self> {
        let mut capture = maek_capture::Capture::open(input)?;
        let mut tap = Tap::new(capture.link(), interval);
        if streams.is_empty() {
            tap = tap.finding();
        }
        for stream in streams {
            tap.watch(stream, &resolve(&stream.url));
        }
        let clock = match input {
            maek_capture::Source::Interface(_) => Clock::Wall,
            maek_capture::Source::File(_) => match capture.read()? {
                Read::Frame { at, data } => {
                    tap.push(at, data);
                    Clock::Replay(UNIX_EPOCH + at)
                }
                Read::Quiet | Read::End => Clock::Replay(SystemTime::now()),
            },
        };
        let (commands, received) = channel();
        let (reporter, reports) = channel();
        let thread = std::thread::Builder::new()
            .name("capture".into())
            .spawn(move || run(capture, tap, &received, &reporter))
            .context("cannot start the capture thread")?;
        Ok(Self {
            commands,
            reports,
            clock,
            ended: false,
            failure: None,
            defaults,
            thread: Some(thread),
        })
    }

    pub fn now(&self) -> SystemTime {
        match self.clock {
            Clock::Wall => SystemTime::now(),
            Clock::Replay(reached) => reached,
        }
    }

    pub fn ended(&self) -> bool {
        self.ended
    }

    pub fn failure(&self) -> Option<&str> {
        self.failure.as_deref()
    }

    pub fn start(&mut self, stream: &StreamSpec) {
        let resolved = resolve(&stream.url);
        let _ = self.commands.send(Command::Watch(stream.clone(), resolved));
    }

    pub fn stop(&mut self, stream: &StreamId) {
        let _ = self.commands.send(Command::Unwatch(stream.clone()));
    }

    /// One batch per window the tap closed, at the capture time it ended.
    pub fn drain(&mut self) -> Vec<Batch> {
        let mut batches = Vec::new();
        loop {
            match self.reports.try_recv() {
                Ok(Report::Window(window)) => {
                    let at = UNIX_EPOCH + window.end;
                    if let Clock::Replay(reached) = &mut self.clock {
                        *reached = (*reached).max(at);
                    }
                    batches.push(Batch {
                        at,
                        found: window.found,
                        observations: window.observations,
                    });
                }
                Ok(Report::End) => self.ended = true,
                Ok(Report::Failed(reason)) => {
                    self.failure = Some(format!("capture stopped: {reason}"));
                    self.ended = true;
                }
                Err(TryRecvError::Empty) => break,
                Err(TryRecvError::Disconnected) => {
                    if !self.ended {
                        self.failure = Some("capture stopped: its thread ended".into());
                        self.ended = true;
                    }
                    break;
                }
            }
        }
        batches
    }
}

impl Drop for Capture {
    /// Waits for the thread, which ends at its next frame or read timeout
    /// once its commands are gone.
    fn drop(&mut self) {
        self.commands = channel().0;
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

/// Reads frames until the file ends, the capture fails, or nobody listens.
fn run(
    mut capture: maek_capture::Capture,
    mut tap: Tap,
    commands: &Receiver<Command>,
    reports: &Sender<Report>,
) {
    let mut checked = Instant::now();
    loop {
        loop {
            match commands.try_recv() {
                Ok(Command::Watch(stream, resolved)) => tap.watch(&stream, &resolved),
                Ok(Command::Unwatch(stream)) => tap.unwatch(&stream),
                Err(TryRecvError::Empty) => break,
                Err(TryRecvError::Disconnected) => return,
            }
        }
        if checked.elapsed() >= DROP_CHECK {
            checked = Instant::now();
            if capture.dropped() > 0 {
                tap.dropped();
            }
        }
        let windows = match capture.read() {
            Ok(Read::Frame { at, data }) => tap.push(at, data),
            Ok(Read::Quiet) => {
                let now = SystemTime::now().duration_since(UNIX_EPOCH);
                tap.advance(now.unwrap_or_default())
            }
            Ok(Read::End) => {
                let _ = reports.send(Report::End);
                return;
            }
            Err(error) => {
                let _ = reports.send(Report::Failed(error.to_string()));
                return;
            }
        };
        for window in windows {
            if reports.send(Report::Window(window)).is_err() {
                return;
            }
        }
    }
}

/// The addresses an `rtsp://` URL's host name resolves to, once, so a
/// session to the camera's address is matched however the client named it.
/// An IP address needs no lookup, and other URLs need no server.
fn resolve(url: &str) -> Vec<IpAddr> {
    let Ok(url) = StreamUrl::parse(url) else {
        return Vec::new();
    };
    if url.scheme != Scheme::Rtsp || url.host.parse::<IpAddr>().is_ok() {
        return Vec::new();
    }
    (url.host.as_str(), url.port)
        .to_socket_addrs()
        .map(|addresses| addresses.map(|address| address.ip()).collect())
        .unwrap_or_default()
}
