//! [`Tap`]: measuring streams from the frames of a capture, without asking
//! anything of the cameras.

use std::collections::{BTreeSet, HashMap, HashSet};
use std::net::{IpAddr, SocketAddr};
use std::num::NonZeroU32;
use std::time::Duration;

use maek_core::collect::Track;
use maek_core::model::{Observation, StreamId, StreamSpec, Unmeasured};
use maek_proto::rtp::Packet;
use maek_proto::rtsp::Method;
use maek_proto::sdp::static_clock_rate;
use maek_proto::url::{Scheme, StreamUrl};

use crate::rtp::{self, Flow};
use crate::rtsp::{Clock, Delivery, Session};
use crate::wire::{Event, Link, Wire};

/// The clock rate assumed when nothing gives one, as the collectors assume.
const DEFAULT_CLOCK: NonZeroU32 = NonZeroU32::new(90_000).unwrap();

/// Measures streams in captured frames, as a collector measures the packets
/// it receives.
///
/// It is sans-I/O, like [`Discovery`](crate::Discovery): each frame comes
/// with the time it was captured, and capture time is its only clock. That
/// time is cut into windows of one interval, starting at whole multiples of
/// the interval. Each window the capture covers from start to end yields one
/// observation per stream.
#[derive(Debug)]
pub struct Tap {
    wire: Wire,
    interval: Duration,
    /// The window being filled, once a frame or the clock has opened one.
    window: Option<Open>,
    /// The first frame's capture time. Arrival times count from it.
    origin: Option<Duration>,
    /// In the order they were watched.
    streams: Vec<Watched>,
    /// Present when the tap finds streams of its own.
    finder: Option<Finder>,
}

/// What one window of capture time showed.
#[derive(Debug, Clone, PartialEq)]
pub struct Window {
    /// The capture time it ended at.
    pub end: Duration,
    /// One for each stream watched for the whole window, in the order watched.
    pub observations: Vec<(StreamId, Observation)>,
    /// Streams found in it, which the tap watches from the next window on.
    pub found: Vec<StreamId>,
}

#[derive(Debug, Clone, Copy)]
struct Open {
    start: Duration,
    /// The capture began after the window did, so it saw only part of it.
    partial: bool,
    /// Packets were lost before they reached the capture.
    dropped: bool,
}

#[derive(Debug)]
struct Watched {
    id: StreamId,
    rule: Rule,
    /// The first window it is reported for. A stream watched partway through
    /// a window is reported from the next one.
    from: Duration,
    track: Option<Track>,
    /// Whether an RTP packet counted since it was watched or last bound.
    seen: bool,
}

/// Which packets are a stream's.
#[derive(Debug)]
enum Rule {
    /// RTP sent to this address.
    Rtp(SocketAddr),
    Rtsp(Rtsp),
    /// `rtsps://`, whose RTSP and RTP travel inside TLS.
    Encrypted,
}

/// An `rtsp://` stream, and the session its packets come from.
#[derive(Debug)]
struct Rtsp {
    /// Its URL without credentials or a trailing `/`.
    url: String,
    /// Its server: the URL's IP address and port, or the addresses its host
    /// name resolved to.
    servers: Vec<SocketAddr>,
    /// Its path without a trailing `/`.
    path: String,
    bound: Option<Bound>,
}

#[derive(Debug)]
struct Bound {
    session: usize,
    clock: Option<Clock>,
    delivery: Option<Delivery>,
    /// The interleaved channel counted while no SETUP reply says which: the
    /// first one that carried RTP.
    channel: Option<u8>,
    /// Packets count from this capture time on.
    counts_from: Duration,
}

/// What a tap that finds its own streams keeps.
#[derive(Debug, Default)]
struct Finder {
    /// UDP flows to multicast groups, which may turn out to be RTP.
    flows: HashMap<(SocketAddr, SocketAddr), Flow>,
    /// Every stream found, so that one the operator removes stays removed.
    found: HashSet<StreamId>,
}

impl Tap {
    /// A tap that measures the streams it is told to watch.
    pub fn new(link: Link, interval: Duration) -> Self {
        Self {
            wire: Wire::new(link),
            interval,
            window: None,
            origin: None,
            streams: Vec::new(),
            finder: None,
        }
    }

    /// Also watches each RTSP session and multicast RTP flow that
    /// [`Discovery`](crate::Discovery) would report, from the window after
    /// the one it appears in.
    #[must_use]
    pub fn finding(mut self) -> Self {
        self.finder = Some(Finder::default());
        self
    }

    /// Starts measuring `stream`, from the next window once frames have
    /// arrived, or from the first. `resolved` holds the addresses its host
    /// name resolved to, which an IP address in the URL does without. A
    /// stream already watched, or whose URL no packet can match, is ignored.
    pub fn watch(&mut self, stream: &StreamSpec, resolved: &[IpAddr]) {
        if self.streams.iter().any(|watched| watched.id == stream.id) {
            return;
        }
        let Ok(url) = StreamUrl::parse(&stream.url) else {
            return;
        };
        let host = url.host.parse::<IpAddr>();
        let from = self.next_window();
        let rule = match url.scheme {
            Scheme::Rtp => match host {
                Ok(ip) => Rule::Rtp(SocketAddr::new(ip, url.port)),
                Err(_) => return,
            },
            Scheme::Rtsps => Rule::Encrypted,
            Scheme::Rtsp => {
                let ips = host.map_or_else(|_| resolved.to_vec(), |ip| vec![ip]);
                let servers = ips.into_iter().map(|ip| SocketAddr::new(ip, url.port));
                let mut rtsp = Rtsp::new(stream.id.as_str(), servers.collect());
                let sessions = self.wire.sessions();
                let latest = sessions.iter().rposition(|session| {
                    let urls = &session.urls;
                    urls.iter().any(|url| rtsp.names(url, session.server))
                });
                if let Some(index) = latest {
                    rtsp.bind(index, &sessions[index], from);
                }
                Rule::Rtsp(rtsp)
            }
        };
        self.streams
            .push(Watched::new(stream.id.clone(), rule, from));
    }

    pub fn unwatch(&mut self, stream: &StreamId) {
        self.streams.retain(|watched| watched.id != *stream);
    }

    /// Records that packets were lost before the capture saw them, so the
    /// window open now cannot tell that loss from the network's.
    pub fn dropped(&mut self) {
        if let Some(open) = &mut self.window {
            open.dropped = true;
        }
    }

    /// Takes one frame and the time it was captured. Returns the windows
    /// that ended before it.
    pub fn push(&mut self, at: Duration, frame: &[u8]) -> Vec<Window> {
        let windows = self.advance(at);
        let arrival = at.saturating_sub(*self.origin.get_or_insert(at));
        let next = self.next_window();
        let Self {
            wire,
            streams,
            finder,
            ..
        } = self;
        wire.push(frame, &mut |event| {
            if let (Some(finder), Event::Udp { from, to, payload }) = (finder.as_mut(), event)
                && to.ip().is_multicast()
            {
                finder
                    .flows
                    .entry((from, to))
                    .or_default()
                    .packet(at, payload);
            }
            for stream in streams.iter_mut() {
                stream.hear(event, at, arrival, next);
            }
        });
        windows
    }

    /// Moves capture time on to `to` without a frame, as a quiet interface
    /// does. Returns the windows that ended by then.
    pub fn advance(&mut self, to: Duration) -> Vec<Window> {
        let interval = self.interval;
        let Some(mut open) = self.window else {
            let nanos = interval.as_nanos();
            let start = Duration::from_nanos((to.as_nanos() / nanos * nanos) as u64);
            self.window = Some(Open {
                start,
                partial: start < to,
                dropped: false,
            });
            return Vec::new();
        };
        let mut windows = Vec::new();
        while to >= open.start + interval {
            windows.push(self.close(open));
            open = Open {
                start: open.start + interval,
                partial: false,
                dropped: false,
            };
        }
        self.window = Some(open);
        windows
    }

    /// Where the window after the open one starts.
    fn next_window(&self) -> Duration {
        self.window
            .map_or(Duration::ZERO, |open| open.start + self.interval)
    }

    fn close(&mut self, open: Open) -> Window {
        let end = open.start + self.interval;
        let mut observations = Vec::new();
        for stream in &mut self.streams {
            let observation = stream.observe(open, self.interval);
            if let Some(observation) = observation.filter(|_| !open.partial) {
                observations.push((stream.id.clone(), observation));
            }
        }
        let found = self.find(end);
        Window {
            end,
            observations,
            found,
        }
    }

    /// Watches, from `from` on, each RTSP session and multicast RTP flow
    /// that is no watched stream's and was not found before, and returns
    /// their ids: sessions in the order they began, then groups in address
    /// order.
    fn find(&mut self, from: Duration) -> Vec<StreamId> {
        let Some(finder) = &mut self.finder else {
            return Vec::new();
        };
        let mut found = Vec::new();
        for (index, session) in self.wire.sessions().iter().enumerate() {
            let Some(url) = session.url() else {
                continue;
            };
            let id = StreamId::from_url(url);
            let known = self
                .streams
                .iter()
                .any(|stream| stream.id == id || stream.is_bound_to(index));
            if known || finder.found.contains(&id) {
                continue;
            }
            let mut rtsp = Rtsp::new(id.as_str(), vec![session.server]);
            rtsp.bind(index, session, from);
            finder.found.insert(id.clone());
            self.streams
                .push(Watched::new(id.clone(), Rule::Rtsp(rtsp), from));
            found.push(id);
        }
        let groups: BTreeSet<SocketAddr> = finder
            .flows
            .iter()
            .filter(|(_, flow)| flow.rtp().is_some())
            .map(|((_, group), _)| *group)
            .collect();
        for group in groups {
            let id = StreamId::from_url(&format!("rtp://{group}"));
            let known = self.streams.iter().any(|stream| {
                stream.id == id || matches!(stream.rule, Rule::Rtp(address) if address == group)
            });
            if known || finder.found.contains(&id) {
                continue;
            }
            finder.found.insert(id.clone());
            self.streams
                .push(Watched::new(id.clone(), Rule::Rtp(group), from));
            found.push(id);
        }
        found
    }
}

impl Watched {
    fn new(id: StreamId, rule: Rule, from: Duration) -> Self {
        Self {
            id,
            rule,
            from,
            track: None,
            seen: false,
        }
    }

    fn is_bound_to(&self, session: usize) -> bool {
        matches!(&self.rule, Rule::Rtsp(Rtsp { bound: Some(bound), .. }) if bound.session == session)
    }

    /// Takes what one frame carried: a packet of the stream to count, or an
    /// RTSP message that binds the stream to a session or changes what its
    /// session sends.
    fn hear(&mut self, event: Event, at: Duration, arrival: Duration, next_window: Duration) {
        let counted = match (&mut self.rule, event) {
            (Rule::Rtp(address), Event::Udp { to, payload, .. }) if to == *address => {
                Some((payload, None))
            }
            (Rule::Rtsp(rtsp), Event::Udp { from, to, payload }) => rtsp
                .bound
                .as_ref()
                .filter(|bound| at >= bound.counts_from)
                .filter(|bound| bound.delivery.is_some_and(|via| via.carries(from, to)))
                .map(|bound| (payload, bound.clock)),
            (
                Rule::Rtsp(rtsp),
                Event::Interleaved {
                    session,
                    channel,
                    payload,
                },
            ) => rtsp.bound.as_mut().and_then(|bound| {
                let counts = bound.session == session
                    && bound.takes(channel, payload)
                    && at >= bound.counts_from;
                counts.then_some((payload, bound.clock))
            }),
            (
                Rule::Rtsp(rtsp),
                Event::Request {
                    session,
                    state,
                    method,
                    url,
                },
            ) if rtsp.names(url, state.server) => {
                // DESCRIBE, SETUP and PLAY start a session, so its packets
                // all count. Any other request comes from a session already
                // playing when the capture began, whose packets count from
                // the next whole window. It takes the stream only from no
                // session at all.
                let starts = matches!(method, Method::Describe | Method::Setup | Method::Play);
                match &mut rtsp.bound {
                    Some(bound) if bound.session == session => bound.refresh(state),
                    Some(_) if !starts => {}
                    _ => {
                        rtsp.bind(session, state, if starts { at } else { next_window });
                        self.track = None;
                        self.seen = false;
                    }
                }
                None
            }
            (Rule::Rtsp(rtsp), Event::Reply { session, state }) => {
                if let Some(bound) = &mut rtsp.bound
                    && bound.session == session
                {
                    bound.refresh(state);
                }
                None
            }
            _ => None,
        };
        if let Some((payload, clock)) = counted
            && rtp::is_media(payload)
        {
            let track = self.track.get_or_insert_with(|| track(clock, payload));
            track.packet(payload, arrival);
            self.seen = true;
        }
    }

    /// The observation for the window `open`, which ended now. `None` when
    /// the stream was not watched for all of it.
    fn observe(&mut self, open: Open, interval: Duration) -> Option<Observation> {
        let sample = self
            .track
            .as_mut()
            .and_then(|track| track.sample(interval, None));
        if open.start < self.from {
            return None;
        }
        Some(match (&self.rule, sample) {
            (Rule::Encrypted, _) => Observation::Unmeasured(Unmeasured::Encrypted),
            _ if open.dropped => Observation::Unmeasured(Unmeasured::CaptureDropped),
            (_, Some(sample)) => Observation::Measured(sample),
            _ if self.seen => Observation::Unmeasured(Unmeasured::NoPackets),
            _ => Observation::Unmeasured(Unmeasured::NotSeen),
        })
    }
}

/// A track for packets like `first`. The SDP gives the clock rate and says
/// whether it is video. Without one, the payload type gives the clock rate
/// where RFC 3551 fixes it, and no frames are counted, as for `rtp://`.
fn track(clock: Option<Clock>, first: &[u8]) -> Track {
    let rate = |rate: Option<u32>| rate.and_then(NonZeroU32::new).unwrap_or(DEFAULT_CLOCK);
    match clock {
        Some(clock) => Track::new(rate(clock.rate), clock.video),
        None => {
            let payload_type = Packet::parse(first).ok().map(|packet| packet.payload_type);
            Track::new(rate(payload_type.and_then(static_clock_rate)), false)
        }
    }
}

impl Rtsp {
    fn new(url: &str, servers: Vec<SocketAddr>) -> Self {
        let path = StreamUrl::parse(url).map_or_else(|_| String::new(), |url| url.path().into());
        Self {
            url: without_slash(url).to_owned(),
            servers,
            path: without_slash(&path).to_owned(),
            bound: None,
        }
    }

    /// Whether a request for `url` to `server` is for this stream: the same
    /// URL, or the same path on the stream's server. A trailing `/` does not
    /// count, since clients add one to the presentation URL to resolve its
    /// tracks.
    fn names(&self, url: &str, server: SocketAddr) -> bool {
        without_slash(url) == self.url
            || (self.servers.contains(&server)
                && StreamUrl::parse(url).is_ok_and(|url| without_slash(url.path()) == self.path))
    }

    fn bind(&mut self, session: usize, state: &Session, counts_from: Duration) {
        self.bound = Some(Bound {
            session,
            clock: state.clock(),
            delivery: state.delivery(),
            channel: None,
            counts_from,
        });
    }
}

impl Bound {
    fn refresh(&mut self, state: &Session) {
        self.clock = state.clock();
        self.delivery = state.delivery();
    }

    /// Whether data interleaved on `channel` is the measured track's.
    fn takes(&mut self, channel: u8, payload: &[u8]) -> bool {
        match self.delivery {
            Some(Delivery::Interleaved(rtp)) => channel == rtp,
            Some(Delivery::Udp { .. }) => false,
            None if self.channel.is_none() && !rtp::is_media(payload) => false,
            None => *self.channel.get_or_insert(channel) == channel,
        }
    }
}

fn without_slash(text: &str) -> &str {
    text.trim_end_matches('/')
}

#[cfg(test)]
mod tests;
