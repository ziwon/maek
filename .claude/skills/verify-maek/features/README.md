# maek verification map

This directory is the maintained source for verifying what maek users see. Read this index before driving maek, then use the matching feature file as the recipe. `maekctl` means `.claude/skills/verify-maek/scripts/maekctl`, run from the repo root.

## Baseline preconditions

- `maekctl new` has created a run, and `maekctl build` has finished.
- `maekctl doctor` exits 0 and reports `binary: fresh`.
- No fixture or TUI from an earlier recipe is still running, unless the recipe says to reuse it (`maekctl doctor` lists them).
- maek runs only through `maekctl cli` or `maekctl tui start`, never directly, so it never reads the user's real config.

## Driving conventions

- Treat every command as literal. Replace only `$P` (a port from `maekctl port`) and `$C` (from `maekctl fixture port NAME`), and get both in the same shell line that uses them.
- Use a new LABEL for each `cli` run or capture, and a new NAME for each fixture. Reusing one overwrites its evidence.
- Live collectors emit one line per stream per interval. Pass `--interval 0.5` or less, and `--lines` or `--secs`, so runs stay short.
- Judge the second and later lines of a live stream. The first window can open before the first packet arrives.
- A collector that fails retries after 2 s, then 4, 8, up to 30 s, so a failing stream prints its reason once per retry, not once per interval. Use `--secs 4` or more, and `sort -s -u -k1,1 FILE` to get one line per stream.

## Proof and skip reporting

- CLI proof is `LABEL.cmd`, `LABEL.stdout`, `LABEL.stderr` and `LABEL.exit`, with the expected lines quoted in your report.
- TUI proof is a capture before and after the keystroke (`.txt`, plus `.ansi` when the claim is about styling or selection), and `LABEL.status`.
- rtsp:// proof includes the camera's `fixture-NAME.requests.jsonl`. rtp:// proof includes `fixture-NAME.cmd`, so a reader can check the expected numbers.
- Every proof that uses credentials includes the check that none appear in `.stdout` or `.txt`.
- Name the feature file and sub-feature ID with each artifact.
- An entry point you could not reach is reported with the command you tried and the precondition that was missing. It is never reported as verified through a different path.

## Feature entry contract

Each feature file starts with an H1 title and one paragraph describing the behavior the user sees. Then come exactly four H2 sections, in this order:

1. `Sub-features`: short IDs, one line each.
2. `How to get to it (user POV)`: every entry point a user has.
3. `Driving it with maekctl`: starts with `Preconditions:`, then labeled bullets that pair a user action with an exact command and the observable result.
4. `Gotchas`: traps that waste or invalidate a run.

## Features

- [Demo mode](./demo.md) covers simulated streams in the TUI and headless, the built-in set, determinism, incidents, and `--events` output.
- [TUI](./tui.md): the panels the room gives, the Summary panel's health meter, total bitrate and history and alert words, the header that stands in for it, the tabs in the Views panel's border, healthy rows dim and problem rows in colour, the Streams table with its loss bar, column groups and narrow-terminal drops, the Selected stream panel, the help line's chips, sort orders, the selection bar, the Detail charts, the Events log, the History view, the red notices for stopped history and failed alerts, adding, removing and pausing streams, view and quit keys, `NO_COLOR`, and hidden credentials.
- [RTP listener](./rtp-listen.md): `rtp://` unicast and multicast reception, loss classification, silence, listen failures, packets the kernel drops at maek's socket, and the receive buffer warning.
- [RTSP session](./rtsp-session.md): `rtsp://` measurement over TCP or UDP, the `transport` setting and `--rtsp-transport`, Digest auth, UDP ports across a pause, `rtsps://` over TLS with its certificate checks, `tls_verify` and `--tls-insecure`, mediamtx over both transports and over TLS, packets the kernel drops at maek's RTP port, and every failure reason.
- [Config and startup](./config.md): config file, default path, thresholds, interval, merging, and startup errors.
- [Alerts](./alerts.md): `[alerts]` and `[[alerts.webhooks]]`, problem and recovery alerts in the `json` and `slack` formats, the cooldown and held problems, alerts from API and TUI pauses, resumes and adds, delivery failures on stderr, in the TUI and in `GET /v1/status`, `--demo` sending nothing, config errors, and hidden credentials and webhook paths.
- [HTTP API](./api.md): `--listen` and `api_listen`, listing, adding, removing, pausing and resuming streams with `curl`, the events list, `GET /v1/history` and `GET /v1/status`, error statuses, the TUI and `--headless --events` showing API changes, `api_token`, and hidden credentials.
- [Sense streams in captured traffic](./sense.md): `maek sense --read` on a generated capture, the config it prints and its round trip through `maek -c`, nothing found, `--seconds`, pcapng, the `--interface` permission error, argument errors, and the default build without libpcap.
- [Measure streams from captured traffic](./capture.md): `--capture-file` replaying a generated capture with loss, RTSP over TCP and UDP, multicast, a session joined late, a stream that stops, `rtsps://` and two paths on one server, `--events` at capture time, the round trip from `maek sense`, discovery with no config, the TUI's Events and History views at capture time, pcapng, errors, the `--capture` permission error, the default build, and a live-interface recipe not run here.
- [History](./history.md): the history file each run appends to, `maek history` and `--csv`, sessions and the time between them, incidents, pauses, changes made through the API and the TUI, `--no-history`, `history = false`, `--demo`, an unopenable `history_path`, reads while maek runs, and the file holding no credential.
- [Load](./load.md): many `rtp://` or `rtsp://` streams at once, with maek's own loss, CPU and bitrate accuracy, a stock Linux's socket buffer under frame bursts, what reading the drop count costs, and the measured results.
