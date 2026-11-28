use std::net::SocketAddr;
use std::path::PathBuf;

use clap::Parser;

#[derive(Parser, Debug)]
#[command(name = "maek", version, about)]
pub struct Cli {
    /// Stream URLs to monitor, in addition to those in the config:
    /// rtsp://[user:password@]host[:port]/path, or rtp://address:port to
    /// listen for RTP on a multicast group or local address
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
}
