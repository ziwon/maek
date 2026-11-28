//! Where observations come from: the simulator or live collectors. Front ends
//! change which streams are monitored only through the `*_stream` functions,
//! so the monitor and the source always agree.

use std::collections::HashMap;
use std::sync::mpsc::{Receiver, Sender, channel};
use std::time::{Duration, Instant, SystemTime};

use anyhow::{Context as _, Result};
use maek_core::collect::{self, Tls, sim::Sim};
use maek_core::model::{Observation, RtspTransport, StreamId, StreamSpec};
use maek_core::monitor::{Monitor, Transition};
use tokio::runtime::Runtime;
use tokio::task::JoinHandle;

pub enum Source {
    Demo {
        sims: Vec<(StreamId, Sim)>,
        interval: Duration,
        next_step: Instant,
        rtsp_transport: RtspTransport,
    },
    Live {
        collectors: HashMap<StreamId, JoinHandle<()>>,
        sender: Sender<(StreamId, Observation)>,
        observations: Receiver<(StreamId, Observation)>,
        interval: Duration,
        rtsp_transport: RtspTransport,
        tls: Tls,
        /// Runs the collectors; dropping it stops them.
        runtime: Runtime,
    },
}

impl Source {
    /// `rtsp_transport` is for streams added later that name no transport.
    pub fn demo(streams: &[StreamSpec], interval: Duration, rtsp_transport: RtspTransport) -> Self {
        let mut source = Self::Demo {
            sims: Vec::new(),
            interval,
            next_step: Instant::now(),
            rtsp_transport,
        };
        for stream in streams {
            source.start(stream);
        }
        source
    }

    /// Starts one collector per stream on a background runtime, checking
    /// `rtsps://` servers against the system's trusted roots. `rtsp_transport`
    /// is for streams added later that name no transport.
    pub fn live(
        streams: &[StreamSpec],
        interval: Duration,
        rtsp_transport: RtspTransport,
    ) -> Result<Self> {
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
            rtsp_transport,
            tls: Tls::system(),
            runtime,
        };
        for stream in streams {
            source.start(stream);
        }
        Ok(source)
    }

    pub fn start(&mut self, stream: &StreamSpec) {
        match self {
            Self::Demo { sims, .. } => sims.push((stream.id.clone(), Sim::new(&stream.id))),
            Self::Live {
                collectors,
                sender,
                interval,
                tls,
                runtime,
                ..
            } => {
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

    fn rtsp_transport(&self) -> RtspTransport {
        match self {
            Self::Demo { rtsp_transport, .. } | Self::Live { rtsp_transport, .. } => {
                *rtsp_transport
            }
        }
    }

    /// Returns the observations made since the last call, without blocking.
    pub fn drain(&mut self) -> Vec<(StreamId, Observation)> {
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
                sims.iter_mut()
                    .map(|(id, sim)| (id.clone(), sim.step()))
                    .collect()
            }
            Self::Live { observations, .. } => observations.try_iter().collect(),
        }
    }
}

/// Checks the stream as the command line does, then starts monitoring it.
pub fn add_stream(
    monitor: &mut Monitor,
    source: &mut Source,
    url: &str,
    name: Option<&str>,
    transport: Option<RtspTransport>,
    at: SystemTime,
) -> Result<StreamId> {
    let spec = crate::stream_spec(url, name, transport, source.rtsp_transport())?;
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

    /// Drains `source` until `id` reports, and returns that observation.
    fn next_from(source: &mut Source, id: &StreamId) -> Observation {
        let deadline = Instant::now() + Duration::from_secs(5);
        while Instant::now() < deadline {
            if let Some((_, observation)) = source.drain().into_iter().find(|(from, _)| from == id)
            {
                return observation;
            }
            std::thread::sleep(INTERVAL / 5);
        }
        panic!("{id} did not report within five seconds");
    }

    #[test]
    fn a_stopped_collector_sends_nothing_more_and_frees_its_address() {
        let [(port, stopped), (_, running)] = two_listeners();
        let mut source = Source::live(
            &[stopped.clone(), running.clone()],
            INTERVAL,
            RtspTransport::Tcp,
        )
        .unwrap();
        next_from(&mut source, &stopped.id);

        source.stop(&stopped.id);
        source.drain();
        std::thread::sleep(INTERVAL * 6);
        let reporting: Vec<StreamId> = source.drain().into_iter().map(|(id, _)| id).collect();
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
}
