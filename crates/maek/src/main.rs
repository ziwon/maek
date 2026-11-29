mod api;
mod cli;
mod config;
mod history;
mod notify;
mod source;
mod tui;

use std::io::{self, Write as _};
use std::net::IpAddr;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use anyhow::{Context as _, Result, bail};
use clap::Parser;
use maek_core::collect::ReceiveBuffer;
use maek_core::health::Health;
use maek_core::model::{Observation, RtspTransport, StreamSpec};
use maek_core::monitor::{Cause, Monitor, StreamState, Transition};
use maek_proto::url::{Scheme, StreamUrl, redact};

use crate::api::Requests;
use crate::cli::{Cli, Command, SenseArgs};
use crate::config::Config;
use crate::history::{HistoryWriter, Target};
use crate::notify::Alerts;
use crate::source::Source;

/// How often the front ends look for new observations.
const POLL_PERIOD: Duration = Duration::from_millis(100);

fn main() -> Result<()> {
    let cli = Cli::parse();
    if let Some(command) = cli.command {
        return match command {
            Command::Sense(args) => sense(args),
            Command::History(args) => history::show(&args),
        };
    }
    #[cfg(not(feature = "capture"))]
    if let Some(flag) = cli.capture_flag() {
        bail!("{flag} needs a build with --features capture");
    }
    let config = load_config(&cli)?;

    let interval = Duration::try_from_secs_f64(cli.interval.or(config.interval).unwrap_or(1.0))
        .ok()
        .filter(|interval| !interval.is_zero())
        .context("the interval must be a positive number of seconds")?;

    let defaults = Defaults {
        transport: cli.rtsp_transport,
        tls_verify: !cli.tls_insecure,
    };
    let mut streams = config.streams(cli.rtsp_transport)?;
    for url in &cli.urls {
        streams.push(stream_spec(url, None, None, None, defaults)?);
    }
    if streams.is_empty() && cli.demo {
        streams = demo_streams();
    }
    if streams.is_empty() && !cli.capturing() {
        bail!("no streams to monitor; pass stream URLs or list them in the config file");
    }
    let mut monitor = Monitor::new(streams, config.thresholds());
    let streams: Vec<StreamSpec> = monitor.streams().iter().map(|s| s.spec.clone()).collect();

    let history = Target::of(&cli, &config);
    let requests = api::start(cli.listen.or(config.api_listen), config.api_token)?;
    // Simulated streams carry the config's names, so their alerts would
    // pass for real ones, and a replay's would report the past as news.
    let alerts = notify::start(config.alerts.filter(|_| !cli.demo && !cli.replaying()))?;
    let source = start_source(&cli, &streams, interval, defaults)?;

    let history = HistoryWriter::start(history, source.now());
    if cli.headless {
        // A capture opens no TLS connection, so nothing goes unverified.
        let unverified = streams
            .iter()
            .filter(|stream| !stream.tls_verify && !cli.capturing());
        for stream in unverified {
            eprintln!(
                "warning: {}: TLS unverified; maek accepts any certificate this server presents",
                stream.id
            );
        }
        run_headless(&mut monitor, source, &requests, history, alerts, cli.events)
    } else {
        tui::run(&mut monitor, source, &requests, history, alerts)
    }
}

#[cfg(feature = "capture")]
fn sense(args: SenseArgs) -> Result<()> {
    let source = match (args.interface, args.read) {
        (Some(interface), _) => maek_capture::Source::Interface(interface),
        (None, Some(path)) => maek_capture::Source::File(path),
        (None, None) => bail!("pass --interface IFACE or --read FILE"),
    };
    let config = maek_capture::report(&source, args.seconds.map(Duration::from_secs))?;
    let _ = io::stdout().write_all(config.as_bytes());
    Ok(())
}

#[cfg(not(feature = "capture"))]
fn sense(_: SenseArgs) -> Result<()> {
    bail!("maek sense needs a build with --features capture")
}

/// The collectors for `streams`: simulated, measuring captured packets, or
/// live sessions and listeners.
fn start_source(
    cli: &Cli,
    streams: &[StreamSpec],
    interval: Duration,
    defaults: Defaults,
) -> Result<Source> {
    if cli.demo {
        return Ok(Source::demo(streams, interval, defaults));
    }
    for stream in streams {
        check_collectable(&stream.url)?;
    }
    #[cfg(feature = "capture")]
    {
        let input = match (&cli.capture, &cli.capture_file) {
            (Some(interface), _) => Some(maek_capture::Source::Interface(interface.clone())),
            (None, Some(path)) => Some(maek_capture::Source::File(path.clone())),
            (None, None) => None,
        };
        if let Some(input) = input {
            return Source::capture(streams, &input, interval, defaults);
        }
    }
    Source::live(streams, interval, defaults)
}

/// Loads the config named on the command line. Without one, and with nothing
/// else to monitor, falls back to the default config file, which must then
/// exist and name at least one stream. A capture needs neither, since it can
/// monitor the streams it finds.
fn load_config(cli: &Cli) -> Result<Config> {
    if let Some(path) = &cli.config {
        return Config::load(path);
    }
    if !cli.urls.is_empty() || cli.demo {
        return Ok(Config::default());
    }
    let path = match config::default_path() {
        Some(path) => path,
        None if cli.capturing() => return Ok(Config::default()),
        None => bail!("no streams given and no home directory"),
    };
    if !path.exists() {
        if cli.capturing() {
            return Ok(Config::default());
        }
        bail!(
            "no streams given; pass stream URLs, use --demo, or list streams in {}",
            path.display()
        );
    }
    let config = Config::load(&path)?;
    if config.streams(cli.rtsp_transport)?.is_empty() && !cli.capturing() {
        bail!("{} lists no streams", path.display());
    }
    Ok(config)
}

/// What a stream gets for each setting it does not name.
#[derive(Debug, Clone, Copy)]
pub struct Defaults {
    pub transport: RtspTransport,
    pub tls_verify: bool,
}

/// The stream a user describes in the config, on the command line, in the
/// TUI's add line or in an API request. A setting it does not name comes from
/// `defaults`, except that an `rtsps://` stream always carries its media over
/// TCP, inside TLS.
pub fn stream_spec(
    url: &str,
    name: Option<&str>,
    transport: Option<RtspTransport>,
    tls_verify: Option<bool>,
    defaults: Defaults,
) -> Result<StreamSpec> {
    let mut spec = match name {
        Some(name) => StreamSpec::new(name, url),
        None => StreamSpec::from_url(url),
    };
    match StreamUrl::parse(url).map(|url| url.scheme) {
        Ok(Scheme::Rtp) if transport.is_some() => {
            bail!("{}: only rtsp:// streams take a transport", spec.id)
        }
        Ok(Scheme::Rtsps) if transport == Some(RtspTransport::Udp) => bail!(
            "{}: rtsps:// streams carry media inside TLS; UDP transport would need SRTP",
            spec.id
        ),
        Ok(Scheme::Rtsps) => spec.tls_verify = tls_verify.unwrap_or(defaults.tls_verify),
        Ok(_) if tls_verify.is_some() => {
            bail!("{}: only rtsps:// streams take tls_verify", spec.id)
        }
        _ => spec.transport = transport.unwrap_or(defaults.transport),
    }
    Ok(spec)
}

/// Rejects, before anything starts, URLs that no collector can handle.
fn check_collectable(url: &str) -> Result<()> {
    let shown = redact(url);
    let parsed = StreamUrl::parse(url).with_context(|| format!("invalid stream URL {shown}"))?;
    match parsed.scheme {
        Scheme::Rtsp | Scheme::Rtsps => Ok(()),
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

/// Runs until stdout closes, a signal asks maek to stop, or a replay reaches
/// the end of its file. A second signal stops it at once.
fn run_headless(
    monitor: &mut Monitor,
    mut source: Source,
    requests: &Requests,
    mut history: HistoryWriter,
    mut alerts: Alerts,
    events: bool,
) -> Result<()> {
    let stop = Arc::new(AtomicBool::new(false));
    for signal in signal_hook::consts::TERM_SIGNALS {
        signal_hook::flag::register_conditional_shutdown(*signal, 1, Arc::clone(&stop))?;
        signal_hook::flag::register(*signal, Arc::clone(&stop))?;
    }
    let mut stdout = io::stdout().lock();
    let mut reported = false;
    let mut warned = false;
    'run: while !stop.load(Ordering::Relaxed) {
        let observed = source::take(monitor, &mut source);
        if !warned && let Some(warning) = source.receive_buffer().and_then(buffer_warning) {
            eprintln!("warning: {warning}");
            warned = true;
        }
        let now = source.now();
        let changes = requests.answer(monitor, &mut source, &history, alerts.deliveries(), now);
        for change in changes.iter().filter(|_| events) {
            let name = api::name_of(monitor, &change.stream);
            if writeln!(stdout, "{}", event_line(name, change)).is_err() {
                break 'run;
            }
        }
        for (id, observation, at) in observed {
            let Some((stream, change)) = monitor.record(&id, observation, at) else {
                continue;
            };
            let name = &stream.spec.name;
            let line = if events {
                let Some(change) = change else { continue };
                event_line(name, &change)
            } else {
                format!(
                    "{name} {} {}",
                    health_name(stream.health),
                    detail(observation)
                )
            };
            if writeln!(stdout, "{line}").is_err() {
                break 'run;
            }
        }
        history.feed(monitor, now);
        for failure in alerts.update(monitor, now) {
            eprintln!("{failure}");
        }
        if !reported && let Some(error) = history.error() {
            eprintln!("{error}");
            reported = true;
        }
        if source.ended() {
            break;
        }
        std::thread::sleep(POLL_PERIOD);
    }
    let now = source.now();
    history.close(monitor, now);
    if !reported && let Some(error) = history.error() {
        eprintln!("{error}");
    }
    for failure in alerts.close(monitor, now) {
        eprintln!("{failure}");
    }
    match source.failure() {
        Some(failure) => bail!("{failure}"),
        None => Ok(()),
    }
}

fn event_line(name: &str, change: &Transition) -> String {
    format!(
        "{} {name} {} -> {} {}",
        utc_timestamp(change.at),
        health_name(change.from),
        health_name(change.to),
        cause(change.cause)
    )
}

fn health_name(health: Health) -> &'static str {
    match health {
        Health::Unknown => "unknown",
        Health::Healthy => "healthy",
        Health::Degraded => "degraded",
        Health::Unmeasured => "unmeasured",
        Health::Down => "down",
        Health::Paused => "paused",
    }
}

/// The observation that describes the stream now. Only a health that came
/// from an observation has one: a paused stream is not measured, and a
/// resumed one keeps the observation from before its pause.
fn current(stream: &StreamState) -> Option<&Observation> {
    stream
        .latest()
        .filter(|_| !matches!(stream.health, Health::Paused | Health::Unknown))
}

fn cause(cause: Cause) -> String {
    match cause {
        Cause::Observed(observation) => detail(observation),
        Cause::Operator => "operator".into(),
    }
}

fn detail(observation: Observation) -> String {
    match observation {
        Observation::Measured(sample) => {
            let fps = sample
                .fps
                .map_or_else(String::new, |fps| format!(" fps={fps:.1}"));
            format!(
                "bitrate={:.0}kbps loss={:.2}% jitter={:.1}ms{fps}",
                sample.bitrate_kbps, sample.loss_pct, sample.jitter_ms
            )
        }
        Observation::Unmeasured(reason) => reason.to_string(),
        Observation::Unreachable(reason) => reason.to_string(),
    }
}

/// Why bursts may overflow maek's UDP sockets, when the system grants them
/// less receive buffer than maek asks for.
fn buffer_warning(buffer: ReceiveBuffer) -> Option<String> {
    let advice = if cfg!(target_os = "linux") {
        format!("; raise net.core.rmem_max to {}", buffer.asked)
    } else {
        String::new()
    };
    buffer.is_short().then(|| {
        format!(
            "the kernel granted {} KB of the {} KB receive buffer maek asks for, so bursts may be dropped here{advice}",
            buffer.granted / 1024,
            buffer.asked / 1024
        )
    })
}

/// A duration the way the TUI's `FOR` column shows it: `12s`, `3m`, `2h05m`,
/// `4d03h`.
fn short_duration(duration: Duration) -> String {
    let seconds = duration.as_secs();
    let minutes = seconds / 60;
    let hours = minutes / 60;
    match seconds {
        0..=59 => format!("{seconds}s"),
        60..=3599 => format!("{minutes}m"),
        3600..=86399 => format!("{hours}h{:02}m", minutes % 60),
        _ => format!("{}d{:02}h", hours / 24, hours % 24),
    }
}

fn utc_timestamp(at: SystemTime) -> String {
    let nanos = match at.duration_since(UNIX_EPOCH) {
        Ok(duration) => duration.as_nanos() as i128,
        Err(error) => -(error.duration().as_nanos() as i128),
    };
    let seconds = nanos.div_euclid(1_000_000_000);
    let days = seconds.div_euclid(86_400);

    // The Gregorian leap-year pattern repeats every 146097 days.
    let mut year = 1970 + 400 * days.div_euclid(146_097);
    let mut day = days.rem_euclid(146_097);
    let february = loop {
        let leap = i128::from(year % 4 == 0 && (year % 100 != 0 || year % 400 == 0));
        if day < 365 + leap {
            break 28 + leap;
        }
        day -= 365 + leap;
        year += 1;
    };
    let mut month = 1;
    for length in [31, february, 31, 30, 31, 30, 31, 31, 30, 31, 30, 31] {
        if day < length {
            break;
        }
        day -= length;
        month += 1;
    }
    let day = day + 1;
    let time = seconds.rem_euclid(86_400);
    let (hour, minute, second) = (time / 3600, time / 60 % 60, time % 60);
    format!("{year:04}-{month:02}-{day:02}T{hour:02}:{minute:02}:{second:02}Z")
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The warning advises raising `net.core.rmem_max` only on Linux.
    #[cfg(target_os = "linux")]
    #[test]
    fn warns_only_about_a_buffer_smaller_than_maek_asks_for() {
        let asked = 4 * 1024 * 1024;
        let short = ReceiveBuffer {
            asked,
            granted: 212_992,
        };
        assert_eq!(
            buffer_warning(short).as_deref(),
            Some(
                "the kernel granted 208 KB of the 4096 KB receive buffer maek asks for, so bursts may be dropped here; raise net.core.rmem_max to 4194304"
            )
        );
        let full = ReceiveBuffer {
            asked,
            granted: asked,
        };
        assert_eq!(buffer_warning(full), None);
    }

    #[test]
    fn event_timestamps_use_whole_utc_seconds() {
        assert_eq!(
            utc_timestamp(UNIX_EPOCH - Duration::from_millis(1)),
            "1969-12-31T23:59:59Z"
        );
        for (seconds, expected) in [
            (0, "1970-01-01T00:00:00Z"),
            (951_827_696, "2000-02-29T12:34:56Z"),
            (4_107_542_400, "2100-03-01T00:00:00Z"),
        ] {
            assert_eq!(
                utc_timestamp(UNIX_EPOCH + Duration::from_secs(seconds)),
                expected
            );
        }
    }
}
