//! Where observations come from: the simulator, live collectors, or captured
//! packets. Front ends change which streams are monitored only through the
//! `*_stream` functions, so the monitor and the source always agree, and take
//! the time from the source, which in a replay is the capture's.

use std::collections::HashMap;
use std::sync::mpsc::{Receiver, Sender, channel};
use std::time::{Duration, Instant, SystemTime};

use anyhow::{Context as _, Result};
use maek_core::collect::{self, ReceiveBuffer, Tls, sim::Sim};
use maek_core::model::{Observation, RtspTransport, StreamId, StreamSpec};
use maek_core::monitor::{Monitor, Transition};
use tokio::runtime::Runtime;
use tokio::task::JoinHandle;

use crate::Defaults;

#[cfg(feature = "capture")]
mod capture;

pub enum Source {
    Demo {
        sims: Vec<(StreamId, Sim)>,
        interval: Duration,
        next_step: Instant,
        defaults: Defaults,
    },
    Live {
        collectors: HashMap<StreamId, JoinHandle<()>>,
        sender: Sender<(StreamId, Observation)>,
        observations: Receiver<(StreamId, Observation)>,
        interval: Duration,
        defaults: Defaults,
        tls: Tls,
        /// What the system granted when the first stream that listens on
        /// UDP started.
        buffer: Option<ReceiveBuffer>,
        /// Runs the collectors; dropping it stops them.
        runtime: Runtime,
    },
    #[cfg(feature = "capture")]
    Capture(capture::Capture),
}

/// What a source reported at one time.
#[derive(Debug)]
pub struct Batch {
    pub at: SystemTime,
    /// Streams the capture found, to monitor from now on.
    pub found: Vec<StreamId>,
    pub observations: Vec<(StreamId, Observation)>,
}

impl Batch {
    fn now(observations: Vec<(StreamId, Observation)>) -> Vec<Self> {
        vec![Self {
            at: SystemTime::now(),
            found: Vec::new(),
            observations,
        }]
    }
}

impl Source {
    /// `defaults` is for streams added later.
    pub fn demo(streams: &[StreamSpec], interval: Duration, defaults: Defaults) -> Self {
        let mut source = Self::Demo {
            sims: Vec::new(),
            interval,
            next_step: Instant::now(),
            defaults,
        };
        for stream in streams {
            source.start(stream);
        }
        source
    }

    /// Starts one collector per stream on a background runtime, checking
    /// `rtsps://` servers against the system's trusted roots. `defaults` is
    /// for streams added later.
    pub fn live(streams: &[StreamSpec], interval: Duration, defaults: Defaults) -> Result<Self> {
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .enable_all()
            .build()
            .context("failed to start the async runtime")?;
        let (sender, observations) = channel();
        let mut source = Self::Live {
            collectors: HashMap::new(),
            sender,
            observations,
            interval,
            defaults,
            tls: Tls::system(),
            buffer: None,
            runtime,
        };
        for stream in streams {
            source.start(stream);
        }
        Ok(source)
    }

    /// Measures `streams` in packets captured on an interface or read from a
    /// file, without connecting to them. With no streams, it monitors the
    /// ones it finds. `defaults` is for streams added later.
    #[cfg(feature = "capture")]
    pub fn capture(
        streams: &[StreamSpec],
        input: &maek_capture::Source,
        interval: Duration,
        defaults: Defaults,
    ) -> Result<Self> {
        capture::Capture::open(streams, input, interval, defaults).map(Self::Capture)
    }

    /// The time it is for the monitor and everything that reads it: the
    /// clock's, or in a replay the capture time reached.
    pub fn now(&self) -> SystemTime {
        match self {
            Self::Demo { .. } | Self::Live { .. } => SystemTime::now(),
            #[cfg(feature = "capture")]
            Self::Capture(capture) => capture.now(),
        }
    }

    /// Whether a replay has reached the end of its file, or a capture
    /// stopped. Other sources never end.
    pub fn ended(&self) -> bool {
        match self {
            Self::Demo { .. } | Self::Live { .. } => false,
            #[cfg(feature = "capture")]
            Self::Capture(capture) => capture.ended(),
        }
    }

    /// Why a capture stopped before the end of its file, if it did.
    pub fn failure(&self) -> Option<&str> {
        match self {
            Self::Demo { .. } | Self::Live { .. } => None,
            #[cfg(feature = "capture")]
            Self::Capture(capture) => capture.failure(),
        }
    }

    /// The receive buffer the system grants maek's UDP sockets, once a
    /// stream that listens on one has started. Only live sources have them.
    pub fn receive_buffer(&self) -> Option<ReceiveBuffer> {
        match self {
            Self::Live { buffer, .. } => *buffer,
            _ => None,
        }
    }

    pub fn start(&mut self, stream: &StreamSpec) {
        match self {
            #[cfg(feature = "capture")]
            Self::Capture(capture) => capture.start(stream),
            Self::Demo { sims, .. } => sims.push((stream.id.clone(), Sim::new(&stream.id))),
            Self::Live {
                collectors,
                sender,
                interval,
                tls,
                buffer,
                runtime,
                ..
            } => {
                if buffer.is_none() && collect::listens_on_udp(stream) {
                    *buffer = ReceiveBuffer::granted().ok();
                }
                let collector = runtime.spawn(collect::run(
                    stream.clone(),
                    *interval,
                    tls.clone(),
                    sender.clone(),
                ));
                collectors.insert(stream.id.clone(), collector);
            }
        }
    }

    /// When this returns, a live collector has ended and closed its socket,
    /// so the stream's address is free to listen on again.
    pub fn stop(&mut self, id: &StreamId) {
        match self {
            #[cfg(feature = "capture")]
            Self::Capture(capture) => capture.stop(id),
            Self::Demo { sims, .. } => sims.retain(|(sim, _)| sim != id),
            Self::Live {
                collectors,
                runtime,
                ..
            } => {
                if let Some(collector) = collectors.remove(id) {
                    collector.abort();
                    let _ = runtime.block_on(collector);
                }
            }
        }
    }

    fn defaults(&self) -> Defaults {
        match self {
            Self::Demo { defaults, .. } | Self::Live { defaults, .. } => *defaults,
            #[cfg(feature = "capture")]
            Self::Capture(capture) => capture.defaults,
        }
    }

    /// Returns what the source reported since the last call, without
    /// blocking, oldest first.
    pub fn drain(&mut self) -> Vec<Batch> {
        match self {
            Self::Demo {
                sims,
                interval,
                next_step,
                ..
            } => {
                let now = Instant::now();
                if now < *next_step {
                    return Vec::new();
                }
                *next_step = now + *interval;
                Batch::now(
                    sims.iter_mut()
                        .map(|(id, sim)| (id.clone(), sim.step()))
                        .collect(),
                )
            }
            Self::Live { observations, .. } => Batch::now(observations.try_iter().collect()),
            #[cfg(feature = "capture")]
            Self::Capture(capture) => capture.drain(),
        }
    }
}

/// Takes what the source reported since the last call. A stream it found
/// joins the monitor as one added in the TUI does. Returns each observation
/// with the time it was made.
pub fn take(
    monitor: &mut Monitor,
    source: &mut Source,
) -> Vec<(StreamId, Observation, SystemTime)> {
    let mut observed = Vec::new();
    for Batch {
        at,
        found,
        observations,
    } in source.drain()
    {
        for id in found {
            let _ = add_stream(monitor, source, id.as_str(), None, None, None, at);
        }
        observed.extend(
            observations
                .into_iter()
                .map(|(id, observation)| (id, observation, at)),
        );
    }
    observed
}

/// Checks the stream as the command line does, then starts monitoring it.
pub fn add_stream(
    monitor: &mut Monitor,
    source: &mut Source,
    url: &str,
    name: Option<&str>,
    transport: Option<RtspTransport>,
    tls_verify: Option<bool>,
    at: SystemTime,
) -> Result<StreamId> {
    let spec = crate::stream_spec(url, name, transport, tls_verify, source.defaults())?;
    crate::check_collectable(&spec.url)?;
    let stream = monitor.add(spec, at)?;
    source.start(&stream.spec);
    Ok(stream.spec.id.clone())
}

pub fn remove_stream(
    monitor: &mut Monitor,
    source: &mut Source,
    id: &StreamId,
) -> Option<StreamSpec> {
    source.stop(id);
    monitor.remove(id)
}

pub fn pause_stream(
    monitor: &mut Monitor,
    source: &mut Source,
    id: &StreamId,
    at: SystemTime,
) -> Option<Transition> {
    let change = monitor.pause(id, at)?;
    source.stop(id);
    Some(change)
}

pub fn resume_stream(
    monitor: &mut Monitor,
    source: &mut Source,
    id: &StreamId,
    at: SystemTime,
) -> Option<Transition> {
    let change = monitor.resume(id, at)?;
    if let Some(stream) = monitor.streams().iter().find(|s| s.spec.id == *id) {
        source.start(&stream.spec);
    }
    Some(change)
}

#[cfg(test)]
mod tests {
    use std::net::UdpSocket;

    use maek_core::model::Unmeasured;

    use super::*;

    const INTERVAL: Duration = Duration::from_millis(50);

    /// Listeners on two local ports that were free a moment ago.
    fn two_listeners() -> [(u16, StreamSpec); 2] {
        let sockets = [(); 2].map(|()| UdpSocket::bind("127.0.0.1:0").unwrap());
        sockets.map(|socket| {
            let port = socket.local_addr().unwrap().port();
            (
                port,
                StreamSpec::from_url(format!("rtp://127.0.0.1:{port}")),
            )
        })
    }

    /// The observations the source made since the last drain.
    fn observations(source: &mut Source) -> Vec<(StreamId, Observation)> {
        let batches = source.drain().into_iter();
        batches.flat_map(|batch| batch.observations).collect()
    }

    /// Drains `source` until `id` reports, and returns that observation.
    fn next_from(source: &mut Source, id: &StreamId) -> Observation {
        let deadline = Instant::now() + Duration::from_secs(5);
        while Instant::now() < deadline {
            let mut observed = observations(source).into_iter();
            if let Some((_, observation)) = observed.find(|(from, _)| from == id) {
                return observation;
            }
            std::thread::sleep(INTERVAL / 5);
        }
        panic!("{id} did not report within five seconds");
    }

    #[test]
    fn a_stopped_collector_sends_nothing_more_and_frees_its_address() {
        let [(port, stopped), (_, running)] = two_listeners();
        let defaults = Defaults {
            transport: RtspTransport::Tcp,
            tls_verify: true,
        };
        let mut source =
            Source::live(&[stopped.clone(), running.clone()], INTERVAL, defaults).unwrap();
        next_from(&mut source, &stopped.id);

        source.stop(&stopped.id);
        source.drain();
        std::thread::sleep(INTERVAL * 6);
        let reporting: Vec<StreamId> = observations(&mut source)
            .into_iter()
            .map(|(id, _)| id)
            .collect();
        assert!(
            !reporting.is_empty() && reporting.iter().all(|id| *id == running.id),
            "{reporting:?}"
        );

        UdpSocket::bind(("127.0.0.1", port)).expect("the stopped port is free");
        source.start(&stopped);
        assert_eq!(
            next_from(&mut source, &stopped.id),
            Observation::Unmeasured(Unmeasured::NoPackets)
        );
    }

    #[cfg(feature = "capture")]
    mod capture {
        use std::path::PathBuf;
        use std::time::UNIX_EPOCH;

        use maek_core::health::{Health, Thresholds};

        use super::*;

        /// When the capture below begins: a whole second.
        const START: u64 = 1_764_300_000;

        /// An Ethernet frame of one UDP datagram from 10.0.0.31:40000 to
        /// 239.1.1.1:5004 carrying RTP sequence number `sequence`, 112 bytes.
        fn frame(sequence: u16) -> Vec<u8> {
            let mut rtp = vec![0x80, 96];
            rtp.extend(sequence.to_be_bytes());
            rtp.extend((u32::from(sequence) * 900).to_be_bytes());
            rtp.extend(0x31_u32.to_be_bytes());
            rtp.resize(112, 0);
            let mut frame = vec![1, 0, 0x5e, 1, 1, 1, 2, 0, 0, 0, 0, 1, 8, 0];
            let length = (20 + 8 + rtp.len()) as u16;
            frame.extend([0x45, 0]);
            frame.extend(length.to_be_bytes());
            frame.extend([0, 0, 0x40, 0, 64, 17, 0, 0, 10, 0, 0, 31, 239, 1, 1, 1]);
            frame.extend(40000_u16.to_be_bytes());
            frame.extend(5004_u16.to_be_bytes());
            frame.extend((length - 20).to_be_bytes());
            frame.extend([0, 0]);
            frame.extend(rtp);
            frame
        }

        /// A classic pcap file of 100 such packets a second for three
        /// seconds, and one more that closes the third second.
        fn capture_file(name: &str) -> PathBuf {
            let mut bytes = Vec::new();
            bytes.extend(0xa1b2_c3d4_u32.to_le_bytes());
            bytes.extend(2_u16.to_le_bytes());
            bytes.extend(4_u16.to_le_bytes());
            bytes.extend([0; 8]);
            bytes.extend(65_535_u32.to_le_bytes());
            bytes.extend(1_u32.to_le_bytes());
            for sequence in 0..=300_u16 {
                let frame = frame(sequence);
                let micros = u64::from(sequence) * 10_000;
                bytes.extend((START as u32 + (micros / 1_000_000) as u32).to_le_bytes());
                bytes.extend(((micros % 1_000_000) as u32).to_le_bytes());
                bytes.extend((frame.len() as u32).to_le_bytes());
                bytes.extend((frame.len() as u32).to_le_bytes());
                bytes.extend(frame);
            }
            let path = std::env::temp_dir()
                .join(format!("maek-source-{name}-{}.pcap", std::process::id()));
            std::fs::write(&path, bytes).unwrap();
            path
        }

        fn replay(name: &str, streams: &[StreamSpec]) -> Source {
            let defaults = Defaults {
                transport: RtspTransport::Tcp,
                tls_verify: true,
            };
            let path = capture_file(name);
            let source = Source::capture(
                streams,
                &maek_capture::Source::File(path.clone()),
                Duration::from_secs(1),
                defaults,
            );
            std::fs::remove_file(path).unwrap();
            source.unwrap()
        }

        /// Takes from `source` until its replay ends.
        fn to_the_end(
            monitor: &mut Monitor,
            source: &mut Source,
        ) -> Vec<(StreamId, Observation, SystemTime)> {
            let deadline = Instant::now() + Duration::from_secs(5);
            let mut observed = Vec::new();
            while !source.ended() {
                assert!(Instant::now() < deadline, "the replay did not end");
                observed.extend(take(monitor, source));
                std::thread::sleep(Duration::from_millis(5));
            }
            observed
        }

        fn second(seconds: u64) -> SystemTime {
            UNIX_EPOCH + Duration::from_secs(START + seconds)
        }

        #[test]
        fn a_replay_observes_each_window_at_the_capture_time_it_ended() {
            let group = StreamSpec::from_url("rtp://239.1.1.1:5004");
            let mut source = replay("windows", std::slice::from_ref(&group));
            assert_eq!(source.now(), second(0));
            let mut monitor = Monitor::new([group.clone()], Thresholds::default());

            let observed = to_the_end(&mut monitor, &mut source);
            let times: Vec<_> = observed.iter().map(|(_, _, at)| *at).collect();
            assert_eq!(times, [second(1), second(2), second(3)]);
            for (id, observation, _) in &observed {
                assert_eq!(*id, group.id);
                let Observation::Measured(sample) = observation else {
                    panic!("expected a measurement, got {observation:?}");
                };
                assert_eq!((sample.packets_received, sample.packets_lost), (100, 0));
            }
            assert_eq!(source.now(), second(3));
            assert_eq!(source.failure(), None);
        }

        #[test]
        fn a_replay_with_no_streams_monitors_the_ones_it_finds() {
            let mut source = replay("found", &[]);
            let mut monitor = Monitor::new([], Thresholds::default());

            let observed = to_the_end(&mut monitor, &mut source);
            for (id, observation, at) in observed {
                monitor.record(&id, observation, at);
            }
            let [stream] = monitor.streams() else {
                panic!("expected one stream, got {:?}", monitor.streams());
            };
            assert_eq!(stream.spec.id.as_str(), "rtp://239.1.1.1:5004");
            // Found in the first second and measured from the second.
            assert_eq!(
                (stream.health, stream.since, stream.history().len()),
                (Health::Healthy, Some(second(2)), 2)
            );
        }
    }
}
