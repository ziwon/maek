# maek

`top` for RTSP/RTP streams: a terminal monitor that shows which camera and
media streams are healthy, degraded or down, based on packets it actually
measured.

Status: early.

| URL | What maek does |
|---|---|
| `rtsp://[user:password@]host[:port]/path` | Measures the first video track over interleaved TCP (default) or unicast UDP |
| `rtsps://[user:password@]host[:port]/path` | The same over TLS, with RTP interleaved inside it ([RTSP over TLS](#rtsp-over-tls)) |
| `rtp://group:port` | Joins the multicast group and measures the RTP it receives |
| `rtp://local-address:port` | Listens on that local address, e.g. `rtp://0.0.0.0:5004` |

`maek --demo` simulates streams instead. `--capture IFACE` and
`--capture-file FILE` measure them in captured packets, without connecting
([Measuring captured traffic](#measuring-captured-traffic)).

## The TUI

The TUI has four views. Switch between them with `1` to `4`, or with `Tab`
and `Shift-Tab`. The bottom line lists the keys of the current view, each
key in reverse video before its label.

```text
╭─ maek ──────────────────────────────────────────────────────────────────────────────────────── 03:44:18 ─╮
│ 6 streams   ████████████████████████████████████████████████████████████   4 healthy  1 degraded  1 down │
│ 16.5 Mbps   ───────────────────────────────────────────                                       history on │
╰──────────────────────────────────────────────────────────────────────────────────────────────────────────╯
╭─ 1 streams ─ 2 detail ─ 3 events ─ 4 history ──────────────────────────────────────────────── by health ─╮
│    NAME           STATE            FOR       BITRATE    LOSS             JITTER  FPS    TREND            │
│    studio-feed    ✖ down            0s     1119 kbps   10.9% ████████   56.3 ms   12    ████▆▆▅▅▅▅▅▆▆▇▅▆ │
│ ▌  lobby          ▲ degraded        0s     1103 kbps    3.9% ███░░░░░   33.5 ms    9    ███████████▇▇▆▅▅ │
│    loading-dock   ● healthy         4s     7593 kbps    0.2%             4.8 ms   15    ──────────────── │
│    parking-north  ● healthy         4s     3601 kbps    0.0%             3.9 ms   15    ──────────────── │
│    parking-south  ● healthy         4s     2268 kbps    0.2%             2.8 ms   25    ──────────────── │
│    server-room    ● healthy         4s      828 kbps    0.1%             3.5 ms   30    ──────────────── │
╰──────────────────────────────────────────────────────────────────────────────────────────────────────────╯
╭─ lobby ─ rtsp://demo.invalid/lobby ──────────────────────────────────────────────────── degraded for 0s ─╮
│ bitrate 1103 kbps                  loss 3.9%                          jitter 33.5 ms                     │
│ █████████████████████████▇▇▆▅▅     ▁▁▁▁▁▁▁▁▁▁▁▁▁▁▁▁▁▁▁▁▁▁▁▁▁██▇▇▃     ▁▁▁▁▁▁▁▁▁▁▁▁▁▁▁▁▁▁▁▁▁▁▁▁▁▅▅▇█▄     │
╰──────────────────────────────────────────────────────────────────────────────────────────────────────────╯
  q  quit   ↑↓  select   enter  detail   s  sort   a  add   d  remove   p  pause   tab/1-4  view
```

The screen is made of three panels:

- **Summary**, titled `maek`, with the time at the right, which in a replay
  is capture time. Its meter splits one row of cells among the streams in
  proportion to their health: healthy in green, then degraded, unmeasured
  and down in their colours, paused gray and unknown dim. Every health that
  has a stream gets a cell at least, so one stream in trouble among a
  hundred still shows. Beside it are the counts, each a bold number in its
  health's colour. Under the meter are the sum of the bitrates measured now
  and its trend over the last observations, a dim line while it holds steady
  and bars in the accent colour once it moves, then `history on` in green,
  `off`, or `stopped` in red, and with alerts configured, `alerts <n> sent`
  and `· <m> failed` in red.
- **Views**, which holds the current view. Its border names the views after
  their keys, with the active one bold, and at the right the Streams order,
  how far Events is scrolled, or the time History's numbers reach.
- **Selected stream**, in the Streams view only. Its border names the
  stream and its URL, with `<health> for <time>` at the right, and inside are
  small charts of its bitrate, loss and jitter under their latest values,
  with the reason nothing was measured, or `TLS unverified`, at the right.

The Views panel always keeps a row for every stream, or 10 of them. Room
beyond that goes to the Selected stream panel first, then to the Summary
panel. Without room for the Summary panel, a one-line header counts the
streams in each health and gives the total bitrate and the time instead.
Which panels show depends only on the terminal's height and the number of
streams, so nothing a view lists, and no notice, makes a panel come or go.

In the rows, healthy streams recede so that the ones in trouble stand out.
A healthy or unknown row is dim, a degraded, unmeasured or down row is in
its health's colour, and a paused row is gray. The Summary panel does the
opposite, since it shows the whole site at a glance: a healthy site is
green there. The colours are the terminal's own named
colours, and every state keeps its symbol and word, so nothing depends on
colour alone. With `NO_COLOR` set, maek draws no colour, only bold and dim:
a cell of the meter for a stream in trouble shows its state's symbol (`▲`,
`◌`, `✖`) instead of a coloured block, paused cells are `▒` and unknown ones
`░` in either case, and the keys on the bottom line are bold instead of
reversed. A bar `▌` marks the selected row.

| View | What it shows | Keys |
|---|---|---|
| Streams | One row per stream: its name, health, how long it has held it, bitrate, loss, jitter, fps, a bitrate trend, and the URL or the reason nothing was measured. A bar after the loss fills as loss nears `loss_down_pct`, so a full bar means the stream is down by loss, and loss too small to fill a cell draws none. The trend is a flat `─` while the bitrate holds steady, and bars from zero once it moves. The Selected stream panel's loss chart reaches up to `loss_down_pct` and its jitter chart up to `jitter_degraded_ms`, so a healthy stream's charts stay low | `j`/`k` or arrows select a stream, `Enter` opens it in Detail, `s` changes the sort order, `a` adds a stream, `d` removes the selected one, `p` pauses or resumes it |
| Detail | The selected stream's URL, health, and reason, with charts of bitrate, loss, jitter, and fps over its last 120 observations, each with the latest value, min, and max. A gap in a chart is an observation without a measurement. The loss and jitter charts reach up to the same limits as the Selected stream panel's | `j`/`k` show the next or previous stream |
| Events | The last 1000 health changes, newest first, in local time, with the measurement or reason behind each | `j`/`k` scroll |
| History | One row per stream, in the Streams order: its downtime and incidents over the last 24 hours, 7 days and 30 days, as `maek history` counts them, and its last incident in local time | `j`/`k` select a stream |

`s` cycles the Streams order through config order, health (worst first),
name, loss, and bitrate (largest first). The selection stays on the same
stream when the order changes. A terminal too narrow for every column leaves
out the trend first, then the loss bar, fps and jitter, each whole. Names
longer than 24 cells end in `…`, and the Selected stream panel and Detail
show them whole, unless the panel's border is too short, where the name
and URL are cut and the health stays. While Events is scrolled, new changes
leave the rows on screen where they are, and the Views panel's border counts
the newer changes above. Selecting Events again shows the newest change.

History reads the history file when you select it, and every 5 s while it
shows, and the Views panel's border says what time its numbers reach (`as
of 18:49:30`).
A stream added since the last read shows `—` until the next one. With
history off, the view says so.

`Esc` returns to Streams, and quits from there. `q` and `Ctrl-C` always quit.

Trouble that would otherwise go unseen shows in red above the bottom line,
outside the panels, in every view, for as long as it lasts, and the Summary
panel says `history stopped` or counts the failed alerts in red too:

```text
 history stopped: cannot open /proc/maek-cannot-write/history.sqlite3: No such file or directory (os error 2)
 alert to http://127.0.0.1:9665 failed: connection refused (2 failed)
```

The first line stays once history stops. A capture that stops, because its
interface went away or its file is damaged, shows `capture stopped:` and why
in the same way. A receive buffer smaller than maek asks for shows `the
kernel granted …` for as long as maek runs ([Packets this host
drops](#packets-this-host-drops)). An alert line belongs to one webhook. It shows the newest failure and how many alerts to that webhook
failed since maek started, and it goes away once an alert to that webhook is
delivered.

## Changing streams while maek runs

In the Streams view, `a` opens an `add stream:` line. Type a URL, optionally
followed by a space and a display name, and press `Enter`. maek checks the URL
as it does on the command line and shows what is wrong in the line, or starts
monitoring the stream and selects it. The password of `user:password@` shows
as `•` while you type. `Esc` closes the line.

`d` asks `remove <name>? y/n` and removes the selected stream on `y`. Its past
health changes stay in the Events view, under its URL.

`p` pauses the selected stream, and `p` again resumes it. maek stops
collecting a paused stream: it closes the RTSP session, or stops listening on
the `rtp://` address. The row reads `⏸ paused` in gray, `FOR` counts the
pause, the meter and the counts show paused streams, and sorting by health
lists them after healthy ones. A resumed stream is `unknown` until its next
observation.
Each pause and resume shows in the Events view with `operator` as its cause.

These changes last until maek exits. maek never writes the config file.
`--headless` changes streams through the [HTTP API](#the-http-api).

## Watching health changes

The TUI's `FOR` column shows how long each stream has held its current health,
such as `12s`, `3m`, `2h05m`, or `4d03h`. It shows `—` until the first
observation. The Events view lists each change.

`--headless` prints every observation. Add `--events` to print the first
verdict for each stream and each subsequent change. Each line gives the UTC
timestamp, stream name, old and new health, and the measurement or reason
that triggered the change.

```console
$ maek --demo --headless --events
2026-11-28T04:31:57Z lobby unknown -> healthy bitrate=1730kbps loss=0.22% jitter=4.9ms fps=15.3
```

## History

maek records every health change in a file, so it can tell you later how
often a stream was down. The file is `~/.local/state/maek/history.sqlite3`,
or `$XDG_STATE_HOME/maek/history.sqlite3`, in a directory only you can read.
Each run of maek adds a session to it. `maek history` reads it back:

```console
$ maek history
NAME                  24H DOWN  24H INCIDENTS  7D DOWN  7D INCIDENTS  30D DOWN  30D INCIDENTS  LAST INCIDENT
rtp://127.0.0.1:5603        7s              2       7s             2        7s              2  2026-11-28T09:10:29Z
```

- The columns cover the last 24 hours, 7 days and 30 days. DOWN is the time
  a stream was down or unmeasured, when maek got no media from it. Durations
  read like the `FOR` column, and LAST INCIDENT is in UTC.
- An incident is a move into degraded, unmeasured or down from healthy, or a
  stream's first verdict in a session when that verdict is a problem.
- A stream holds a health until its next change, and never past the last
  moment maek was running. Time with maek stopped counts as nothing, so a
  crash or a night with maek off is not downtime. A running maek records that
  it is running every 30 s, and when it exits: `q` in the TUI, or Ctrl-C or
  SIGTERM with `--headless`.
- Paused time is not downtime, and a pause neither ends an incident nor
  starts one.
- `--csv` prints the same columns as comma-separated values, with durations
  in whole seconds. `--db PATH` reads another file. With no file, `maek
  history` says so and exits 0.
- The file names streams by their URL without credentials. `--demo` keeps
  its history in memory, so simulated streams never reach the file.

```toml
history = false                                  # record nothing, like --no-history
history_path = "/var/lib/maek/history.sqlite3"   # record here instead
```

Put both keys above the config's first `[table]`. Without `--db`,
`maek history` reads `history_path` from the default config file. When maek
cannot write the file, it goes on monitoring without history: `--headless`
prints why on stderr, and the TUI shows it in red and prints it again when it
exits. `GET /v1/status` gives the same reason.

The TUI's History view and `GET /v1/history` show the same numbers while
maek runs. Each read also records that maek is running, so the current
health counts until the moment of the read, and a `maek history` run right
after agrees.

## The HTTP API

`--listen ADDR` serves a JSON API on that address, in the TUI and with
`--headless`. Other programs can read each stream's health and the health
changes, and add, remove, pause, and resume streams as the TUI's keys do.
Without `--listen`, or `api_listen` in the config, maek opens no port.

```console
$ maek --headless --listen 127.0.0.1:7070 rtp://239.1.1.1:5004 &
$ curl -s 127.0.0.1:7070/v1/streams
[{"id":"rtp://239.1.1.1:5004","name":"rtp://239.1.1.1:5004","health":"healthy","since":"2026-11-28T05:52:42Z","paused":false,"latest":{"bitrate_kbps":1619.2,"loss_pct":0.0,"jitter_ms":0.098249,"fps":null}}]
$ curl -s -X POST 127.0.0.1:7070/v1/streams/rtp%3A%2F%2F239.1.1.1%3A5004/pause
```

| Request | Answer |
|---|---|
| `GET /v1/streams` | `200`, one object per stream: `id`, `name`, `health`, `since`, `paused`, and `latest`, which is `{bitrate_kbps, loss_pct, jitter_ms, fps}`, or `{reason}`, or `null` when the stream is paused or `unknown` |
| `POST /v1/streams` with `{"url": "…", "name": "…", "transport": "udp", "tls_verify": false}`, all but `url` optional | `201 {"id": "…"}`. `409` when the stream is already monitored, `422` when the command line would refuse the URL, or the config its settings, such as a transport on `rtp://`, `400` when the body is not that object |
| `DELETE /v1/streams/{id}` | `204`, or `404` |
| `POST /v1/streams/{id}/pause` or `…/resume` | `200` with the stream. `404` for an unknown stream, `409` when it is already paused, or not paused |
| `GET /v1/events?limit=N` | `200`, the `N` newest health changes, newest first (100 by default, at most 1000): `stream`, `name`, `from`, `to`, `at`, `cause` |
| `GET /v1/history` | `200`, one object per stream in the history, as `maek history` lists them: `id`, `name`, `windows`, and `last_incident`. `windows` has `24h`, `7d` and `30d`, each `{down_secs, unmeasured_secs, degraded_secs, paused_secs, incidents}` in whole seconds. `404` when history is off, `503` with the reason when it stopped |
| `GET /v1/status` | `200`, `{"history": {"enabled", "error"}, "alerts": {"webhooks": [{"host", "sent", "failed", "last_error"}]}, "receive_buffer": {"asked", "granted", "warning"}}` |

`{id}` is the stream's `id`, percent-encoded: `rtp://239.1.1.1:5004` is
`rtp%3A%2F%2F239.1.1.1%3A5004`. `since`, `at` and `last_incident` are UTC
RFC 3339, as in `--events`, and `cause` is `operator` for a pause or resume.
An error answer is `{"error": "…"}`. A path the API does not have is `404`,
and a method a path does not take is `405`.

`GET /v1/status` watches a service-mode maek for the trouble the TUI shows
in red. `history.enabled` is false only with `--no-history` or
`history = false`, and `error` says why history stopped. Each webhook, in
config order, is named by its scheme, host and port. `sent` and `failed`
count its alerts since maek started, and `last_error` is the newest
failure's reason until a later alert to it is delivered. `receive_buffer`
is `null` until a stream that listens on UDP starts. Then `asked` and
`granted` are its receive buffer in bytes, and `warning` is the line
`--headless` prints, or `null` when the kernel granted all of it
([Packets this host drops](#packets-this-host-drops)):

```json
{"history":{"enabled":true,"error":null},"alerts":{"webhooks":[{"host":"http://127.0.0.1:9665","sent":1,"failed":2,"last_error":null}]},"receive_buffer":{"asked":4194304,"granted":212992,"warning":"the kernel granted 208 KB of the 4096 KB receive buffer maek asks for, so bursts may be dropped here; raise net.core.rmem_max to 4194304"}}
```

No answer contains a password. Streams are named by their URL without
credentials, and the API never repeats the URL of a `POST`. Changes last
until maek exits, as in the TUI. With `--headless --events`, each pause and
resume prints as a health change.

A loopback address needs no token. Any other address needs `api_token` in
the config, or maek refuses to start. Once `api_token` is set, on any
address, a request without `Authorization: Bearer <token>` gets `401`.

```toml
api_listen = "0.0.0.0:7070"   # --listen overrides it
api_token = "a-long-random-string"
```

Put both keys above the config's first `[table]`, as TOML requires of
top-level keys.

## Alerts

maek can tell a webhook when a stream goes wrong, and again when it is
healthy. Add `[alerts]` to the config with at least one webhook:

```toml
[alerts]                            # all optional; these are the defaults
notify = ["unmeasured", "down"]     # any of degraded, unmeasured, down
recovery = true                     # say when the stream is healthy again
cooldown_secs = 300

[[alerts.webhooks]]
url = "https://hooks.slack.com/services/…"
format = "slack"                    # or "json", the default
```

- A stream alerts when it enters a `notify` state, its first verdict at
  startup included. A first `healthy` is silent.
- After a problem alert, the same stream alerts again within
  `cooldown_secs` only for a worse state (degraded, then unmeasured, then
  down). A stream that recovers and fails again within the cooldown sends
  that problem when the cooldown ends, if it is still failing, so a
  flapping stream sends one problem and one recovery per cooldown.
- A recovery alert follows only a problem alert, and is never delayed.
- Pausing a stream sends nothing and ends its alerts: it sends no
  recovery, and after a resume its next problem alerts as a new one.
- `--demo` sends no alerts, since its streams are not real.

A `json` webhook receives one object per alert. `kind` is `problem` or
`recovery`, and `detail` is the measurement or reason, as in `--events`:

```json
{"stream":"rtsp://10.0.0.5/live","name":"lobby","kind":"problem","from":"healthy","to":"down","at":"2026-11-28T04:05:06Z","detail":"connection failed"}
```

A `slack` webhook receives `{"text": "🔴 lobby is down (connection failed)
since 04:05:06 UTC"}`, and later `{"text": "🟢 lobby recovered after 3m"}`.

maek POSTs each alert with a 5 s timeout, and tries twice more, 1 s and 2 s
later. Each webhook has its own queue, so a dead one delays no other. Only a 2xx answer counts, and it follows no redirect. With
`--headless`, an alert that still fails prints one line on stderr, such as
`alert to https://hooks.slack.com failed after 3 attempts: it answered 404`.
The TUI shows the newest failure in red until an alert to that webhook is
delivered ([The TUI](#the-tui)), and `GET /v1/status` counts each webhook's
deliveries and failures. When maek stops, it still sends the
alerts it has queued. It starts no attempt more than 5 s after stopping, so
a dead webhook holds it up for at most 10 s, and each alert it could not
deliver prints on stderr.

A webhook URL must be `https://`, or `http://` to a loopback address such
as `127.0.0.1`. Slack and similar services keep the secret in the path, so
maek never prints more of a webhook URL than its scheme, host and port.
Alerts name streams by their URL without credentials.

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
transport = "udp"           # rtsp:// only: "tcp" or "udp"
```

The file holds camera passwords and webhook URLs, so keep it readable only
by you (`chmod 600`).

## RTSP over TCP or UDP

By default maek asks an RTSP camera to send RTP over the RTSP connection
(TCP). TCP resends what the network loses, so the loss column shows only
the gaps the camera made itself. Over UDP, the loss column also shows what
the network lost on the way, which is what a viewer sees.

- `transport = "udp"` or `"tcp"` in a `[[streams]]` entry sets one stream.
- `--rtsp-transport udp` sets every `rtsp://` stream that does not name its
  own: URLs on the command line, config streams without `transport`, and
  streams you add while maek runs.
- `"transport": "udp"` in a `POST /v1/streams` body sets that one stream.

Over UDP, maek takes RTP only from the camera's address. A camera that
refuses UDP reads `unmeasured setup refused`, and maek does not fall back
to TCP. The camera must be able to send UDP to maek's address, so UDP does
not work through NAT, or through a firewall that blocks it. An `rtp://`
stream that names a transport is an error.

## Packets this host drops

The kernel holds what arrives for an `rtp://` stream, or for an RTSP stream
over UDP, in a receive buffer until maek reads it, and drops what does not
fit. A camera's burst can overflow it, and so can maek falling behind. The
network delivered those packets, so their gap is not the stream's loss.

On Linux the kernel counts the packets it drops at each socket, and maek
reads that count with the packets. An interval in which the kernel dropped
packets at a stream's socket reads `unmeasured receiver dropped packets`,
with no numbers, and the next interval measures only its own packets.
Like any unmeasured interval, history counts it, and it alerts with the
default `notify`. Other systems keep no such count, so there maek counts
those packets as the stream's loss.

maek asks for a 4 MiB receive buffer for each such socket. When the first
stream that listens on UDP starts, maek checks what the kernel granted. If
it is less, `--headless` prints one line on stderr, the TUI shows it in red
above the help line, and `GET /v1/status` gives it under `receive_buffer`:

```console
$ maek --headless rtp://239.1.1.1:5004
warning: the kernel granted 208 KB of the 4096 KB receive buffer maek asks for, so bursts may be dropped here; raise net.core.rmem_max to 4194304
```

A stock Linux grants 212992 bytes, and an I-frame of 300 packets overflows
that. To raise the limit now, and after a reboot:

```console
$ sudo sysctl -w net.core.rmem_max=4194304
$ echo 'net.core.rmem_max = 4194304' | sudo tee /etc/sysctl.d/90-maek.conf
```

RTSP over TCP, `--demo` and a capture bind no such socket, and never warn.

## RTSP over TLS

An `rtsps://` stream runs the same session as `rtsp://` inside TLS, on port
322 unless the URL names another, with RTP interleaved on the TLS
connection. UDP would need SRTP, which maek does not speak, so
`transport = "udp"` on an `rtsps://` stream is an error, and
`--rtsp-transport udp` leaves it on TCP.

maek checks the server's certificate against the certificates the operating
system trusts and against the host in the URL, so a private CA works once it
is installed in the OS. When `SSL_CERT_FILE` or `SSL_CERT_DIR` is set, maek
trusts those certificates instead. A certificate maek does not trust reads
`down certificate not trusted`, and a server that does not speak TLS reads
`down TLS handshake failed`, after 5 s if it never answers. maek never falls
back to plain RTSP.

Most cameras ship a self-signed certificate. To accept any certificate a
stream's server presents, use one of these:

- `tls_verify = false` in its `[[streams]]` entry.
- `--tls-insecure` for URLs on the command line and streams you add while
  maek runs. Config streams keep verifying unless they set `tls_verify`.
- `"tls_verify": false` in a `POST /v1/streams` body.

```toml
[[streams]]
name = "gate"
url = "rtsps://admin:secret@10.0.0.7/live"
tls_verify = false          # rtsps:// only
```

Such a stream shows `TLS unverified` in the TUI's INFO column and on its
Detail line, and `--headless` warns about each one when it starts:

```console
$ maek --headless --tls-insecure rtsps://127.0.0.1:16511/live
warning: rtsps://127.0.0.1:16511/live: TLS unverified; maek accepts any certificate this server presents
rtsps://127.0.0.1:16511/live healthy bitrate=1619kbps loss=0.00% jitter=0.1ms fps=26.0
```

`tls_verify` on a stream that is not `rtsps://` is an error.

## Finding streams to monitor

`maek sense` reads captured network traffic and prints a config listing the
streams in it, ready for `-c`. It is only in builds made with
`--features capture`, which need libpcap (`libpcap-dev` on Debian and
Ubuntu). Other builds say so and exit 1.

```console
$ cargo build --release -p maek --features capture
$ tcpdump -i eth0 -w lobby.pcap        # or any pcap or pcapng file
$ maek sense --read lobby.pcap > streams.toml
$ maek -c streams.toml
```

`--read FILE` reads the whole file, and `--interface IFACE` captures for
30 s. `--seconds N` changes either. Capturing on an interface needs root, or
`CAP_NET_RAW` and `CAP_NET_ADMIN` on the binary. To see traffic between
cameras and recorders, capture on a switch's mirror port.

```toml
# maek sense: read 2496 packets, 3.0 s of traffic, from lobby.pcap

# from 10.0.0.20:554 to 10.0.0.9, auth required, RTP over TCP, 1 track, ~1619 kbps
[[streams]]
url = "rtsp://10.0.0.20/live"

# from 10.0.0.31:40000 to group 239.1.1.1, joined by 10.0.0.9, ~1619 kbps, 200 packets/s
[[streams]]
url = "rtp://239.1.1.1:5004"

# unicast RTP from 10.0.0.7:40000 to 10.0.0.9:5004, ~138 kbps, 100 packets/s; only 10.0.0.9 can listen to it
```

- An RTSP session is found by the requests a client sends, on any port, not
  by port number. Each URL a client requested gets one `[[streams]]`. Its
  comment gives the server and clients, `auth required` when the server
  answered 401, how SETUP carried RTP, the tracks in the SDP, and the
  bitrate. URLs never include credentials, so add `user:password@` where
  auth is required.
- A UDP flow is RTP when every packet but its RTCP parses as RTP version 2
  with one SSRC, there are at least 20, and their sequence numbers mostly
  advance by one.
- RTP sent to a multicast group gets one `[[streams]]` per group and port,
  with the hosts whose IGMPv2 or IGMPv3 reports joined it. A group joined
  with no RTP seen is a comment.
- RTP to a unicast address that no RTSP session set up is a comment, because
  only the host it goes to can listen to it.

Nothing found prints `# no streams found in <file or interface>` and exits 0.

## Measuring captured traffic

Each stream maek measures over the network costs its camera one more
session, and many cameras allow only two or three. On a switch's mirror
port, or on the recorder itself, the streams are already on the wire, and
maek can measure the packets it captures instead. That adds no load, and it
measures the stream the recorder actually receives, with its real loss. Like
`maek sense`, it needs a build with `--features capture`. Other builds say
so and exit 1.

```console
$ maek -c streams.toml --capture eth0            # as root, or with CAP_NET_RAW and CAP_NET_ADMIN
$ maek --headless -c streams.toml --capture-file lobby.pcap
lobby degraded bitrate=1538kbps loss=5.00% jitter=0.0ms fps=25.0
```

maek opens no session and listens on no port. It matches packets to
streams as follows:

- An `rtp://` stream is the UDP sent to its address and port.
- An `rtsp://` stream is the session whose requests name its URL, or its
  path on its server's address and port. A host name is resolved once, when
  the stream is added. maek measures the track it would measure itself, the
  first video track of the DESCRIBE reply, interleaved on the connection or
  in the UDP ports its SETUP reply named. The SDP gives the clock rate, and
  fps for video.
- A session that began before the capture is picked up at its next request
  that names the URL, such as a keepalive, and measured from the next whole
  interval. Until then it reads `unmeasured not seen on the wire`, as does
  RTP over UDP whose SETUP the capture missed. Without the DESCRIBE reply,
  maek measures the first interleaved channel that carries RTP, and reports
  no fps.
- An `rtsps://` stream reads `unmeasured encrypted`. A capture cannot see
  inside TLS.
- When libpcap drops packets, maek cannot tell that loss from the network's,
  so that interval reads `unmeasured capture dropped packets`.
- `transport` and `tls_verify` do not apply. Adding, removing and pausing
  streams in the TUI or through the API change what maek matches.

Each interval of capture time, starting at a whole multiple of the
interval, gives one observation per stream. The interval the capture began
in gives none, since the capture saw only part of it.

With no stream URLs, and no streams in `-c` or the default config, maek
monitors what it finds: each RTSP session and multicast RTP flow `maek
sense` would list, from the interval after it appears. A stream that stops
stays, and reads `unmeasured no packets`, so it can alert.

`--capture-file` replays a pcap or pcapng file as fast as it reads. Time is
the capture's, so `FOR`, the Events and History views, `--events` and the
API all give the time the packets were captured. As with `--demo`, history
stays in memory and alerts are off. `--headless` exits 0 at the end of the
file, and the TUI keeps the last state on screen until you quit.

## Layout

| Crate | Role | May depend on |
|---|---|---|
| `crates/maek-proto` | Sans-I/O parsing: RTSP, SDP, RTP, RTCP, URLs, auth | nothing in the workspace |
| `crates/maek-core` | Stream model, health classification, alert rules, collectors | `maek-proto` |
| `crates/maek-capture` | Finding RTSP sessions, RTP flows and multicast groups in captured frames, measuring the streams in them, and reading frames through libpcap with its `pcap` feature | `maek-proto`, `maek-core` |
| `crates/maek-history` | Health changes kept in SQLite, and the time each stream spent in each state | `maek-core` |
| `crates/maek` | The `maek` binary: CLI, TUI, headless output, webhook delivery | `maek-core`, `maek-history`, and `maek-capture` with the `capture` feature |

Rules the split exists to enforce:

- `maek-proto` never touches a socket or a clock; arrival times are passed in.
- `maek-capture`'s `Discovery` and `Tap` never touch a socket, file or clock; each frame comes with its capture time. Only its reader touches libpcap.
- A front end takes its time from its source, so a replay runs in capture time throughout.
- A default build never links libpcap; only `--features capture` does.
- `maek-core` never touches a terminal, so it can run headless.
- Health is decided in one place, `maek_core::health::classify`.
- The monitor uses the observation times its caller supplies.
- `maek-history` takes every time from its caller; it never reads a clock.
- A collector reports what it measured or why it could not; it never invents numbers.
- Streams are identified by their credential-free URL (`StreamId`), which is the only form that gets logged or stored.

## Develop

```bash
cargo test --workspace
cargo test --workspace --features maek/capture   # also tests the libpcap reader
cargo clippy --workspace --all-targets -- -D warnings
cargo clippy --workspace --all-targets --features maek/capture -- -D warnings
cargo fmt --all --check
cargo run -p maek -- --demo              # TUI with simulated streams
cargo run -p maek -- rtsp://user:pass@camera/stream
cargo run -p maek -- --demo --headless   # same, as plain lines
```

## License

Licensed under the [Apache License, Version 2.0](LICENSE).
