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

The `capture` feature needs libpcap (`libpcap-dev` on Debian and Ubuntu). macOS ships it.


## Checking the docs

`tools/check_docs.py` checks `README.md` and `docs/*.md` after a build:

```bash
cargo build -p maek
python3 tools/check_docs.py target/debug/maek
```

It exits 1 when a relative link, image or `#anchor` does not resolve, or when the docs give maek a flag or subcommand that `maek --help`, `maek sense --help` and `maek history --help` do not list.

## Continuous integration

`.github/workflows/ci.yml` runs on each push to `main` and on each pull request. A newer push cancels the run that it replaces. Every job but **Minimum Rust version** uses the stable toolchain:

| Job | Runner | What it runs |
|---|---|---|
| **rustfmt** | Ubuntu 24.04 | `cargo fmt --all --check` |
| **Linux (default)** and **Linux (capture)** | Ubuntu 24.04 | Clippy with warnings as errors, `cargo test --workspace`, `tools/check_docs.py` and `tools/package.sh`, once without features and once with `--features maek/capture` |
| **macOS (default)** and **macOS (capture)** | macOS 15 on Apple Silicon | The same two runs. macOS ships libpcap, so neither job installs it |
| **Minimum Rust version** | Ubuntu 24.04 | `cargo check --workspace` with the toolchain that `rust-version` in `Cargo.toml` names |

These are the commands in [Build and test](#build-and-test), with `--locked`, so a run fails when a build would change `Cargo.lock`.

### What the macOS jobs prove

The macOS jobs build the workspace on Apple Silicon, with libpcap and without it, and they run every test that is not Linux-only. Each one then packs the debug binary with `tools/package.sh`, which runs `maek --version` and `maek --demo --headless` and checks that the archive holds `maek`, LICENSE and README.md alone. CI throws that archive away. No job on either system starts a camera, reaches a real network, or captures on an interface.

Two things only Linux shows, so each test of them carries a `cfg` that says why:

- The count of the datagrams the kernel dropped at a socket, and the receive buffer that `net.core.rmem_max` limits. macOS reports neither, so there maek counts dropped packets as the stream's loss. See [Performance](performance.md#packets-this-host-drops).
- A datagram from a second loopback address, which the fake UDP camera in `maek-core`'s tests sends. Linux puts all of 127.0.0.0/8 on its loopback, and macOS has 127.0.0.1 alone.

## Releasing

A release is a GitHub Release with six archives and a `SHA256SUMS` file. Pushing a tag `v` followed by the workspace version starts `.github/workflows/release.yml`.

1. In `Cargo.toml`, set `version` in `[workspace.package]` to the new version, such as `0.2.0`.
2. In `[workspace.dependencies]`, set the `version` of the four `maek-*` crates to the same version. cargo refuses a path dependency whose version requirement no longer matches.
3. Run `cargo check`, so that `Cargo.lock` takes the new version.
4. Merge the change to `main`.
5. Tag that commit on `main` and push the tag:

	```bash
	git tag v0.2.0
	git push origin v0.2.0
	```

The workflow fails at once, and builds nothing, when the tag is not `v` followed by the version in `Cargo.toml`. Otherwise it builds each archive on a runner of its own architecture, and `tools/package.sh` runs the binary and packs it:

| Archive | Build |
|---|---|
| `maek-v0.2.0-x86_64-unknown-linux-musl.tar.gz` | Default features, static |
| `maek-v0.2.0-aarch64-unknown-linux-musl.tar.gz` | Default features, static |
| `maek-capture-v0.2.0-x86_64-unknown-linux-gnu.tar.gz` | The `capture` feature, linked to the system's libpcap |
| `maek-capture-v0.2.0-aarch64-unknown-linux-gnu.tar.gz` | The `capture` feature, linked to the system's libpcap |
| `maek-v0.2.0-aarch64-apple-darwin.tar.gz` | Default features, built on macOS 15 |
| `maek-capture-v0.2.0-aarch64-apple-darwin.tar.gz` | The `capture` feature, linked to the libpcap macOS ships |

`tools/package.sh` checks that each archive holds `maek`, LICENSE and README.md and nothing else, because macOS tar stores a file's extended attributes in an extra `._maek` member unless `COPYFILE_DISABLE` is set.

When every build passes, the last job creates the release for the tag. Its notes are a fixed header that says which archive is for which system, followed by the notes that GitHub generates. A build that fails publishes nothing.

To rerun a release, open its run on the **Actions** tab and select **Re-run all jobs**. The last job finds the release that exists for the tag and replaces its assets. A rerun builds the tagged commit with the workflow from that commit. To change the code or the workflow of a release, release a new version.

To check the packaging step on your machine, build a release binary and pack it into a directory of your choice:

```bash
cargo build --release -p maek
tools/package.sh target/release/maek maek-v0.2.0-x86_64-unknown-linux-gnu /tmp/dist
```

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

`docs/assets/banner.svg` (the mark and the "maek" wordmark, 450x140) and `docs/assets/logo.svg` (the square mark, 120x120) are hand-drawn SVG with no font, gradient or external reference, so they render the same everywhere. The README shows the square mark above its title. The banner is for places that need the name inside the picture, such as a social preview.
