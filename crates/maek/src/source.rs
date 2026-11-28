//! Where observations come from: the simulator or live collectors.

use std::sync::mpsc::{Receiver, channel};
use std::time::{Duration, Instant};

use anyhow::{Context as _, Result};
use maek_core::collect::{self, sim::Sim};
use maek_core::model::{Observation, StreamId, StreamSpec};
use tokio::runtime::Runtime;

pub enum Source {
    Demo {
        sims: Vec<(StreamId, Sim)>,
        interval: Duration,
        next_step: Instant,
    },
    Live {
        observations: Receiver<(StreamId, Observation)>,
        /// Runs the collectors; dropping it stops them.
        _runtime: Runtime,
    },
}

impl Source {
    pub fn demo(streams: &[StreamSpec], interval: Duration) -> Self {
        Self::Demo {
            sims: streams
                .iter()
                .map(|stream| (stream.id.clone(), Sim::new(&stream.id)))
                .collect(),
            interval,
            next_step: Instant::now(),
        }
    }

    /// Starts one collector per stream on a background runtime.
    pub fn live(streams: &[StreamSpec], interval: Duration) -> Result<Self> {
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .enable_all()
            .build()
            .context("failed to start the async runtime")?;
        let (sender, observations) = channel();
        for stream in streams {
            runtime.spawn(collect::run(stream.clone(), interval, sender.clone()));
        }
        Ok(Self::Live {
            observations,
            _runtime: runtime,
        })
    }

    /// Returns the observations made since the last call, without blocking.
    pub fn drain(&mut self) -> Vec<(StreamId, Observation)> {
        match self {
            Self::Demo {
                sims,
                interval,
                next_step,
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
