mod cli;
mod config;
mod source;
mod tui;

use std::io::{self, Write as _};
use std::net::IpAddr;
use std::time::{Duration, SystemTime};

use anyhow::{Context as _, Result, bail};
use clap::Parser;
use maek_core::health::Health;
use maek_core::model::{Observation, StreamSpec};
use maek_core::monitor::{Monitor, StreamState};
use maek_proto::url::{Scheme, StreamUrl, redact};

use crate::cli::Cli;
use crate::config::Config;
use crate::source::Source;

/// How often the front ends look for new observations.
const POLL_PERIOD: Duration = Duration::from_millis(100);

fn main() -> Result<()> {
    let cli = Cli::parse();
    let config = load_config(&cli)?;

    let interval = Duration::try_from_secs_f64(cli.interval.or(config.interval).unwrap_or(1.0))
        .ok()
        .filter(|interval| !interval.is_zero())
        .context("the interval must be a positive number of seconds")?;

    let mut streams = config.streams();
    streams.extend(cli.urls.iter().map(StreamSpec::from_url));
    if streams.is_empty() && cli.demo {
        streams = demo_streams();
    }
    if streams.is_empty() {
        bail!("no streams to monitor; pass stream URLs or list them in the config file");
    }
    let mut monitor = Monitor::new(streams, config.thresholds());
    let streams: Vec<StreamSpec> = monitor.streams().iter().map(|s| s.spec.clone()).collect();

    let source = if cli.demo {
        Source::demo(&streams, interval)
    } else {
        for stream in &streams {
            check_collectable(&stream.url)?;
        }
        Source::live(&streams, interval)?
    };

    if cli.headless {
        run_headless(&mut monitor, source)
    } else {
        tui::run(&mut monitor, source)
    }
}

/// Loads the config named on the command line. Without one, and with nothing
/// else to monitor, falls back to the default config file, which must then
/// exist and name at least one stream.
fn load_config(cli: &Cli) -> Result<Config> {
    if let Some(path) = &cli.config {
        return Config::load(path);
    }
    if !cli.urls.is_empty() || cli.demo {
        return Ok(Config::default());
    }
    let path = config::default_path().context("no streams given and no home directory")?;
    if !path.exists() {
        bail!(
            "no streams given; pass stream URLs, use --demo, or list streams in {}",
            path.display()
        );
    }
    let config = Config::load(&path)?;
    if config.streams().is_empty() {
        bail!("{} lists no streams", path.display());
    }
    Ok(config)
}

/// Rejects, before anything starts, URLs that no collector can handle.
fn check_collectable(url: &str) -> Result<()> {
    let shown = redact(url);
    let parsed = StreamUrl::parse(url).with_context(|| format!("invalid stream URL {shown}"))?;
    match parsed.scheme {
        Scheme::Rtsp => Ok(()),
        Scheme::Rtsps => bail!("{shown}: rtsps:// (RTSP over TLS) is not supported yet"),
        Scheme::Rtp if parsed.host.parse::<IpAddr>().is_err() => bail!(
            "{shown}: rtp:// needs the IP address to listen on, such as a multicast group or 0.0.0.0"
        ),
        Scheme::Rtp => Ok(()),
    }
}

fn demo_streams() -> Vec<StreamSpec> {
    [
        ("lobby", "rtsp://demo.invalid/lobby"),
        ("parking-north", "rtsp://demo.invalid/parking/north"),
        ("parking-south", "rtsp://demo.invalid/parking/south"),
        ("loading-dock", "rtsp://demo.invalid/dock"),
        ("server-room", "rtsp://demo.invalid/server-room"),
        ("studio-feed", "rtp://239.1.1.1:5004"),
    ]
    .into_iter()
    .map(|(name, url)| StreamSpec::new(name, url))
    .collect()
}

/// Prints one line per observation until stdout closes.
fn run_headless(monitor: &mut Monitor, mut source: Source) -> Result<()> {
    let mut stdout = io::stdout().lock();
    loop {
        for (id, observation) in source.drain() {
            let Some((stream, _)) = monitor.record(&id, observation, SystemTime::now()) else {
                continue;
            };
            if writeln!(stdout, "{}", headless_line(stream)).is_err() {
                return Ok(());
            }
        }
        std::thread::sleep(POLL_PERIOD);
    }
}

fn headless_line(stream: &StreamState) -> String {
    let health = match stream.health {
        Health::Unknown => "unknown",
        Health::Healthy => "healthy",
        Health::Degraded => "degraded",
        Health::Unmeasured => "unmeasured",
        Health::Down => "down",
    };
    let detail = match stream.latest() {
        None => String::new(),
        Some(Observation::Measured(sample)) => {
            let fps = sample
                .fps
                .map_or_else(String::new, |fps| format!(" fps={fps:.1}"));
            format!(
                "bitrate={:.0}kbps loss={:.2}% jitter={:.1}ms{fps}",
                sample.bitrate_kbps, sample.loss_pct, sample.jitter_ms
            )
        }
        Some(Observation::Unmeasured(reason)) => reason.to_string(),
        Some(Observation::Unreachable(reason)) => reason.to_string(),
    };
    format!("{} {health} {detail}", stream.spec.name)
}
