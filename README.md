<p align="center"><img src="docs/assets/logo.svg" alt="The maek icon: a pulse whose two peaks read as the letter m" width="128"></p>

<h1 align="center">maek</h1>

<p align="center"><b><code>top</code> for RTSP and RTP streams.</b> It shows which cameras are healthy, degraded or down.</p>

<p align="center"><sub>maek is 맥, Korean for pulse.</sub></p>

<p align="center">
<a href="LICENSE"><img src="https://img.shields.io/badge/license-Apache--2.0-blue" alt="License: Apache-2.0"></a>
<a href="Cargo.toml"><img src="https://img.shields.io/badge/rust-1.89%2B-orange" alt="Rust 1.89 or later"></a>
<a href="#status-and-limits"><img src="https://img.shields.io/badge/platform-Linux%20%7C%20macOS-lightgrey" alt="Platform: Linux and macOS"></a>
</p>

![maek's Streams view in a terminal. Six camera streams are sorted by health: studio-feed is down with 10.9% loss, lobby is degraded with 3.9% loss, and four streams are healthy. A meter at the top is split green, yellow and red, and a panel at the bottom charts lobby's bitrate, loss and jitter.](docs/assets/dashboard.svg)

## What maek does

- **Measured health.** Each stream gets its bitrate, loss, jitter and fps from real packets, or a reason such as `credentials rejected` or `no packets` when maek could not measure it.
- **RTSP and RTP.** maek runs RTSP sessions over TCP, UDP or TLS, and listens for plain RTP on a unicast address or a multicast group.
- **A dashboard or plain lines.** The TUI shows every stream with its trend and charts, and `--headless` prints one line per observation or per change of health.
- **History and alerts.** maek records every change of health, counts downtime over a day, a week and a month, and tells a Slack or JSON webhook when a stream fails and recovers.
- **An HTTP API.** Other programs can read each stream's health, and add, remove, pause and resume streams, over a local JSON API.
- **No extra camera session.** maek can find streams in captured traffic and measure them from a mirror port or a pcap file, without opening a session of its own.
- **Credentials stay hidden.** maek shows, logs and stores each stream by its URL without the password.

## Install

Download a binary from the [latest release](https://github.com/ziwon/maek/releases/latest). The Linux `maek-` archives are static, so they need nothing installed. The `maek-capture-` ones also find and measure streams in captured traffic, and need libpcap (`libpcap0.8` on Debian and Ubuntu, and already on macOS).

On Linux, where `uname -m` says `x86_64`:

```sh
base=https://github.com/ziwon/maek/releases/latest/download
name=maek-v0.1.2-x86_64-unknown-linux-musl
curl -fsSLO $base/$name.tar.gz
curl -fsSLO $base/SHA256SUMS
sha256sum -c --ignore-missing SHA256SUMS
tar -xzf $name.tar.gz
sudo install $name/maek /usr/local/bin/
```

On a Mac with Apple Silicon, swap the name for `maek-v0.1.2-aarch64-apple-darwin` and check it with `shasum -a 256 -c --ignore-missing SHA256SUMS`. The binary is not signed, so download it with `curl` as above. A copy a browser downloaded needs `xattr -d com.apple.quarantine maek` first.

For an ARM64 Linux host, or to capture traffic, take the archive whose name matches: `aarch64-unknown-linux-musl`, or one of the `maek-capture-` pair.

### From source

maek builds with Cargo and Rust 1.89 or later. It is not on crates.io. In a clone of this repository, run:

```sh
cargo install --locked --path crates/maek
```

This puts `maek` in `~/.cargo/bin`. To find and measure streams in captured traffic as well, build with the `capture` feature. It needs libpcap (`libpcap-dev` on Debian and Ubuntu, and already on macOS).

```sh
cargo install --locked --path crates/maek --features capture
```

## Quick start

Try the demo, which simulates six streams and their incidents. Press `s` to sort by health, `Enter` to chart a stream, and `q` to quit.

```sh
maek --demo
```

Watch one camera. Put its user name and password in the URL if it asks for them.

```sh
maek rtsp://admin:secret@192.0.2.10/live
```

Watch several streams from a config file. Keep the file readable only by you, since it holds passwords.

```sh
cat > cameras.toml <<'EOF'
[[streams]]
name = "lobby"
url = "rtsp://admin:secret@192.0.2.10/live"

[[streams]]
name = "studio"
url = "rtp://239.1.1.1:5004"
EOF
chmod 600 cameras.toml
maek -c cameras.toml
```

`maek -c cameras.toml --demo` simulates the same streams, with no camera needed.

Run without the TUI, and print a line only when a stream's health changes. With no camera at those addresses, maek says why it measured nothing:

```console
$ maek --headless --events -c cameras.toml
2026-11-29T01:38:39Z studio unknown -> unmeasured no packets
2026-11-29T01:38:43Z lobby unknown -> down timed out
```

`maek` with no arguments reads `~/.config/maek/config.toml`.

## Stream URLs

| URL | Stream |
|---|---|
| `rtsp://[user:password@]host[:port]/path` | An RTSP camera or server, with RTP over TCP, or over UDP with `--rtsp-transport udp` |
| `rtsps://[user:password@]host[:port]/path` | The same over TLS |
| `rtp://group:port` | RTP sent to a multicast group |
| `rtp://local-address:port` | RTP sent to this host, such as `rtp://0.0.0.0:5004` |

## Keys

| Key | Action |
|---|---|
| `1` to `4`, `Tab` | Show Streams, Detail, Events or History |
| `j`, `k`, `↓`, `↑` | Select a stream |
| `Enter` | Chart the selected stream in Detail |
| `s` | Change the sort order |
| `a`, `d`, `p` | Add a stream, remove the selected one, or pause it |
| `q` | Quit |

## Documentation

- [The TUI](docs/tui.md): every panel, view and key, and the red notices.
- [Headless output](docs/headless.md): the lines `--headless` prints, and `--events`.
- [Configuration](docs/configuration.md): the config file, every key and threshold, and every flag.
- [Streams](docs/streams.md): RTSP over TCP, UDP and TLS, RTP, how maek decides health, and what each reason means.
- [History](docs/history.md): what maek records, and what `maek history` counts.
- [Alerts](docs/alerts.md): webhook alerts in the `json` and `slack` formats.
- [HTTP API](docs/api.md): every request and its answer.
- [Captured traffic](docs/capture.md): `maek sense`, and measuring streams from a mirror port or a pcap file.
- [Performance](docs/performance.md): packets the host drops, the receive buffer warning, and the load test.
- [Development](docs/development.md): the crates and their rules, tests, and the screenshots.

## Status and limits

- maek is early. Its version is 0.1.2.
- CI builds it and runs its tests on Linux and on macOS on Apple Silicon. On macOS nothing but the tests has run yet: no camera, and no real network.
- Only Linux counts the packets the kernel drops at a socket. On macOS maek counts them as the stream's loss.
- Live capture with `--capture` or `maek sense --interface` needs root. On Linux, `CAP_NET_RAW` and `CAP_NET_ADMIN` on the binary do instead.
- A load test over loopback measured 400 `rtp://` streams of 3.95 Mbps each with no loss of maek's own, at about half a CPU core. It did not test a real network card, or find where maek stops. See [Performance](docs/performance.md#load-test).

## License

Licensed under the [Apache License, Version 2.0](LICENSE).
