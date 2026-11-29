# Development

maek is a Cargo workspace of five crates. It needs Rust 1.89 or later, the workspace's `rust-version`.

## Crates

| Crate | Role | May depend on |
|---|---|---|
| `crates/maek-proto` | Sans-I/O parsing: RTSP, SDP, RTP, RTCP, URLs, auth | nothing in the workspace |
| `crates/maek-core` | Stream model, health classification, alert rules, collectors | `maek-proto` |
| `crates/maek-capture` | Finding RTSP sessions, RTP flows and multicast groups in captured frames, measuring the streams in them, and reading frames through libpcap with its `pcap` feature | `maek-proto`, `maek-core` |
| `crates/maek-history` | Health changes kept in SQLite, and the time each stream spent in each state | `maek-core` |
| `crates/maek` | The `maek` binary: CLI, TUI, headless output, HTTP API, webhook delivery | `maek-proto`, `maek-core`, `maek-history`, and `maek-capture` with the `capture` feature |

## Rules the crate split enforces

- `maek-proto` never touches a socket or a clock. Arrival times are passed in.
- `maek-capture`'s `Discovery` and `Tap` never touch a socket, file or clock. Each frame comes with its capture time. Only its reader touches libpcap.
- A front end takes its time from its source, so a replay runs in capture time throughout.
- A default build never links libpcap. Only `--features capture` does.
- `maek-core` never touches a terminal, so it can run headless.
- Health is decided in one place, `maek_core::health::classify`.
- The monitor uses the observation times its caller supplies.
- `maek-history` takes every time from its caller. It never reads a clock.
- A collector reports what it measured or why it could not. It never invents numbers.
- Streams are identified by their credential-free URL (`StreamId`), which is the only form that gets logged or stored.

## Build and test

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

The `capture` feature needs libpcap (`libpcap-dev` on Debian and Ubuntu).


## Checking the docs

`tools/check_docs.py` checks `README.md` and `docs/*.md` after a build:

```bash
cargo build -p maek
python3 tools/check_docs.py target/debug/maek
```

It exits 1 when a relative link, image or `#anchor` does not resolve, or when the docs give maek a flag or subcommand that `maek --help`, `maek sense --help` and `maek history --help` do not list.

## Driving the real binary

The `verify-maek` skill in `.claude/skills/verify-maek/` drives the real `maek` binary the way a user does, and keeps the proof. Its entry point is `.claude/skills/verify-maek/scripts/maekctl`, run from the repo root. It builds maek with a cargo of version 1.89 or later, isolates `HOME` and the XDG directories so maek never reads your camera config, starts fake RTSP cameras, RTP senders and webhook receivers, and runs the TUI in a private tmux server. `maekctl --help` lists its commands. [SKILL.md](../.claude/skills/verify-maek/SKILL.md) is the guide, and [the feature map](../.claude/skills/verify-maek/features/README.md) holds a recipe and the expected output for each feature.

## Regenerating the screenshots

`docs/assets/dashboard.svg` and `docs/assets/detail.svg` are captures of the real TUI, drawn by `tools/ansi2svg.py`. The demo is deterministic, so these commands draw the same screens again, apart from the clock:

```bash
M=.claude/skills/verify-maek/scripts/maekctl
E=target/verify/current/evidence
$M new
$M build
$M tui start --size 108x18 -- --demo --interval 0.1
$M tui wait '6 streams'
$M tui keys s
$M tui wait '1 degraded[ ·]+1 down' 20
$M tui capture dashboard
$M tui keys q
$M tui stop
python3 -I tools/ansi2svg.py $E/dashboard.ansi -o docs/assets/dashboard.svg \
	--title "maek's Streams view: six streams sorted by health, one down and one degraded"
$M tui start --size 108x30 -- --demo --interval 0.5
$M tui wait '6 streams'
$M tui keys Enter
$M tui wait 'last 42 observations' 30
$M tui capture detail
$M tui keys q
$M tui stop
python3 -I tools/ansi2svg.py $E/detail.ansi -o docs/assets/detail.svg \
	--title "maek's Detail view of a stream that is down, with its loss and jitter spiking"
$M cleanup
```

At 18 lines the Streams view has every panel and no blank row, and the wait catches the moment after the first incident when studio-feed is down and lobby is degraded. The Detail view shows lobby at its 42nd observation, when it is down.

`tools/ansi2svg.py` puts each run of text on a fixed cell grid with its width forced by `textLength`, so the columns line up in any monospace font. It draws box-drawing and block characters as shapes with crisp edges, so borders and bars join at any scale. The SVG has no script, external font or image, or `foreignObject`, so GitHub shows it in a README. Look at the result in a browser at the width of a README before you commit it.

## The logo

`docs/assets/banner.svg` (the mark and the "maek" wordmark, 450x140) and `docs/assets/logo.svg` (the square mark, 120x120) are hand-drawn SVG with no font, gradient or external reference, so they render the same everywhere.
