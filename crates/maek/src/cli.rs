use std::net::SocketAddr;
use std::path::PathBuf;

use clap::{Args, Parser, Subcommand};
use maek_core::model::RtspTransport;

#[derive(Parser, Debug)]
#[command(name = "maek", version, about, args_conflicts_with_subcommands = true)]
pub struct Cli {
    #[command(subcommand)]
    pub command: Option<Command>,

    /// Stream URLs to monitor, in addition to those in the config:
    /// rtsp://[user:password@]host[:port]/path, the same with rtsps:// for
    /// RTSP over TLS, or rtp://address:port to listen for RTP on a multicast
    /// group or local address
    pub urls: Vec<String>,

    /// Config file [default: ~/.config/maek/config.toml, if no URLs are given]
    #[arg(short, long, value_name = "FILE")]
    pub config: Option<PathBuf>,

    /// Simulate the streams instead of using the network; with no streams,
    /// simulates a built-in set
    #[arg(long)]
    pub demo: bool,

    /// Run without the TUI and print one line per observation
    #[arg(long)]
    pub headless: bool,

    /// With --headless, print a timestamped line only when a stream's health changes
    #[arg(long, requires = "headless")]
    pub events: bool,

    /// Time between observations of a stream [default: 1, or the config's]
    #[arg(short, long, value_name = "SECONDS")]
    pub interval: Option<f64>,

    /// Serve the HTTP API on this address, such as 127.0.0.1:7070 [default:
    /// the config's api_listen, if any]
    #[arg(long, value_name = "ADDR")]
    pub listen: Option<SocketAddr>,

    /// How RTSP streams that name no transport receive RTP, including those
    /// added while maek runs: tcp, or udp to measure loss on the network
    #[arg(long, value_name = "tcp|udp", default_value = "tcp")]
    pub rtsp_transport: RtspTransport,

    /// Accept any certificate from the rtsps:// servers given on the command
    /// line or added while maek runs, such as a camera's self-signed one
    #[arg(long)]
    pub tls_insecure: bool,

    /// Do not record health changes in the history file
    #[arg(long)]
    pub no_history: bool,

    /// Measure the streams in packets captured on this interface, such as a
    /// switch's mirror port, instead of connecting to them; with no streams,
    /// monitor the ones found
    #[arg(long, value_name = "IFACE", conflicts_with_all = ["capture_file", "demo"])]
    pub capture: Option<String>,

    /// Measure the streams in this capture file (pcap or pcapng), replayed in
    /// capture time; with --headless, exit at its end
    #[arg(long, value_name = "FILE", conflicts_with = "demo")]
    pub capture_file: Option<PathBuf>,
}

impl Cli {
    /// The capture option given, as it is spelled on the command line.
    pub fn capture_flag(&self) -> Option<&'static str> {
        if self.capture.is_some() {
            Some("--capture")
        } else if self.capture_file.is_some() {
            Some("--capture-file")
        } else {
            None
        }
    }

    pub fn capturing(&self) -> bool {
        self.capture_flag().is_some()
    }

    /// Whether streams come from a capture file, whose time is past.
    pub fn replaying(&self) -> bool {
        self.capture_file.is_some()
    }
}

#[derive(Subcommand, Debug)]
pub enum Command {
    /// Find RTSP and RTP streams in captured traffic and print them as config
    Sense(SenseArgs),
    /// Show how long each stream was down, and how often, over the last day,
    /// week and month
    History(HistoryArgs),
}

#[derive(Args, Debug)]
pub struct HistoryArgs {
    /// History file to read [default: the config's history_path, or
    /// ~/.local/state/maek/history.sqlite3]
    #[arg(long, value_name = "PATH")]
    pub db: Option<PathBuf>,

    /// Print comma-separated values, with durations in whole seconds
    #[arg(long)]
    pub csv: bool,
}

/// A build without capture support parses these only to say so.
#[derive(Args, Debug)]
#[cfg_attr(
    feature = "capture",
    command(group(clap::ArgGroup::new("input").required(true).args(["interface", "read"])))
)]
#[cfg_attr(not(feature = "capture"), allow(dead_code))]
pub struct SenseArgs {
    /// Capture on this network interface
    #[arg(long, value_name = "IFACE")]
    pub interface: Option<String>,

    /// Read this capture file (pcap or pcapng)
    #[arg(long, value_name = "FILE")]
    pub read: Option<PathBuf>,

    /// How long to capture, or how much of the file to read [default: 30
    /// for an interface, the whole file]
    #[arg(long, value_name = "N", value_parser = clap::value_parser!(u64).range(1..))]
    pub seconds: Option<u64>,
}
