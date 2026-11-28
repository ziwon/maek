---
name: verify-maek
description: Drive the real maek binary (the RTSP/RTP stream monitor's TUI and --headless CLI) the way a user does, and capture proof. It builds with the right toolchain, isolates the user's camera config, starts fake RTSP cameras and RTP senders, runs the TUI in a private tmux server, and records evidence. Use when verifying any change to maek's CLI, TUI, config file, health classification, the rtsp://, rtsps:// and rtp:// collectors, `maek sense`, or measuring captured traffic with `--capture-file` and `--capture`, or when asked to run, demo, or screenshot maek.
---

# Verify maek

maek is a terminal `top` for RTSP/RTP streams. Users touch it through one binary, `target/debug/maek`, in two forms:

- **TUI** (default): a full-screen table rendered with ratatui. Primary surface.
- **Headless** (`--headless`): one plain line per observation, `<name> <health> <detail>`.

Its inputs are URLs (`rtsp://`, `rtp://`), a TOML config file, and `--demo` (simulated streams, no network). The library crates (`maek-proto`, `maek-core`, `maek-capture`) have no user surface. `cargo test --workspace` covers them, not this skill.

Every command below runs from the repo root through `.claude/skills/verify-maek/scripts/maekctl`, called `maekctl` here and in `features/`. Shell state may not persist between tool calls, so write the full path each time, or put `M=.claude/skills/verify-maek/scripts/maekctl;` at the start of each command line.

## Launch

1. `maekctl new` creates `target/verify/<run-id>/` with `scratch/` and `evidence/`, and makes it the current run. A second run in the same checkout at the same time must set `MAEK_RUN=<run-id>` on every command.
2. `maekctl build` runs `cargo build -p maek` with a cargo of version 1.89 or later, the workspace's `rust-version`. It prefers `~/.cargo/bin/cargo`, because `/usr/bin/cargo` is 1.75. It prints the version, the features built, and the binary's sha256. A no-op rebuild takes under a second. `maekctl build --features capture` builds `maek sense`, `--capture` and `--capture-file`, which link libpcap. Both builds write the same binary, so the last one wins (`features/sense.md`).
3. Start maek in one of two ways, both isolated (`HOME` and the `XDG_CONFIG_HOME`, `XDG_STATE_HOME`, `XDG_DATA_HOME` and `XDG_CACHE_HOME` dirs point into `scratch/`):
   - Headless or one-shot: `maekctl cli LABEL [--lines N] [--secs S] -- <maek args>`. It returns when maek has printed N lines or after S seconds (default 15). Ready means the first line arrived. Teardown is automatic.
   - TUI: `maekctl tui start -- <maek args>`, then `maekctl tui wait '<n> streams'`. `<n> streams`, in the Summary panel or the one-line header that stands in for it, means the TUI is drawing. Teardown: `maekctl tui keys q`, then `maekctl tui stop`.

maek's only data file is its history, `scratch/state/maek/history.sqlite3` under isolation (`features/history.md`). There is no server unless maek runs with `--listen`, which serves the HTTP API (`features/api.md`). Inputs come from fixtures: `maekctl fixture rtp NAME -- --port P [...]` starts an RTP sender, `maekctl fixture camera NAME -- --mode MODE` starts a fake RTSP camera on a free port, which `maekctl fixture port NAME` prints, and `maekctl fixture webhook NAME` starts a webhook receiver the same way. Get free ports from `maekctl port`. Cameras and senders stand in for real devices at the network boundary, which is the only place maek meets the outside world. For a real RTSP server, `features/rtsp-session.md` runs mediamtx in docker, fed by ffmpeg.

Never run `target/debug/maek` directly. With no arguments it reads `~/.config/maek/config.toml`, which holds the user's real camera passwords and makes maek connect to real cameras.

## Doctor

`maekctl doctor` is read-only. It reports the cargo it would use, tmux and python3, whether the binary exists and is newer than every source file (`FAIL stale` means run `maekctl build`), the current run, the config path maek would read under isolation, the TUI state, and each fixture with its pid and arguments. It exits non-zero on a hard failure. Run it first, and again whenever output looks wrong: a stale binary or a fixture that died explains most surprises.

## Drive

- **Headless:** `maekctl cli demo --lines 12 -- --demo --headless --interval 0.2`. Each line is `<name> <health> <detail>`. `<health>` is one of `unknown healthy degraded unmeasured down`. `<detail>` is `bitrate=…kbps loss=…% jitter=…ms[ fps=…]` for a measurement, or the reason text (`no packets`, `credentials required`, `connection failed`, `server answered 404`, …).
- **One-shot errors:** the same `cli` command. Startup errors print `Error: …` on stderr with exit 1.
- **TUI:** `maekctl tui start [--size WxH] -- <args>`, `maekctl tui wait REGEX [SECS]`, `maekctl tui keys j|k|Down|Up|q|Escape|C-c`, `maekctl tui capture LABEL`, `maekctl tui selected LABEL`, `maekctl tui status`. Captures include the pane's scrollback, so an `Error:` that maek printed before exiting at startup shows up. Stable handles are the stream count and the counts in words beside it (`<n> streams`, then `<k> healthy`, `<k> degraded`, `<k> unmeasured`, `<k> down`, `<k> paused`, `<k> unknown`, two spaces apart in the Summary panel and ` · ` apart in the header, so match them with `[ ·]+`), the Views panel's top border `╭─ 1 streams ─ 2 detail ─ 3 events ─ 4 history`, whose note ends it (`by health ─╮`), the column titles `NAME  STATE  FOR  BITRATE  LOSS  JITTER  FPS  TREND  INFO`, a row as `<name> +<symbol> <health>` (name first), and the help line `  q  quit   ↑↓  select`. The selected row's bar `▌` sits a space inside the Views panel's border (`│ ▌`), which the plain `.txt` capture shows. `maekctl tui selected LABEL` prints its line number and text. Colour and dim show only in the `.ansi` capture.
- **Config:** `maekctl config NAME <<'EOF' … EOF` writes `scratch/NAME.toml` with mode 600 and prints its absolute path for `-c`. `maekctl config default` writes the file maek reads when given no arguments.
- **History:** `maekctl db LABEL [PATH]` copies the history file to `evidence/LABEL.sqlite3` and prints its sessions, streams and transitions to `evidence/LABEL.rows.txt`. With no file, it says so and lists the state dir.
- **Captures:** `maekctl pcap NAME [--noise-only|--measure]` writes `scripts/make_pcap.py`'s synthetic capture to `scratch/NAME.pcap`, copies it to `evidence/NAME.pcap`, and prints its absolute path for `maek sense --read`. `--measure` writes the streams `maek --capture-file` measures (`features/capture.md`).

`features/README.md` indexes the feature map. Each feature file holds the exact recipes and expected output.

## Evidence

Everything lands in `target/verify/<run-id>/evidence/`:

- `LABEL.cmd`, `LABEL.stdout`, `LABEL.stderr`, `LABEL.exit` for each `cli` run. Exit `0` means `--lines` was reached, `124` means `--secs` stopped a still-running maek (normal for live monitoring), and `1` means maek failed.
- `LABEL.txt`, `LABEL.ansi`, `LABEL.status` for each TUI capture, plus `tui.cmd`.
- `fixture-NAME.cmd` and `fixture-NAME.log` for each fixture. A camera also writes `fixture-NAME.requests.jsonl`, one line per RTSP request maek sent: method, URI, transport, whether its Digest auth verified, and the status the camera answered. The raw `Authorization` header is never logged.
- `config-NAME.toml`, a copy of each config written, `NAME.pcap`, a copy of each capture, and `LABEL.sqlite3` and `LABEL.rows.txt` from `maekctl db`.

Proof standards:

- Drive the user path: real CLI flags, real URLs, keystrokes into the real TUI. Never call internal functions or pass flags that a user would not.
- Capture the action and the result: the `.cmd` file next to `.stdout` or the capture, and a TUI capture before and after each keystroke you are proving.
- Check the side effect as well as the screen. For rtsp://, the camera's `requests.jsonl` shows what maek actually sent: DESCRIBE, then SETUP of the video track with `interleaved=0-1` (or `client_port=<even>-<odd>` over UDP), then PLAY, with `digest-ok` on a locked camera. For rtp://, compare the numbers with the sender's arguments (bitrate = rate × (12 + payload) × 8 / 1000 kbps, loss = 100/N % for `--drop-every N`).
- Credentials must never appear in output: `grep -E 'secret|hunter2' evidence/*.stdout evidence/*.txt` finds nothing. `.cmd` and `config-*.toml` files hold them on purpose. Use only the fixture credentials (`admin:secret`, and `hunter2` as the wrong password), never real ones.
- `--demo` is the simulator, not a network test. It never proves a collector. Use a fixture for that.

## Cleanup

`maekctl cleanup` kills this run's private tmux server (socket `maek-verify-<run-id>`) and every fixture whose pid file it owns, after checking that the pid is still the fixture script. It deletes `scratch/` and keeps `evidence/`, then lists the evidence files. It never kills by process name. `maekctl fixture stop NAME` stops one fixture early. Run cleanup after every run, failed or not. `cargo clean` deletes `target/` and with it all evidence, so copy anything you need to keep first.

## Helpers

All of them live in `scripts/`. All are executable, and `maekctl` is the only entry point you need.

- `scripts/maekctl` (bash): the commands above. `maekctl --help` lists them.
- `scripts/rtp_send.py` (stdlib Python, started through `maekctl fixture rtp NAME -- …`): `--port P` (required), `--host` (unicast or multicast group, default 127.0.0.1), `--rate` packets/s (200), `--payload` bytes (1000), `--drop-every N`, `--duration S` (0 = until stopped), `--pt`, `--ssrc`.
- `scripts/fake_camera.py` (stdlib Python, started through `maekctl fixture camera NAME -- …`): `--mode open|auth|reject|not-found|not-rtsp|no-media|setup-refused|silent`, `--transport tcp|udp` (tcp; with udp it sends RTP to the client_port pair and answers a TCP SETUP with 461, and with tcp the reverse), `--rate` (200), `--payload` (1000), `--frame-every` (8, so fps = rate / 8 = 25), `--drop-every N`, `--session-timeout`, `--tls` (RTSP over TLS with the run's self-signed certificate for `127.0.0.1` and `localhost`, which `maekctl cert` makes with `openssl` and whose paths it prints). In `auth` mode the account is `admin` / `secret`. The camera's SDP lists audio before video, and it serves `rtsp://127.0.0.1:<port>/<any path>`, or `rtsps://` with `--tls`.
- `scripts/webhook_sink.py` (stdlib Python, started through `maekctl fixture webhook NAME -- …`): an HTTP receiver on a free port that answers every POST with `--status` (204) after `--delay` seconds (0) and logs it to `evidence/fixture-NAME.requests.jsonl` with its path, Content-Type and parsed body. It stands in for Slack or any webhook (`features/alerts.md`).
- `scripts/make_pcap.py` (stdlib Python, run through `maekctl pcap NAME`): writes a deterministic classic pcap of camera-network traffic, the scenarios listed in its docstring, or with `--noise-only` only traffic that holds no stream, or with `--measure` streams with whole-second timing for `--capture-file`: loss, RTSP over TCP and UDP, multicast, a session joined late, a stream that stops, TLS, and two paths on one server.
