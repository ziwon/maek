# maek

`top` for RTSP/RTP streams: a terminal monitor that shows which camera and
media streams are healthy, degraded or down, based on packets it actually
measured.

Status: early. Not yet supported: `rtsps://`, RTSP over UDP transport, alerts
and history.

| URL | What maek does |
|---|---|
| `rtsp://[user:password@]host[:port]/path` | Keeps an RTSP session open over TCP-interleaved transport and measures the first video track |
| `rtp://group:port` | Joins the multicast group and measures the RTP it receives |
| `rtp://local-address:port` | Listens on that local address, e.g. `rtp://0.0.0.0:5004` |

`maek --demo` simulates streams instead.

## Config

`maek` with no arguments reads `~/.config/maek/config.toml` (or
`$XDG_CONFIG_HOME/maek/config.toml`); `-c FILE` reads another file. URLs given
on the command line are monitored in addition to the file's streams, and
`--interval` overrides the file's.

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
```

The file holds camera passwords, so keep it readable only by you
(`chmod 600`).

## Layout

| Crate | Role | May depend on |
|---|---|---|
| `crates/maek-proto` | Sans-I/O parsing: RTSP, SDP, RTP, RTCP, URLs, auth | nothing in the workspace |
| `crates/maek-core` | Stream model, health classification, collectors | `maek-proto` |
| `crates/maek` | The `maek` binary: CLI, TUI, headless output | `maek-core` |

Rules the split exists to enforce:

- `maek-proto` never touches a socket or a clock; arrival times are passed in.
- `maek-core` never touches a terminal, so it can run headless.
- Health is decided in one place, `maek_core::health::classify`.
- A collector reports what it measured or why it could not; it never invents numbers.
- Streams are identified by their credential-free URL (`StreamId`), which is the only form that gets logged or stored.

## Develop

```bash
cargo test --workspace
cargo clippy --workspace --all-targets -- -D warnings
cargo fmt --all --check
cargo run -p maek -- --demo              # TUI with simulated streams
cargo run -p maek -- rtsp://user:pass@camera/stream
cargo run -p maek -- --demo --headless   # same, as plain lines
```
