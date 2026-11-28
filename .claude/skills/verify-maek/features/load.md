# Load

maek should watch a site's worth of streams (50 to 100 cameras) without inventing loss of its own and without needing much of the machine. This file is how to measure that, and what was measured.

## Sub-features

- `load-rtp` measures N `rtp://` streams with senders that drop nothing.
- `load-rtsp` measures N `rtsp://` streams over interleaved TCP from N fake cameras.

## How to get to it (user POV)

- Run `maek -c FILE` with many `[[streams]]`.

## Driving it with maekctl

Preconditions:

- A release build: `~/.cargo/bin/cargo build --release -p maek`. A debug build measures the debug build.
- `uptime` and `nproc` noted. The numbers below are from a 24-core host with a load average of 2.4 to 4.8.

- **Run.** `python3 -I .claude/skills/verify-maek/scripts/load_test.py --bin target/release/maek --streams 100 --kind rtp --secs 30`. It starts the senders and one headless maek with isolated HOME and XDG dirs, and prints the result. `--kind rtsp` uses fake cameras. `--json` prints one line for scripts.
- **Read the result.** `windows_with_loss` must be 0: the senders drop nothing, so any loss is maek's own. `bitrate_kbps_min` and `_max` sit near `expected_kbps` (350 packets/s × 1412 bytes × 8 = 3953.6 kbps). `senders_sent_min` equals `senders_sent_expected`, and `streams_reporting` equals `--streams`. `maek_cpu_cores` is maek's CPU over the steady part, and `udp_rcvbuf_errors` is the kernel's count of datagrams dropped at full socket buffers (system-wide).

Observed on 2026-11-28, each stream 350 packets/s of 1412 bytes (3.95 Mbps), 30 s runs, the first 5 s and last 3 s of each stream left out:

| Case | Streams | Runs | Windows | Windows with loss | maek CPU, cores (median, range) | Bitrate range, kbps |
|---|---|---|---|---|---|---|
| rtp | 50 | 5 | 5750 | 0 | 0.112 (0.112–0.114) | 3942–3965 |
| rtp | 100 | 5 | 11500 | 0 | 0.172 (0.171–0.175) | 3942–3965 |
| rtp | 200 | 3 | 13800 | 0 | 0.264 (0.263–0.269) | 3942–3965 |
| rtp | 400 | 3 | 27600 | 0 | 0.466 (0.461–0.476) | 3931–3976 |
| rtsp | 50 | 3 | 3000 | 0 | 0.125 (0.120–0.127) | 3942–3965 |
| rtsp | 100 | 3 | 5900 | 0 | 0.201 (0.198–0.204) | 3942–3965 |
| rtp, 416 KB socket buffer | 100 | 5 | 11500 | 0 | 0.169 (0.167–0.171) | 3942–3965 |
| rtp, 416 KB socket buffer | 400 | 5 | 46000 | 0 | 0.461 (0.452–0.466) | 3920–3987 |

`udp_rcvbuf_errors` was 0 in every run, every stream reported, and every sender sent all 10500 packets. Memory stayed under 16 MB.

## Gotchas

- This host's `net.core.rmem_max` is 128 MB, so maek's 4 MiB request is granted in full (`socket_rb_bytes` shows 8388608). A stock Linux caps it at 212992, which the kernel doubles to 425984. The last two rows are a build with `RECEIVE_BUFFER = 212_992` in `collect/udp.rs`, which gets exactly that buffer.
- The limit was not reached, so these numbers say "enough for 400", not where it stops. CPU grew about 0.1 core per 100 streams.
- Everything runs over loopback, and the senders pace packets evenly. Real cameras send each frame as a burst, and a real NIC adds interrupt load. Neither is measured here.
- 400 senders are 400 Python processes. Check `senders_sent_min` and the bitrate range before trusting a run: a starved sender shows up as low bitrate, not as loss.
- The script never touches the user's config or history, but it does bind many local ports. Do not run two at once.
