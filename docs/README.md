<p align="center"><img src="assets/logo.svg" alt="maek logo" width="72"></p>

# maek documentation

maek is a terminal monitor for RTSP and RTP streams. The [README](../README.md) shows how to install it and try it. These pages are the reference.

## Using maek

- [The TUI](tui.md): the panels, views and keys, the red notices, and how to add, remove and pause streams while maek runs.
- [Headless output](headless.md): the line maek prints for each observation, `--events`, and what goes to stderr.
- [Configuration](configuration.md): the config file and every key, the health thresholds, every command-line flag, and the errors maek gives at startup.
- [Streams](streams.md): the URLs maek takes, RTSP over TCP, UDP and TLS, how maek decides health, and what each reason means.

## Keeping track

- [History](history.md): where maek records health changes, and what `maek history` counts as downtime and incidents.
- [Alerts](alerts.md): when a stream alerts a webhook, the `json` and `slack` formats, and how delivery fails.
- [HTTP API](api.md): every request and its answer, and the token an address other than loopback needs.

## Capture and performance

- [Captured traffic](capture.md): how to find streams with `maek sense`, and how to measure them from a mirror port or a pcap file without a camera session.
- [Performance](performance.md): the packets this host drops, the receive buffer warning, and what the load test measured and did not.

## Working on maek

- [Development](development.md): the crates and their rules, the build and test commands, and how to regenerate the screenshots.
