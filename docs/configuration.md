# Configuration

maek takes its streams and settings from the command line and from one TOML file.

## Which config file maek reads

- `maek` with no arguments reads `~/.config/maek/config.toml`, or `$XDG_CONFIG_HOME/maek/config.toml` when `XDG_CONFIG_HOME` is set. The file must exist and list at least one stream.
- `-c FILE` reads another file.
- With stream URLs on the command line, or with `--demo`, maek reads no file unless you pass `-c`.
- With `--capture` or `--capture-file` and no stream URLs, maek reads the default file if it exists. Without it, maek monitors the streams it finds. See [Captured traffic](capture.md).

URLs given on the command line are monitored in addition to the file's streams. `--interval` overrides the file's `interval`, and `--listen` overrides its `api_listen`.

`--demo` simulates the streams it is given, from `-c` or the command line. With none, it simulates a built-in set of six.

The file holds camera passwords and webhook URLs, so keep it readable only by you (`chmod 600`).

## Example

```toml
interval = 1.0              # seconds between observations

[thresholds]                # all optional; these are the defaults
loss_degraded_pct = 2.0     # above this: degraded
loss_down_pct = 10.0        # above this: down
jitter_degraded_ms = 50.0   # above this: degraded
min_bitrate_kbps = 10.0     # below this: down

[[streams]]
name = "lobby"              # optional; defaults to the URL without credentials
url = "rtsp://admin:secret@10.0.0.5/live"
transport = "udp"           # rtsp:// only: "tcp" or "udp"
```

A key maek does not know is an error. When the file does not parse, maek names the line and column, and it replaces each quoted value in the message with `"…"`, so the error never shows a password.

## Top-level keys

Put these keys above the config's first `[table]`, as TOML requires of top-level keys.

| Key | Default | Meaning |
|---|---|---|
| `interval` | `1.0` | Seconds between observations of a stream. Must be more than 0. `--interval` overrides it |
| `history` | `true` | `false` records nothing, like `--no-history`. See [History](history.md) |
| `history_path` | `~/.local/state/maek/history.sqlite3` | Where to record health changes. See [History](history.md#the-history-file) |
| `api_listen` | none | The address to serve the HTTP API on, such as `"127.0.0.1:7070"`. `--listen` overrides it. See [HTTP API](api.md) |
| `api_token` | none | The bearer token every API request must carry. Printable ASCII with no spaces. Required when the API listens on an address that is not loopback |

## Thresholds

`[thresholds]` sets the limits that decide a measured stream's health. Every key is optional.

| Key | Default | A stream is |
|---|---|---|
| `loss_degraded_pct` | `2.0` | degraded when its loss is above this |
| `loss_down_pct` | `10.0` | down when its loss is above this |
| `jitter_degraded_ms` | `50.0` | degraded when its jitter is above this |
| `min_bitrate_kbps` | `10.0` | down when its bitrate is below this |

[Health](streams.md#health) gives the order in which maek applies them. The TUI's loss bar and loss chart reach up to `loss_down_pct`, and its jitter chart up to `jitter_degraded_ms`.

## Streams

Each `[[streams]]` entry is one stream.

| Key | Required | Meaning |
|---|---|---|
| `url` | yes | The stream's URL. [URL forms](streams.md#url-forms) lists them |
| `name` | no | The name maek shows. Defaults to the URL without credentials |
| `transport` | no | `rtsp://` only: `"tcp"` or `"udp"`. Defaults to `--rtsp-transport`, which defaults to `tcp`. See [RTSP over TCP or UDP](streams.md#rtsp-over-tcp-or-udp) |
| `tls_verify` | no | `rtsps://` only: `false` accepts any certificate the server presents. Defaults to `true`. See [RTSP over TLS](streams.md#rtsp-over-tls) |

A stream is known by its URL without credentials. That id names it in the history file, in alerts and in the API.

## Alerts

`[alerts]` and `[[alerts.webhooks]]` tell a webhook when a stream goes wrong. [Alerts](alerts.md) lists their keys.

## Command-line flags

```text
maek [OPTIONS] [URLS]...
maek sense [OPTIONS] <--interface <IFACE>|--read <FILE>>
maek history [OPTIONS]
```

`URLS` are stream URLs to monitor, in addition to those in the config.

| Flag | Meaning |
|---|---|
| `-c FILE`, `--config FILE` | Read this config file instead of the default one |
| `--demo` | Simulate the streams instead of using the network. With no streams, simulate a built-in set |
| `--headless` | Run without the TUI and print one line per observation. See [Headless output](headless.md) |
| `--events` | With `--headless`, print a timestamped line only when a stream's health changes |
| `-i SECONDS`, `--interval SECONDS` | Time between observations of a stream. Default 1, or the config's `interval` |
| `--listen ADDR` | Serve the HTTP API on this address, such as `127.0.0.1:7070`. Default: the config's `api_listen`, if any |
| `--rtsp-transport tcp` or `--rtsp-transport udp` | How RTSP streams that name no transport receive RTP, including those added while maek runs. Default `tcp` |
| `--tls-insecure` | Accept any certificate from the `rtsps://` servers given on the command line or added while maek runs |
| `--no-history` | Do not record health changes in the history file |
| `--capture IFACE` | Measure the streams in packets captured on this interface instead of connecting to them. With no streams, monitor the ones found. Needs a build with the `capture` feature |
| `--capture-file FILE` | Measure the streams in this pcap or pcapng file, replayed in capture time. With `--headless`, exit at its end. Needs a build with the `capture` feature |
| `-h`, `--help` | Print help |
| `-V`, `--version` | Print the version |

`maek sense` takes these flags. See [Finding streams with maek sense](capture.md#finding-streams-with-maek-sense).

| Flag | Meaning |
|---|---|
| `--interface IFACE` | Capture on this network interface |
| `--read FILE` | Read this pcap or pcapng file |
| `--seconds N` | How long to capture, or how much of the file to read. Default 30 for an interface, the whole file |

`maek history` takes these flags. See [Reading the history](history.md#reading-the-history).

| Flag | Meaning |
|---|---|
| `--db PATH` | Read this history file. Default: the config's `history_path`, or `~/.local/state/maek/history.sqlite3` |
| `--csv` | Print comma-separated values, with durations in whole seconds |

## Errors at startup

maek checks its streams and settings before it starts. Each error prints `Error: ` and the message on stderr, and maek exits with status 1. URLs in these messages never include credentials.

| Message | Cause |
|---|---|
| `no streams given; pass stream URLs, use --demo, or list streams in <path>` | No URL, no `-c`, and no default config file |
| `<path> lists no streams` | The default config file has no `[[streams]]` |
| `no streams to monitor; pass stream URLs or list them in the config file` | The file given with `-c` lists no streams, and no URL was given |
| `invalid config file <path>: line <l>, column <c>: <message>` | The file is not valid TOML, or has a key or value maek does not take |
| `the interval must be a positive number of seconds` | `interval` or `--interval` is 0 or less |
| `invalid stream URL <url>` | A URL that maek cannot parse |
| `<url>: rtp:// needs the IP address to listen on, such as a multicast group or 0.0.0.0` | An `rtp://` URL with a host name |
| `<url>: only rtsp:// streams take a transport` | `transport` on an `rtp://` stream |
| `<url>: rtsps:// streams carry media inside TLS; UDP transport would need SRTP` | `transport = "udp"` on an `rtsps://` stream |
| `<url>: only rtsps:// streams take tls_verify` | `tls_verify` on a stream that is not `rtsps://` |
| `--listen <addr> needs api_token` | The API listens on an address that is not loopback, and the config has no `api_token` |
| `[alerts] needs at least one [[alerts.webhooks]]` | `[alerts]` with no webhook |
| `webhook <scheme://host[:port]>: use https://, or http:// to a loopback address` | A webhook URL maek refuses. See [Webhook URLs](alerts.md#webhook-urls) |
| `--capture needs a build with --features capture`, or the same for `--capture-file` | Either flag in a build without the `capture` feature |
| `maek sense needs a build with --features capture` | `maek sense` in a build without the `capture` feature |
