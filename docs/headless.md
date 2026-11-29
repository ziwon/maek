# Headless output

`--headless` runs maek without the TUI. It prints to stdout and reports trouble on stderr, so you can pipe it, log it, or run it as a service.

## Observation lines

maek prints one line per stream per observation, as `<name> <health> <detail>`:

```console
$ maek --demo --headless
lobby healthy bitrate=1730kbps loss=0.22% jitter=4.9ms fps=15.3
parking-north healthy bitrate=3277kbps loss=0.07% jitter=1.2ms fps=15.3
```

- `<health>` is one of `healthy`, `degraded`, `unmeasured` and `down`. [Health](streams.md#health) says what each means.
- `<detail>` is `bitrate=…kbps loss=…% jitter=…ms`, with ` fps=…` when maek knows the frame rate, for a measurement. Otherwise it is the reason nothing was measured, such as `no packets` or `connection failed`. [Reasons](streams.md#reasons) lists every one.
- A collector that fails retries after a delay, so a failing stream prints its reason once per retry, not once per interval.

## Health changes only

Add `--events` to print the first verdict for each stream and each later change. Each line gives the UTC timestamp, the stream name, the old and the new health, and the measurement or reason that triggered the change:

```console
$ maek --demo --headless --events
2026-11-28T04:31:57Z lobby unknown -> healthy bitrate=1730kbps loss=0.22% jitter=4.9ms fps=15.3
```

With a shorter interval, the demo's first incident follows within seconds:

```console
$ maek --demo --headless --events --interval 0.2
2026-11-29T01:29:19Z studio-feed unknown -> healthy bitrate=1653kbps loss=0.08% jitter=2.4ms fps=15.5
2026-11-29T01:29:26Z studio-feed healthy -> degraded bitrate=1211kbps loss=3.90% jitter=78.1ms fps=11.2
2026-11-29T01:29:26Z studio-feed degraded -> down bitrate=1038kbps loss=10.57% jitter=33.8ms fps=9.5
```

A stream paused or resumed through the [HTTP API](api.md) prints as a health change too, with `operator` as its cause, such as `healthy -> paused operator`.

## Messages on stderr

maek writes these lines to stderr, and the TUI shows the same trouble in red:

| Line | When |
|---|---|
| `warning: <url>: TLS unverified; maek accepts any certificate this server presents` | At startup, once for each `rtsps://` stream that does not verify its server. See [RTSP over TLS](streams.md#rtsp-over-tls) |
| `warning: the kernel granted …` | Once, when the first stream that listens on UDP starts and the kernel grants less receive buffer than maek asks for. See [Packets this host drops](performance.md#packets-this-host-drops) |
| `history stopped: <reason>` | Once, when maek cannot write the [history file](history.md#when-maek-cannot-write-the-file). maek goes on monitoring without history |
| `alert to <scheme://host[:port]> failed after 3 attempts: <reason>` | For each alert that still fails. See [Delivery](alerts.md#delivery) |
| `alert to <scheme://host[:port]> not sent: <reason>`, or `… failed after <n> of 3 attempts, then maek stopped: <reason>` | When maek stops, for each queued alert it could not deliver |
| `Error: …` | When maek cannot start, with exit status 1. See [Errors at startup](configuration.md#errors-at-startup) |

## Stopping

`Ctrl-C` or `SIGTERM` stops maek. It records the end of its session in the history file and sends the alerts it has queued before it exits. With `--capture-file`, maek exits 0 at the end of the file.
